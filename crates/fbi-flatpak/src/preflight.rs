//! Read-only preflight gathering (version, remotes, remote-info, sizes, disk).

use std::collections::{HashMap, HashSet, VecDeque};

use fbi_core::{
    AppId, FlatpakError, Installation, PreflightInput, PreflightReport, RemoteCheck, Scope,
    evaluate_preflight,
};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::appstream::appstream_age_days;
use crate::client::FlatpakClient;
use crate::process::CancelToken;

const APPSTREAM_STALE_DAYS: u64 = 7;
const REMOTE_INFO_CONCURRENCY: usize = 4;

/// Progress of the per-app remote checks ("done of total").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreflightProgress {
    pub done: usize,
    pub total: usize,
}

/// Read-only preflight without progress events or cancellation.
pub async fn run_preflight(
    client: &FlatpakClient,
    installation: &Installation,
    ids: &[AppId],
) -> Result<PreflightReport, FlatpakError> {
    run_preflight_controlled(client, installation, ids, None, CancelToken::new()).await
}

/// Read-only preflight: never changes system state. Missing remote-info data is
/// reported per app with three states: found, not in remote, could not check.
/// Sends `done of total` progress events and stops when `cancel` is set.
pub async fn run_preflight_controlled(
    client: &FlatpakClient,
    installation: &Installation,
    ids: &[AppId],
    progress: Option<mpsc::Sender<PreflightProgress>>,
    cancel: CancelToken,
) -> Result<PreflightReport, FlatpakError> {
    let (flatpak_present, flatpak_version) = match client.version().await {
        Ok(version) => (true, Some(version)),
        Err(FlatpakError::FlatpakMissing) => (false, None),
        Err(error) => return Err(error),
    };
    if !flatpak_present {
        let input = PreflightInput {
            flatpak_present: false,
            ..PreflightInput::default()
        };
        return Ok(evaluate_preflight(&input, installation.clone()));
    }
    if cancel.is_cancelled() {
        return Err(FlatpakError::Cancelled);
    }

    let installed = client.installed(installation).await.unwrap_or_default();
    let installed_runtimes = client
        .installed_runtimes(installation)
        .await
        .unwrap_or_default();
    let remote_present = client
        .remotes(installation)
        .await
        .map(|remotes| remotes.iter().any(|r| r == client.remote().as_str()))
        .unwrap_or(false);

    // Sizes come from one `remote-ls` call; listing labels are only a fallback.
    let app_sizes: HashMap<AppId, crate::parser::RemoteAppSize> = client
        .app_sizes(installation)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|row| (row.app_id.clone(), row))
        .collect();
    let runtime_sizes: HashMap<String, Option<u64>> = client
        .runtime_sizes(installation)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|row| {
            (
                format!("{}/{}/{}", row.app_id, row.arch, row.branch),
                row.installed_size,
            )
        })
        .collect();

    let mut infos = fetch_remote_infos(client, installation, ids, progress, &cancel).await?;
    if cancel.is_cancelled() {
        return Err(FlatpakError::Cancelled);
    }
    for (app_id, check) in &mut infos {
        let RemoteCheck::Found(info) = check else {
            continue;
        };
        if let Some(size) = app_sizes.get(app_id) {
            if info.download_size.is_none() {
                info.download_size = size.download_size;
            }
            if info.installed_size.is_none() {
                info.installed_size = size.installed_size;
            }
            if info.runtime.is_none() {
                info.runtime = size.runtime.clone();
            }
        }
    }

    let installed_runtime_keys: HashSet<String> = installed_runtimes
        .iter()
        .map(|row| format!("{}/{}/{}", row.app_id, row.arch, row.branch))
        .collect();
    let installed_app_ids: HashSet<&AppId> = installed.iter().map(|row| &row.app_id).collect();
    let mut missing_runtime_bytes = 0u64;
    let mut missing_runtime_unknown = false;
    let mut runtime_seen: HashSet<&str> = HashSet::new();
    for (app_id, check) in &infos {
        if installed_app_ids.contains(app_id) {
            continue;
        }
        let runtime = match check {
            RemoteCheck::Found(info) => info.runtime.as_deref(),
            _ => None,
        };
        let Some(runtime) = runtime else {
            continue;
        };
        if !runtime_seen.insert(runtime) {
            continue;
        }
        if installed_runtime_keys.contains(runtime) {
            continue;
        }
        match runtime_sizes.get(runtime) {
            Some(Some(bytes)) => {
                missing_runtime_bytes = missing_runtime_bytes.saturating_add(*bytes)
            }
            _ => missing_runtime_unknown = true,
        }
    }

    let disk_free_bytes = disk_free(installation);
    let input = PreflightInput {
        flatpak_present,
        flatpak_version,
        remote: client.remote().to_string(),
        remote_present,
        appstream_age_days: appstream_age_days(installation, client.remote()),
        // N3: no separate probe; real remote-info failures are reported per app.
        network_ok: None,
        disk_free_bytes,
        system_scope: installation.scope() == Some(Scope::System),
        installed,
        infos,
        missing_runtime_bytes,
        missing_runtime_unknown,
        appstream_stale_days: APPSTREAM_STALE_DAYS,
    };
    Ok(evaluate_preflight(&input, installation.clone()))
}

