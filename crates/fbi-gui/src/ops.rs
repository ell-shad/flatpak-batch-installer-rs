//! Background engine thread: owns the Flatpak client and runs all operations.
//! UI state is never mutated from here; events flow back over a channel.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fbi_core::version::Version;
use fbi_core::{
    AppEntry, AppId, Installation, InstalledRef, PreflightReport, is_newer, save_cache,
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
}

impl OpKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Refresh => "Refresh catalog",
            Self::Preflight => "Preflight checks",
            Self::Install => "Install",
            Self::Uninstall => "Uninstall",
            Self::Update => "Update All",
            Self::UpdateAppstream => "Refresh AppStream metadata",
            Self::AddRemote => "Add Flathub remote",
        }
    }
}

#[derive(Debug)]
pub enum WorkerCommand {
    RefreshCatalog {
        installation: Installation,
    },
    LoadAllInstalled,
    RunPreflight {
        op_id: u64,
        installation: Installation,
        ids: Vec<AppId>,
    },
    Install {
        op_id: u64,
        installation: Installation,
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
    UpdateAppstream {
        op_id: u64,
        installation: Installation,
    },
    AddRemote {
        op_id: u64,
        installation: Installation,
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
    },
    Installed {
        rows: Vec<InstalledRef>,
    },
    InstalledFailed {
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
    RemoteAdded,
    Status {
        message: String,
    },
    UpdateChecked {
        result: Result<Option<UpdateInfo>, String>,
    },
}

pub fn spawn_worker(cache_path: PathBuf) -> (Sender<WorkerCommand>, Receiver<WorkerEvent>) {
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
                    runtime.block_on(run_worker(cmd_rx, evt_tx, cache_path));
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

async fn run_worker(
    cmd_rx: Receiver<WorkerCommand>,
    evt_tx: Sender<WorkerEvent>,
    cache_path: PathBuf,
) {
    let client = FlatpakClient::discover();
    let tokens: Arc<Mutex<HashMap<u64, CancelToken>>> = Arc::new(Mutex::new(HashMap::new()));
    loop {
        loop {
            match cmd_rx.try_recv() {
                Ok(command) => {
                    dispatch(command, &client, &evt_tx, &cache_path, &tokens);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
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
        WorkerCommand::RefreshCatalog { installation } => {
            let client = client.clone();
            let tx = evt_tx.clone();
            let cache_path = cache_path.to_path_buf();
            tokio::spawn(async move {
                match client.catalog(&installation).await {
                    Ok(apps) => {
                        let _ = save_cache(&cache_path, &apps, fbi_core::cache::now_unix_secs());
                        let _ = tx.send(WorkerEvent::Catalog { apps });
                    }
                    Err(error) => {
                        let _ = tx.send(WorkerEvent::CatalogFailed {
                            message: error.to_string(),
                            hint: error.hint(),
                        });
                    }
                }
            });
        }
        WorkerCommand::LoadAllInstalled => {
            let client = client.clone();
            let tx = evt_tx.clone();
            tokio::spawn(async move {
                let mut all: Vec<InstalledRef> = Vec::new();
                for installation in [Installation::User, Installation::System] {
                    if let Ok(rows) = client.installed(&installation).await {
                        all.extend(rows);
                    }
                }
                let _ = tx.send(WorkerEvent::Installed { rows: all });
            });
        }
        WorkerCommand::RunPreflight {
            op_id,
            installation,
            ids,
        } => {
            let client = client.clone();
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
            ids,
        } => {
            let client = client.clone();
            let tx = evt_tx.clone();
            let token = CancelToken::new();
            if let Ok(mut guard) = tokens.lock() {
                guard.insert(op_id, token.clone());
            }
            let tokens = tokens.clone();
            tokio::spawn(async move {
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
            let client = client.clone();
            let tx = evt_tx.clone();
            let token = CancelToken::new();
            if let Ok(mut guard) = tokens.lock() {
                guard.insert(op_id, token.clone());
            }
            let tokens = tokens.clone();
            tokio::spawn(async move {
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
            let client = client.clone();
            let tx = evt_tx.clone();
            let token = CancelToken::new();
            if let Ok(mut guard) = tokens.lock() {
                guard.insert(op_id, token.clone());
            }
            let tokens = tokens.clone();
            tokio::spawn(async move {
                let (line_tx, mut line_rx) = tokio::sync::mpsc::channel::<EngineEvent>(256);
                let forward_tx = tx.clone();
                let forward = tokio::spawn(async move {
                    while let Some(event) = line_rx.recv().await {
                        if let EngineEvent::Line { stream, text } = event {
                            let _ = forward_tx.send(WorkerEvent::OpLine { stream, text });
                        }
                    }
                });
                let result = client.update(&installation, Some(line_tx), token).await;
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
        WorkerCommand::UpdateAppstream {
            op_id,
            installation,
        } => {
            let client = client.clone();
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
        } => {
            let client = client.clone();
            let tx = evt_tx.clone();
            tokio::spawn(async move {
                let result = client.add_flathub(&installation).await;
                match result {
                    Ok(()) => {
                        let _ = client.update_appstream(&installation).await;
                        let _ = tx.send(WorkerEvent::RemoteAdded);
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
                            message: error.to_string(),
                            hint: error.hint(),
                        });
                    }
                }
            });
        }
    }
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
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| format!("invalid release data: {error}"))?;
    let current = env!("CARGO_PKG_VERSION");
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
