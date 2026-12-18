//! Read-only preflight gathering (version, remotes, remote-info, disk, network).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Duration;

use fbi_core::{
    AppId, FlatpakError, Installation, PreflightInput, PreflightReport, Scope, evaluate_preflight,
};
use nix::sys::statvfs::statvfs;
use tokio::net::TcpStream;
use tokio::task::JoinSet;

use crate::client::FlatpakClient;

const NETWORK_HOST: &str = "dl.flathub.org";
const APPSTREAM_STALE_DAYS: u64 = 7;
const REMOTE_INFO_CONCURRENCY: usize = 4;

fn home_dir() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf())
}

/// Read-only preflight: never changes system state.
/// Missing remote-info data is reported as a blocker per app, not as an error.
pub async fn run_preflight(
    client: &FlatpakClient,
    installation: &Installation,
    ids: &[AppId],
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

    let installed = client.installed(installation).await.unwrap_or_default();
    let remote_present = client
        .remotes(installation)
        .await
        .map(|remotes| remotes.iter().any(|r| r == client.remote().as_str()))
        .unwrap_or(false);

    let infos = fetch_remote_infos(client, installation, ids).await;

    let disk_free_bytes = disk_free(installation);
    let network_ok = check_network().await;
    let input = PreflightInput {
        flatpak_present,
        flatpak_version,
        remote_present,
        appstream_age_days: None,
        network_ok,
        disk_free_bytes,
        system_scope: installation.scope() == Some(Scope::System),
        installed,
        infos,
        appstream_stale_days: APPSTREAM_STALE_DAYS,
    };
    Ok(evaluate_preflight(&input, installation.clone()))
}

async fn fetch_remote_infos(
    client: &FlatpakClient,
    installation: &Installation,
    ids: &[AppId],
) -> Vec<(AppId, Option<fbi_core::RemoteInfo>)> {
    let mut results: Vec<(AppId, Option<fbi_core::RemoteInfo>)> =
        ids.iter().map(|id| (id.clone(), None)).collect();
    let mut queue: VecDeque<(usize, AppId)> = ids.iter().cloned().enumerate().collect();
    let mut tasks = JoinSet::new();
    loop {
        while tasks.len() < REMOTE_INFO_CONCURRENCY {
            let Some((index, app_id)) = queue.pop_front() else {
                break;
            };
            let client = client.clone();
            let installation = installation.clone();
            tasks.spawn(async move {
                let result = client.remote_info(&installation, &app_id).await;
                (index, app_id, result)
            });
        }
        let Some(joined) = tasks.join_next().await else {
            break;
        };
        if let Ok((index, app_id, result)) = joined {
            let info = result.unwrap_or_default();
            if let Some(slot) = results.get_mut(index) {
                *slot = (app_id, info);
            }
        }
    }
    results
}

fn disk_free(installation: &Installation) -> Option<u64> {
    let candidate = match installation {
        Installation::User => home_dir()
            .map(|home| home.join(".local/share/flatpak"))
            .unwrap_or_else(|| PathBuf::from("/")),
        Installation::System | Installation::Named(_) => PathBuf::from("/var/lib/flatpak"),
    };
    let mut path = candidate.as_path();
    loop {
        if let Ok(stats) = statvfs(path) {
            let free = stats
                .blocks_available()
                .saturating_mul(stats.fragment_size());
            return Some(free);
        }
        path = path.parent()?;
    }
}

async fn check_network() -> Option<bool> {
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        TcpStream::connect((NETWORK_HOST, 443)),
    )
    .await;
    match result {
        Ok(Ok(_stream)) => Some(true),
        Ok(Err(_)) => Some(false),
        Err(_) => Some(false),
    }
}
