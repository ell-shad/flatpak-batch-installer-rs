//! Background engine thread: owns the Flatpak client and runs all operations.
//! UI state is never mutated from here; events flow back over a channel.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fbi_core::version::Version;
use fbi_core::{
    AppEntry, AppId, FlatpakError, Installation, InstalledRef, PreflightReport, RemoteName,
    RemoteSummary, UpdateCandidate, is_newer, save_cache,
};
use fbi_flatpak::{CancelToken, EngineEvent, FlatpakClient, OutputStream, run_preflight};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpKind {
    Refresh,
    Preflight,
    Install,
    Uninstall,
    Update,
    UpdateAppstream,
    AddRemote,
    RemoveRemote,
    RepairRemote,
}

impl OpKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Refresh => "Refresh catalog",
            Self::Preflight => "Preflight checks",
            Self::Install => "Install",
            Self::Uninstall => "Uninstall",
            Self::Update => "Update",
            Self::UpdateAppstream => "Refresh AppStream metadata",
            Self::AddRemote => "Add remote",
            Self::RemoveRemote => "Remove remote",
            Self::RepairRemote => "Repair remote",
        }
    }
}

#[derive(Debug, Default)]
struct OperationGuard {
    active: Mutex<Option<OpKind>>,
}

#[derive(Debug)]
struct OperationPermit {
    guard: Arc<OperationGuard>,
}

impl OperationGuard {
    fn try_begin(self: &Arc<Self>, kind: OpKind) -> Option<OperationPermit> {
        let mut active = self.active.lock().ok()?;
        if active.is_some() {
            return None;
        }
        *active = Some(kind);
        Some(OperationPermit {
            guard: Arc::clone(self),
        })
    }

    fn is_active(&self) -> bool {
        self.active
            .lock()
            .map(|active| active.is_some())
            .unwrap_or(true)
    }
}

impl Drop for OperationPermit {
    fn drop(&mut self) {
        if let Ok(mut active) = self.guard.active.lock() {
            *active = None;
        }
    }
}

fn transaction_info(command: &WorkerCommand) -> Option<(u64, OpKind)> {
    match command {
        WorkerCommand::Install { op_id, .. } => Some((*op_id, OpKind::Install)),
        WorkerCommand::Uninstall { op_id, .. } => Some((*op_id, OpKind::Uninstall)),
        WorkerCommand::UpdateAll { op_id, .. } => Some((*op_id, OpKind::Update)),
        WorkerCommand::UpdateSelected { op_id, .. } => Some((*op_id, OpKind::Update)),
        _ => None,
    }
}

fn pre_register_token(op_id: u64, tokens: &Arc<Mutex<HashMap<u64, CancelToken>>>) {
    if let Ok(mut guard) = tokens.lock() {
        guard.entry(op_id).or_insert_with(CancelToken::new);
    }
}

fn take_or_create_token(op_id: u64, tokens: &Arc<Mutex<HashMap<u64, CancelToken>>>) -> CancelToken {
    let token = tokens
        .lock()
        .ok()
        .and_then(|mut guard| guard.remove(&op_id))
        .unwrap_or_default();
    if let Ok(mut guard) = tokens.lock() {
        guard.insert(op_id, token.clone());
    }
    token
}

fn begin_transaction(
    guard: &Arc<OperationGuard>,
    evt_tx: &Sender<WorkerEvent>,
    op_id: u64,
    kind: OpKind,
) -> Option<OperationPermit> {
    match guard.try_begin(kind) {
        Some(permit) => Some(permit),
        None => {
            let _ = evt_tx.send(WorkerEvent::OpError {
                op_id,
                kind,
                message: "Another Flatpak transaction is already running.".to_owned(),
                hint: Some(
                    "Wait for the current operation to finish or cancel it first.".to_owned(),
                ),
            });
            None
        }
    }
}