async fn fetch_remote_infos(
    client: &FlatpakClient,
    installation: &Installation,
    ids: &[AppId],
    progress: Option<mpsc::Sender<PreflightProgress>>,
    cancel: &CancelToken,
) -> Result<Vec<(AppId, RemoteCheck)>, FlatpakError> {
    let total = ids.len();
    let mut results: Vec<(AppId, RemoteCheck)> = ids
        .iter()
        .map(|id| (id.clone(), RemoteCheck::Missing))
        .collect();
    if ids.is_empty() {
        return Ok(results);
    }
    let mut done = 0usize;
    // First call is uncached so Flatpak refreshes AppStream metadata once.
    // Remaining calls pass `--cached` to avoid a refresh per app.
    let first = client.remote_info(installation, &ids[0]).await;
    let check = match first {
        Ok(Some(info)) => RemoteCheck::Found(Box::new(info)),
        Ok(None) => RemoteCheck::Missing,
        Err(error) => RemoteCheck::Failed {
            reason: error.to_string(),
        },
    };
    if let Some(slot) = results.get_mut(0) {
        *slot = (ids[0].clone(), check);
    }
    done += 1;
    if let Some(tx) = &progress {
        let _ = tx.send(PreflightProgress { done, total }).await;
    }
    if cancel.is_cancelled() {
        return Err(FlatpakError::Cancelled);
    }

    let mut queue: VecDeque<(usize, AppId)> = ids.iter().cloned().enumerate().skip(1).collect();
    let mut tasks = JoinSet::new();
    loop {
        if cancel.is_cancelled() {
            tasks.abort_all();
            return Err(FlatpakError::Cancelled);
        }
        while tasks.len() < REMOTE_INFO_CONCURRENCY {
            let Some((index, app_id)) = queue.pop_front() else {
                break;
            };
            let client = client.clone();
            let installation = installation.clone();
            tasks.spawn(async move {
                let result = client.remote_info_cached(&installation, &app_id).await;
                (index, app_id, result)
            });
        }
        let Some(joined) = tasks.join_next().await else {
            break;
        };
        if let Ok((index, app_id, result)) = joined {
            let check = match result {
                Ok(Some(info)) => RemoteCheck::Found(Box::new(info)),
                Ok(None) => RemoteCheck::Missing,
                Err(error) => RemoteCheck::Failed {
                    reason: error.to_string(),
                },
            };
            if let Some(slot) = results.get_mut(index) {
                *slot = (app_id, check);
            }
            done += 1;
            if let Some(tx) = &progress {
                let _ = tx.send(PreflightProgress { done, total }).await;
            }
        }
    }
    Ok(results)
}

fn disk_free(installation: &Installation) -> Option<u64> {
    let candidate = match installation {
        Installation::User => directories::BaseDirs::new()
            .map(|dirs| dirs.home_dir().join(".local/share/flatpak"))
            .unwrap_or_else(|| std::path::PathBuf::from("/")),
        Installation::System | Installation::Named(_) => {
            std::path::PathBuf::from("/var/lib/flatpak")
        }
    };
    let mut path = candidate.as_path();
    loop {
        if let Ok(stats) = nix::sys::statvfs::statvfs(path) {
            let free = stats
                .blocks_available()
                .saturating_mul(stats.fragment_size());
            return Some(free);
        }
        path = path.parent()?;
    }
}