#[derive(Debug)]
pub enum WorkerCommand {
    RefreshCatalog {
        installation: Installation,
        remote: RemoteName,
    },
    LoadAllInstalled {
        remote: RemoteName,
    },
    LoadRemotes {
        installation: Installation,
    },
    RunPreflight {
        op_id: u64,
        installation: Installation,
        remote: RemoteName,
        ids: Vec<AppId>,
    },
    Install {
        op_id: u64,
        installation: Installation,
        remote: RemoteName,
        ids: Vec<AppId>,
    },
    Uninstall {
        op_id: u64,
        installation: Installation,
        ids: Vec<AppId>,
    },
    UpdateAll {
        op_id: u64,
        installation: Installation,
    },
    UpdateSelected {
        op_id: u64,
        installation: Installation,
        ids: Vec<AppId>,
    },
    UpdateAppstream {
        op_id: u64,
        installation: Installation,
        remote: RemoteName,
    },
    AddRemote {
        op_id: u64,
        installation: Installation,
        remote: RemoteName,
        url: String,
    },
    RemoveRemote {
        op_id: u64,
        installation: Installation,
        remote: RemoteName,
    },
    RepairRemote {
        op_id: u64,
        installation: Installation,
        remote: RemoteName,
    },
    Cancel {
        op_id: u64,
    },
    CheckUpdate,
}

#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub current: String,
    pub latest: String,
    pub url: String,
    pub newer: bool,
}

#[derive(Debug)]
pub enum WorkerEvent {
    Catalog {
        apps: Vec<AppEntry>,
    },
    CatalogFailed {
        message: String,
        hint: Option<String>,
        repairable: bool,
    },
    Installed {
        rows: Vec<InstalledRef>,
    },
    InstalledFailed {
        message: String,
    },
    Updates {
        rows: Vec<UpdateCandidate>,
    },
    Remotes {
        installation: Installation,
        rows: Vec<RemoteSummary>,
    },
    RemotesFailed {
        installation: Installation,
        message: String,
    },
    Preflight {
        op_id: u64,
        result: Result<PreflightReport, String>,
    },
    OpLine {
        stream: OutputStream,
        text: String,
    },
    OpFinished {
        op_id: u64,
        kind: OpKind,
        exit_code: i32,
        cancelled: bool,
        timed_out: bool,
    },
    OpError {
        op_id: u64,
        kind: OpKind,
        message: String,
        hint: Option<String>,
    },
    RemotesChanged,
    Status {
        message: String,
    },
    UpdateChecked {
        result: Result<Option<UpdateInfo>, String>,
    },
}

/// Start the engine thread. `exe` overrides the `flatpak` path (tests).
pub fn spawn_worker_with_exe(
    cache_path: PathBuf,
    exe: Option<PathBuf>,
) -> (Sender<WorkerCommand>, Receiver<WorkerEvent>) {
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<WorkerCommand>();
    let (evt_tx, evt_rx) = std::sync::mpsc::channel::<WorkerEvent>();
    let thread_tx = evt_tx.clone();
    let fallback_tx = evt_tx.clone();
    let spawned = std::thread::Builder::new()
        .name("fbi-engine".to_owned())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build();
            match runtime {
                Ok(runtime) => {
                    let client = match exe {
                        Some(path) => FlatpakClient::with_exe(path),
                        None => FlatpakClient::discover(),
                    };
                    runtime.block_on(run_worker_with_client(client, cmd_rx, evt_tx, cache_path));
                }
                Err(error) => {
                    let _ = thread_tx.send(WorkerEvent::InstalledFailed {
                        message: format!("Could not start engine runtime: {error}"),
                    });
                }
            }
        });
    if let Err(error) = spawned {
        let _ = fallback_tx.send(WorkerEvent::InstalledFailed {
            message: format!("Could not start engine thread: {error}"),
        });
    }
    (cmd_tx, evt_rx)
}

async fn run_worker_with_client(
    client: FlatpakClient,
    cmd_rx: Receiver<WorkerCommand>,
    evt_tx: Sender<WorkerEvent>,
    cache_path: PathBuf,
) {
    let tokens: Arc<Mutex<HashMap<u64, CancelToken>>> = Arc::new(Mutex::new(HashMap::new()));
    let guard = Arc::new(OperationGuard::default());
    let mut pending: VecDeque<WorkerCommand> = VecDeque::new();
    loop {
        loop {
            match cmd_rx.try_recv() {
                Ok(command) => {
                    if let Some((op_id, _)) = transaction_info(&command)
                        && (guard.is_active() || !pending.is_empty())
                    {
                        pre_register_token(op_id, &tokens);
                        pending.push_back(command);
                    } else {
                        dispatch(command, &client, &evt_tx, &cache_path, &tokens, &guard);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        while !guard.is_active() {
            let Some(command) = pending.pop_front() else {
                break;
            };
            dispatch(command, &client, &evt_tx, &cache_path, &tokens, &guard);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn dispatch(
    command: WorkerCommand,
    client: &FlatpakClient,
    evt_tx: &Sender<WorkerEvent>,
    cache_path: &Path,
    tokens: &Arc<Mutex<HashMap<u64, CancelToken>>>,
    guard: &Arc<OperationGuard>,
) {
    match command {
        WorkerCommand::Cancel { op_id } => {
            if let Ok(guard) = tokens.lock()
                && let Some(token) = guard.get(&op_id)
            {
                token.cancel();
            }
        }
        WorkerCommand::CheckUpdate => {
            let tx = evt_tx.clone();
            tokio::spawn(async move {
                let result = match tokio::task::spawn_blocking(check_latest_release).await {
                    Ok(result) => result,
                    Err(error) => Err(error.to_string()),
                };
                let _ = tx.send(WorkerEvent::UpdateChecked { result });
            });
        }
        WorkerCommand::RefreshCatalog {
            installation,
            remote,
        } => {
            let client = client.clone().with_remote(remote);
            let tx = evt_tx.clone();
            let cache_path = cache_path.to_path_buf();
            tokio::spawn(async move {
                match client.catalog(&installation).await {
                    Ok(apps) => {
                        let _ = save_cache(&cache_path, &apps, fbi_core::cache::now_unix_secs());
                        let _ = tx.send(WorkerEvent::Catalog { apps });
                    }
                    Err(error) => {
                        let repairable = matches!(error, FlatpakError::RemoteBroken { .. });
                        let _ = tx.send(WorkerEvent::CatalogFailed {
                            message: error.to_string(),
                            hint: error.hint(),
                            repairable,
                        });
                    }
                }
            });
        }
        WorkerCommand::LoadAllInstalled { remote } => {
            let client = client.clone().with_remote(remote);
            let tx = evt_tx.clone();
            tokio::spawn(async move {
                let mut all: Vec<InstalledRef> = Vec::new();
                let mut updates: Vec<UpdateCandidate> = Vec::new();
                for installation in [Installation::User, Installation::System] {
                    if let Ok(rows) = client.installed(&installation).await {
                        all.extend(rows);
                    }
                    if let Ok(rows) = client.installed_runtimes(&installation).await {
                        all.extend(rows);
                    }
                    if let Ok(rows) = client.available_updates(&installation).await {
                        updates.extend(rows);
                    }
                }
                let _ = tx.send(WorkerEvent::Installed { rows: all });
                let _ = tx.send(WorkerEvent::Updates { rows: updates });
            });
        }
        WorkerCommand::LoadRemotes { installation } => {
            let client = client.clone();
            let tx = evt_tx.clone();
            tokio::spawn(async move {
                match client.remote_summaries(&installation).await {
                    Ok(rows) => {
                        let _ = tx.send(WorkerEvent::Remotes { installation, rows });
                    }
                    Err(error) => {
                        let _ = tx.send(WorkerEvent::RemotesFailed {
                            installation,
                            message: error.to_string(),
                        });
                    }
                }
            });
        }
        WorkerCommand::RunPreflight {
            op_id,
            installation,
            remote,
            ids,
        } => {
            let client = client.clone().with_remote(remote);
            let tx = evt_tx.clone();
            tokio::spawn(async move {
                let result = run_preflight(&client, &installation, &ids)
                    .await
                    .map_err(|error| error.to_string());
                let _ = tx.send(WorkerEvent::Preflight { op_id, result });
            });
        }
        WorkerCommand::Install {
            op_id,
            installation,
            remote,
            ids,
        } => {
            let Some(permit) = begin_transaction(guard, evt_tx, op_id, OpKind::Install) else {
                return;
            };
            let client = client.clone().with_remote(remote);
            let tx = evt_tx.clone();
            let token = take_or_create_token(op_id, tokens);
            let tokens = tokens.clone();
            tokio::spawn(async move {
                let _permit = permit;
                let (line_tx, mut line_rx) = tokio::sync::mpsc::channel::<EngineEvent>(256);
                let forward_tx = tx.clone();
                let forward = tokio::spawn(async move {
                    while let Some(event) = line_rx.recv().await {
                        if let EngineEvent::Line { stream, text } = event {
                            let _ = forward_tx.send(WorkerEvent::OpLine { stream, text });
                        }
                    }
                });
                let result = client
                    .install(&installation, &ids, Some(line_tx), token)
                    .await;
                let _ = forward.await;
                if let Ok(mut guard) = tokens.lock() {
                    guard.remove(&op_id);
                }
                match result {
                    Ok(outcome) => {
                        let _ = tx.send(WorkerEvent::OpFinished {
                            op_id,
                            kind: OpKind::Install,
                            exit_code: outcome.exit_code,
                            cancelled: outcome.cancelled,
                            timed_out: outcome.timed_out,
                        });
                    }
                    Err(error) => {
                        let _ = tx.send(WorkerEvent::OpError {
                            op_id,
                            kind: OpKind::Install,
                            message: error.to_string(),
                            hint: error.hint(),
                        });
                    }
                }
            });
        }
        WorkerCommand::Uninstall {
            op_id,
            installation,
            ids,
        } => {
            let Some(permit) = begin_transaction(guard, evt_tx, op_id, OpKind::Uninstall) else {
                return;
            };
            let client = client.clone();
            let tx = evt_tx.clone();
            let token = take_or_create_token(op_id, tokens);
            let tokens = tokens.clone();
            tokio::spawn(async move {
                let _permit = permit;
                let (line_tx, mut line_rx) = tokio::sync::mpsc::channel::<EngineEvent>(256);
                let forward_tx = tx.clone();
                let forward = tokio::spawn(async move {
                    while let Some(event) = line_rx.recv().await {
                        if let EngineEvent::Line { stream, text } = event {
                            let _ = forward_tx.send(WorkerEvent::OpLine { stream, text });
                        }
                    }
                });
                let result = client
                    .uninstall(&installation, &ids, Some(line_tx), token)
                    .await;
                let _ = forward.await;
                if let Ok(mut guard) = tokens.lock() {
                    guard.remove(&op_id);
                }
                match result {
                    Ok(outcome) => {
                        let _ = tx.send(WorkerEvent::OpFinished {
                            op_id,
                            kind: OpKind::Uninstall,
                            exit_code: outcome.exit_code,
                            cancelled: outcome.cancelled,
                            timed_out: outcome.timed_out,
                        });
                    }
                    Err(error) => {
                        let _ = tx.send(WorkerEvent::OpError {
                            op_id,
                            kind: OpKind::Uninstall,
                            message: error.to_string(),
                            hint: error.hint(),
                        });
                    }
                }
            });
        }
        WorkerCommand::UpdateAll {
            op_id,
            installation,
        } => {
            spawn_update(
                client.clone(),
                evt_tx,
                tokens,
                guard,
                op_id,
                installation,
                Vec::new(),
            );
        }
        WorkerCommand::UpdateSelected {
            op_id,
            installation,
            ids,
        } => {
            spawn_update(
                client.clone(),
                evt_tx,
                tokens,
                guard,
                op_id,
                installation,
                ids,
            );
        }
        WorkerCommand::UpdateAppstream {
            op_id,
            installation,
            remote,
        } => {
            let client = client.clone().with_remote(remote);
            let tx = evt_tx.clone();
            tokio::spawn(async move {
                match client.update_appstream(&installation).await {
                    Ok(()) => {
                        let _ = tx.send(WorkerEvent::Status {
                            message: "AppStream metadata updated.".to_owned(),
                        });
                        let _ = tx.send(WorkerEvent::OpFinished {
                            op_id,
                            kind: OpKind::UpdateAppstream,
                            exit_code: 0,
                            cancelled: false,
                            timed_out: false,
                        });
                    }
                    Err(error) => {
                        let _ = tx.send(WorkerEvent::OpError {
                            op_id,
                            kind: OpKind::UpdateAppstream,
                            message: error.to_string(),
                            hint: error.hint(),
                        });
                    }
                }
            });
        }
        WorkerCommand::AddRemote {
            op_id,
            installation,
            remote,
            url,
        } => {
            let client = client.clone();
            let tx = evt_tx.clone();
            tokio::spawn(async move {
                match client.add_remote(&installation, &remote, &url).await {
                    Ok(()) => {
                        let appstream = client
                            .clone()
                            .with_remote(remote.clone())
                            .update_appstream(&installation)
                            .await;
                        let _ = tx.send(WorkerEvent::RemotesChanged);
                        match appstream {
                            Ok(()) => {
                                let _ = tx.send(WorkerEvent::OpFinished {
                                    op_id,
                                    kind: OpKind::AddRemote,
                                    exit_code: 0,
                                    cancelled: false,
                                    timed_out: false,
                                });
                            }
                            Err(error) => {
                                let _ = tx.send(WorkerEvent::OpError {
                                    op_id,
                                    kind: OpKind::AddRemote,
                                    message: format!(
                                        "AppStream metadata refresh failed after adding the {remote} remote: {error}"
                                    ),
                                    hint: error.hint(),
                                });
                            }
                        }
                    }
                    Err(error) => {
                        let _ = tx.send(WorkerEvent::OpError {
                            op_id,
                            kind: OpKind::AddRemote,
                            message: error.to_string(),
                            hint: error.hint(),
                        });
                    }
                }
            });
        }
        WorkerCommand::RemoveRemote {
            op_id,
            installation,
            remote,
        } => {
            let client = client.clone();
            let tx = evt_tx.clone();
            tokio::spawn(async move {
                match client.remove_remote(&installation, &remote, false).await {
                    Ok(()) => {
                        let _ = tx.send(WorkerEvent::RemotesChanged);
                        let _ = tx.send(WorkerEvent::OpFinished {
                            op_id,
                            kind: OpKind::RemoveRemote,
                            exit_code: 0,
                            cancelled: false,
                            timed_out: false,
                        });
                    }
                    Err(error) => {
                        let _ = tx.send(WorkerEvent::OpError {
                            op_id,
                            kind: OpKind::RemoveRemote,
                            message: error.to_string(),
                            hint: error.hint(),
                        });
                    }
                }
            });
        }
        WorkerCommand::RepairRemote {
            op_id,
            installation,
            remote,
        } => {
            let client = client.clone().with_remote(remote);
            let tx = evt_tx.clone();
            tokio::spawn(async move {
                match client.repair_remote(&installation).await {
                    Ok(()) => {
                        let _ = tx.send(WorkerEvent::RemotesChanged);
                        let _ = tx.send(WorkerEvent::OpFinished {
                            op_id,
                            kind: OpKind::RepairRemote,
                            exit_code: 0,
                            cancelled: false,
                            timed_out: false,
                        });
                    }
                    Err(error) => {
                        let _ = tx.send(WorkerEvent::RemotesChanged);
                        let _ = tx.send(WorkerEvent::OpError {
                            op_id,
                            kind: OpKind::RepairRemote,
                            message: error.to_string(),
                            hint: error.hint(),
                        });
                    }
                }
            });
        }
    }
}

fn spawn_update(
    client: FlatpakClient,
    evt_tx: &Sender<WorkerEvent>,
    tokens: &Arc<Mutex<HashMap<u64, CancelToken>>>,
    guard: &Arc<OperationGuard>,
    op_id: u64,
    installation: Installation,
    ids: Vec<AppId>,
) {
    let Some(permit) = begin_transaction(guard, evt_tx, op_id, OpKind::Update) else {
        return;
    };
    let tx = evt_tx.clone();
    let token = take_or_create_token(op_id, tokens);
    let tokens = tokens.clone();
    tokio::spawn(async move {
        let _permit = permit;
        let (line_tx, mut line_rx) = tokio::sync::mpsc::channel::<EngineEvent>(256);
        let forward_tx = tx.clone();
        let forward = tokio::spawn(async move {
            while let Some(event) = line_rx.recv().await {
                if let EngineEvent::Line { stream, text } = event {
                    let _ = forward_tx.send(WorkerEvent::OpLine { stream, text });
                }
            }
        });
        let result = client
            .update(&installation, &ids, Some(line_tx), token)
            .await;
        let _ = forward.await;
        if let Ok(mut guard) = tokens.lock() {
            guard.remove(&op_id);
        }
        match result {
            Ok(outcome) => {
                let _ = tx.send(WorkerEvent::OpFinished {
                    op_id,
                    kind: OpKind::Update,
                    exit_code: outcome.exit_code,
                    cancelled: outcome.cancelled,
                    timed_out: outcome.timed_out,
                });
            }
            Err(error) => {
                let _ = tx.send(WorkerEvent::OpError {
                    op_id,
                    kind: OpKind::Update,
                    message: error.to_string(),
                    hint: error.hint(),
                });
            }
        }
    });
}

const RELEASES_API: &str =
    "https://api.github.com/repos/ell-shad/flatpak-batch-installer-rs/releases/latest";
const RELEASES_URL_PREFIX: &str =
    "https://github.com/ell-shad/flatpak-batch-installer-rs/releases/";
const RELEASES_TAG_PREFIX: &str =
    "https://github.com/ell-shad/flatpak-batch-installer-rs/releases/tag/";

fn check_latest_release() -> Result<Option<UpdateInfo>, String> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .user_agent(format!(
            "flatpak-batch-installer/{}",
            env!("CARGO_PKG_VERSION")
        ))
        .build();
    let agent = config.new_agent();
    let mut response = match agent
        .get(RELEASES_API)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .call()
    {
        Ok(response) => response,
        Err(ureq::Error::StatusCode(404)) => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|error| error.to_string())?;
    parse_latest_release(&text, env!("CARGO_PKG_VERSION"))
}

fn parse_latest_release(text: &str, current: &str) -> Result<Option<UpdateInfo>, String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|error| format!("invalid release data: {error}"))?;
    let Some(tag) = value.get("tag_name").and_then(|v| v.as_str()) else {
        return Ok(None);
    };
    if Version::parse(tag).is_none() {
        return Ok(None);
    }
    let latest = tag.trim_start_matches(['v', 'V']).to_owned();
    let html_url = value.get("html_url").and_then(|v| v.as_str()).unwrap_or("");
    let url = if html_url.starts_with(RELEASES_URL_PREFIX) {
        html_url.to_owned()
    } else {
        format!("{RELEASES_TAG_PREFIX}{tag}")
    };
    Ok(Some(UpdateInfo {
        current: current.to_owned(),
        latest,
        url,
        newer: is_newer(tag, current),
    }))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn operation_guard_blocks_second_transaction_until_first_finishes() {
        for first in [OpKind::Install, OpKind::Uninstall, OpKind::Update] {
            for second in [OpKind::Install, OpKind::Uninstall, OpKind::Update] {
                let guard = Arc::new(OperationGuard::default());
                let permit = guard.try_begin(first).unwrap();
                assert!(guard.is_active());
                assert!(guard.try_begin(second).is_none());
                drop(permit);
                assert!(!guard.is_active());
                let next = guard.try_begin(second).unwrap();
                assert!(guard.is_active());
                drop(next);
            }
        }
    }

    #[test]
    fn parses_latest_release_json_and_compares_versions() {
        let release = r#"{
            "tag_name": "v1.2.0",
            "html_url": "https://github.com/ell-shad/flatpak-batch-installer-rs/releases/tag/v1.2.0"
        }"#;
        let info = parse_latest_release(release, "1.1.9").unwrap().unwrap();
        assert_eq!(info.latest, "1.2.0");
        assert_eq!(info.current, "1.1.9");
        assert!(info.newer);
        assert_eq!(
            info.url,
            "https://github.com/ell-shad/flatpak-batch-installer-rs/releases/tag/v1.2.0"
        );

        let prerelease = r#"{"tag_name": "1.3.0-rc.2"}"#;
        let info = parse_latest_release(prerelease, "1.3.0-rc.1")
            .unwrap()
            .unwrap();
        assert_eq!(info.latest, "1.3.0-rc.2");
        assert!(info.newer);
        assert_eq!(info.url, format!("{RELEASES_TAG_PREFIX}1.3.0-rc.2"));

        let same = r#"{"tag_name": "v1.2.0"}"#;
        assert!(!parse_latest_release(same, "1.2.0").unwrap().unwrap().newer);
        let older = r#"{"tag_name": "v1.0.0-rc.2"}"#;
        assert!(!parse_latest_release(older, "1.0.0").unwrap().unwrap().newer);
    }

    #[test]
    fn rejects_missing_or_invalid_release_tags() {
        let no_tag = r#"{"name": "release without tag"}"#;
        assert!(parse_latest_release(no_tag, "0.1.0").unwrap().is_none());
        let bad_tag = r#"{"tag_name": "nightly"}"#;
        assert!(parse_latest_release(bad_tag, "0.1.0").unwrap().is_none());
        let bad_json = "not json";
        assert!(parse_latest_release(bad_json, "0.1.0").is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn worker_queues_transactions_until_active_install_finishes() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!(
            "fbi-worker-guard-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("flatpak.log");
        let gate = dir.join("release-first");
        let script = format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"START $*\" >> '{}'\n\
             case \" $* \" in\n\
               *\" install \"*)\n\
                 i=0\n\
                 while [ ! -f '{}' ] && [ \"$i\" -lt 100 ]; do\n\
                   sleep 0.05\n\
                   i=$((i + 1))\n\
                 done\n\
                 ;;\n\
             esac\n\
             printf '%s\\n' \"ran $*\"\n\
             printf '%s\\n' \"END $*\" >> '{}'\n",
            log.display(),
            gate.display(),
            log.display()
        );
        let exe = dir.join("flatpak");
        std::fs::write(&exe, script).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();

        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        let (evt_tx, evt_rx) = std::sync::mpsc::channel();
        let cache_path = dir.join("catalog.json");
        let client = FlatpakClient::with_exe(exe);
        let worker = tokio::spawn(run_worker_with_client(client, cmd_rx, evt_tx, cache_path));

        let first_id = AppId::parse("org.example.First").unwrap();
        cmd_tx
            .send(WorkerCommand::Install {
                op_id: 1,
                installation: Installation::User,
                remote: RemoteName::flathub(),
                ids: vec![first_id],
            })
            .unwrap();

        let mut started = String::new();
        for _ in 0..150 {
            started = std::fs::read_to_string(&log).unwrap_or_default();
            if started.contains("START ") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            started.contains(" install "),
            "first install did not start: {started:?}"
        );

        let second_id = AppId::parse("org.example.Second").unwrap();
        cmd_tx
            .send(WorkerCommand::Uninstall {
                op_id: 2,
                installation: Installation::User,
                ids: vec![second_id],
            })
            .unwrap();
        cmd_tx
            .send(WorkerCommand::UpdateAll {
                op_id: 3,
                installation: Installation::User,
            })
            .unwrap();
        let third_id = AppId::parse("org.example.Third").unwrap();
        cmd_tx
            .send(WorkerCommand::Install {
                op_id: 4,
                installation: Installation::User,
                remote: RemoteName::flathub(),
                ids: vec![third_id],
            })
            .unwrap();

        tokio::time::sleep(Duration::from_millis(300)).await;
        let blocked = std::fs::read_to_string(&log).unwrap_or_default();
        let starts: Vec<_> = blocked
            .lines()
            .filter(|line| line.starts_with("START "))
            .collect();
        assert_eq!(
            starts.len(),
            1,
            "second transaction started early: {starts:?}"
        );
        assert!(starts[0].contains(" install "));
        assert!(!blocked.contains("uninstall"));
        assert!(!blocked.contains(" update "));
        assert!(!blocked.contains("org.example.Second"));
        assert!(!blocked.contains("org.example.Third"));

        std::fs::write(&gate, "go").unwrap();
        let mut finished = Vec::new();
        while finished.len() < 4 {
            let event = evt_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap_or_else(|error| panic!("missing worker event: {error}"));
            match event {
                WorkerEvent::OpFinished {
                    op_id,
                    kind,
                    exit_code,
                    ..
                } => {
                    assert_eq!(exit_code, 0);
                    finished.push((op_id, kind));
                }
                WorkerEvent::OpError { message, .. } => panic!("worker error: {message}"),
                _ => {}
            }
        }
        assert_eq!(
            finished,
            vec![
                (1, OpKind::Install),
                (2, OpKind::Uninstall),
                (3, OpKind::Update),
                (4, OpKind::Install),
            ]
        );
        let completed = std::fs::read_to_string(&log).unwrap_or_default();
        let starts: Vec<_> = completed
            .lines()
            .filter(|line| line.starts_with("START "))
            .collect();
        assert_eq!(
            starts.len(),
            4,
            "not all queued transactions ran: {starts:?}"
        );
        assert!(starts[1].contains(" uninstall "));
        assert!(starts[2].contains(" update "));
        assert!(starts[3].contains(" install "));

        drop(cmd_tx);
        worker.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
