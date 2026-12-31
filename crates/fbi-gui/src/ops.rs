//! Background engine thread: owns the Flatpak client and runs all operations.
//! UI state is never mutated from here; events flow back over a channel.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fbi_core::cache::cache_path_for;
use fbi_core::version::Version;
use fbi_core::{
    AppEntry, AppId, FlatpakError, FullRef, Installation, InstalledRef, PreflightReport,
    RemoteName, RemoteSummary, UpdateCandidate, is_newer, save_cache,
};
use fbi_flatpak::{
    CancelToken, EngineEvent, FlatpakClient, MAX_FLATPAKREPO_BYTES, OutputStream,
    PreflightProgress, parse_flatpakrepo, run_preflight_controlled,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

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
    RemoteModify,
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
            Self::RemoteModify => "Modify remote",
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

/// Event sender that also wakes the UI thread after every event (T10).
#[derive(Clone)]
struct EventBus {
    tx: Sender<WorkerEvent>,
    ctx: Option<egui::Context>,
}

impl EventBus {
    fn new(tx: Sender<WorkerEvent>, ctx: Option<egui::Context>) -> Self {
        Self { tx, ctx }
    }

    fn send(&self, event: WorkerEvent) -> Result<(), ()> {
        let result = self.tx.send(event).map_err(|_| ());
        if let Some(ctx) = &self.ctx {
            ctx.request_repaint();
        }
        result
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
    evt_tx: &EventBus,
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

#[derive(Debug, Clone)]
pub enum RepoSource {
    Url(String),
    File(PathBuf),
}

#[derive(Debug, Clone)]
pub struct RepoInspection {
    pub info: fbi_flatpak::FlatpakrepoInfo,
    /// What the user typed or chose, for display.
    pub source_label: String,
}

#[derive(Debug)]
pub enum WorkerCommand {
    InspectRepo {
        request_id: u64,
        source: RepoSource,
    },
    RefreshCatalog {
        op_id: u64,
        generation: u64,
        installation: Installation,
        /// `None` loads all configured remotes (R5).
        remote: Option<RemoteName>,
    },
    LoadAllInstalled,
    LoadRemotes {
        installation: Installation,
    },
    RunPreflight {
        op_id: u64,
        installation: Installation,
        /// Selected apps grouped by remote (R5).
        groups: Vec<(RemoteName, Vec<AppId>)>,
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
        refs: Vec<FullRef>,
    },
    UpdateAll {
        op_id: u64,
        installation: Installation,
    },
    UpdateSelected {
        op_id: u64,
        installation: Installation,
        refs: Vec<FullRef>,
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
        /// Downloaded or local `.flatpakrepo` text (R1). When set, the remote
        /// is added from a temporary file instead of the URL.
        repo_text: Option<String>,
        /// GPG key file for a raw repository URL (R1).
        gpg_key_file: Option<PathBuf>,
    },
    SetRemoteEnabled {
        op_id: u64,
        installation: Installation,
        remote: RemoteName,
        enabled: bool,
    },
    SetRemoteUrl {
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
    RepoInspected {
        request_id: u64,
        result: Result<RepoInspection, String>,
    },
    Catalog {
        op_id: u64,
        generation: u64,
        installation: Installation,
        remote: Option<RemoteName>,
        apps: Vec<AppEntry>,
    },
    CatalogFailed {
        op_id: u64,
        generation: u64,
        installation: Installation,
        remote: Option<RemoteName>,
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
        installation: Installation,
        groups: Vec<(RemoteName, Vec<AppId>)>,
        result: Result<PreflightReport, String>,
    },
    PreflightProgress {
        op_id: u64,
        done: usize,
        total: usize,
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
/// `ctx` wakes the UI thread after every event.
pub fn spawn_worker_with_exe(
    cache_dir: PathBuf,
    exe: Option<PathBuf>,
    ctx: Option<egui::Context>,
) -> (UnboundedSender<WorkerCommand>, Receiver<WorkerEvent>) {
    let (cmd_tx, cmd_rx) = unbounded_channel::<WorkerCommand>();
    let (evt_tx, evt_rx) = std::sync::mpsc::channel::<WorkerEvent>();
    let bus = EventBus::new(evt_tx.clone(), ctx);
    let fallback_bus = EventBus::new(evt_tx, None);
    let fallback_for_thread = fallback_bus.clone();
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
                    runtime.block_on(run_worker_with_client(client, cmd_rx, bus, cache_dir));
                }
                Err(error) => {
                    let _ = fallback_for_thread.send(WorkerEvent::InstalledFailed {
                        message: format!("Could not start engine runtime: {error}"),
                    });
                }
            }
        });
    if let Err(error) = spawned {
        let _ = fallback_bus.send(WorkerEvent::InstalledFailed {
            message: format!("Could not start engine thread: {error}"),
        });
    }
    (cmd_tx, evt_rx)
}

async fn run_worker_with_client(
    client: FlatpakClient,
    mut cmd_rx: UnboundedReceiver<WorkerCommand>,
    evt_tx: EventBus,
    cache_dir: PathBuf,
) {
    let tokens: Arc<Mutex<HashMap<u64, CancelToken>>> = Arc::new(Mutex::new(HashMap::new()));
    let guard = Arc::new(OperationGuard::default());
    let mut pending: VecDeque<WorkerCommand> = VecDeque::new();
    loop {
        // Dispatch work that can start now.
        loop {
            if guard.is_active() {
                break;
            }
            let Some(command) = pending.pop_front() else {
                break;
            };
            dispatch(command, &client, &evt_tx, &cache_dir, &tokens, &guard);
        }
        let waiting_for_transaction = guard.is_active() || !pending.is_empty();
        let next = if waiting_for_transaction {
            // A transaction is running somewhere else; check again shortly.
            tokio::select! {
                command = cmd_rx.recv() => command,
                _ = tokio::time::sleep(Duration::from_millis(25)) => continue,
            }
        } else {
            cmd_rx.recv().await
        };
        let Some(command) = next else {
            return;
        };
        if let Some((op_id, _)) = transaction_info(&command)
            && (guard.is_active() || !pending.is_empty())
        {
            pre_register_token(op_id, &tokens);
            pending.push_back(command);
        } else {
            dispatch(command, &client, &evt_tx, &cache_dir, &tokens, &guard);
        }
    }
}

fn dispatch(
    command: WorkerCommand,
    client: &FlatpakClient,
    evt_tx: &EventBus,
    cache_dir: &Path,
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
            op_id,
            generation,
            installation,
            remote,
        } => {
            let client = client.clone();
            let tx = evt_tx.clone();
            let cache_file = cache_path_for(cache_dir, &installation, remote.as_ref());
            tokio::spawn(async move {
                let requested_remote = remote.clone();
                let apps_result: Result<Vec<AppEntry>, (String, Option<String>, bool)> =
                    match remote {
                        Some(remote) => {
                            let single = client.clone().with_remote(remote.clone());
                            match single.catalog(&installation).await {
                                Ok(mut apps) => {
                                    for app in &mut apps {
                                        app.remote = Some(remote.clone());
                                    }
                                    Ok(apps)
                                }
                                Err(error) => {
                                    let repairable =
                                        matches!(error, FlatpakError::RemoteBroken { .. });
                                    Err((error.to_string(), error.hint(), repairable))
                                }
                            }
                        }
                        None => {
                            // R5: load all configured remotes and tag every entry.
                            match client.remote_summaries(&installation).await {
                                Ok(remotes) => {
                                    if remotes.is_empty() {
                                        Err((
                                            "No remotes are configured for this installation."
                                                .to_owned(),
                                            Some(
                                                "Add a remote in Options or add Flathub."
                                                    .to_owned(),
                                            ),
                                            false,
                                        ))
                                    } else {
                                        let mut all = Vec::new();
                                        let mut errors = Vec::new();
                                        for summary in remotes {
                                            let remote_client =
                                                client.clone().with_remote(summary.name.clone());
                                            match remote_client.catalog(&installation).await {
                                                Ok(mut rows) => {
                                                    for app in &mut rows {
                                                        app.remote = Some(summary.name.clone());
                                                    }
                                                    all.extend(rows);
                                                }
                                                Err(error) => errors
                                                    .push(format!("{}: {error}", summary.name)),
                                            }
                                        }
                                        if all.is_empty() && !errors.is_empty() {
                                            Err((
                                                format!(
                                                    "Could not load any remote catalog: {}",
                                                    errors.join("; ")
                                                ),
                                                None,
                                                false,
                                            ))
                                        } else {
                                            if !errors.is_empty() {
                                                let _ = tx.send(WorkerEvent::Status {
                                                    message: format!(
                                                        "Some remote catalogs failed: {}",
                                                        errors.join("; ")
                                                    ),
                                                });
                                            }
                                            Ok(all)
                                        }
                                    }
                                }
                                Err(error) => {
                                    let repairable =
                                        matches!(error, FlatpakError::RemoteBroken { .. });
                                    Err((error.to_string(), error.hint(), repairable))
                                }
                            }
                        }
                    };
                match apps_result {
                    Ok(apps) => {
                        if let Err(error) =
                            save_cache(&cache_file, &apps, fbi_core::cache::now_unix_secs())
                        {
                            let _ = tx.send(WorkerEvent::Status {
                                message: format!("Catalog cache was not saved: {error}"),
                            });
                        }
                        let _ = tx.send(WorkerEvent::Catalog {
                            op_id,
                            generation,
                            installation,
                            remote: requested_remote,
                            apps,
                        });
                    }
                    Err((message, hint, repairable)) => {
                        let _ = tx.send(WorkerEvent::CatalogFailed {
                            op_id,
                            generation,
                            installation,
                            remote: requested_remote,
                            message,
                            hint,
                            repairable,
                        });
                    }
                }
            });
        }
        WorkerCommand::InspectRepo { request_id, source } => {
            let tx = evt_tx.clone();
            tokio::spawn(async move {
                let result = tokio::task::spawn_blocking(move || inspect_repo(&source)).await;
                let result = match result {
                    Ok(result) => result,
                    Err(error) => Err(format!("repo inspection stopped: {error}")),
                };
                let _ = tx.send(WorkerEvent::RepoInspected { request_id, result });
            });
        }
        WorkerCommand::SetRemoteEnabled {
            op_id,
            installation,
            remote,
            enabled,
        } => {
            let client = client.clone();
            let tx = evt_tx.clone();
            tokio::spawn(async move {
                let result = client
                    .set_remote_enabled(&installation, &remote, enabled)
                    .await;
                let _ = tx.send(WorkerEvent::RemotesChanged);
                match result {
                    Ok(()) => {
                        let _ = tx.send(WorkerEvent::Status {
                            message: format!(
                                "Remote '{remote}' {}.",
                                if enabled { "enabled" } else { "disabled" }
                            ),
                        });
                        let _ = tx.send(WorkerEvent::OpFinished {
                            op_id,
                            kind: OpKind::RemoteModify,
                            exit_code: 0,
                            cancelled: false,
                            timed_out: false,
                        });
                    }
                    Err(error) => {
                        let _ = tx.send(WorkerEvent::OpError {
                            op_id,
                            kind: OpKind::RemoteModify,
                            message: error.to_string(),
                            hint: error.hint(),
                        });
                    }
                }
            });
        }
        WorkerCommand::SetRemoteUrl {
            op_id,
            installation,
            remote,
            url,
        } => {
            let client = client.clone();
            let tx = evt_tx.clone();
            tokio::spawn(async move {
                let result = client.set_remote_url(&installation, &remote, &url).await;
                let _ = tx.send(WorkerEvent::RemotesChanged);
                match result {
                    Ok(()) => {
                        let _ = tx.send(WorkerEvent::Status {
                            message: format!("Remote '{remote}' URL updated."),
                        });
                        let _ = tx.send(WorkerEvent::OpFinished {
                            op_id,
                            kind: OpKind::RemoteModify,
                            exit_code: 0,
                            cancelled: false,
                            timed_out: false,
                        });
                    }
                    Err(error) => {
                        let _ = tx.send(WorkerEvent::OpError {
                            op_id,
                            kind: OpKind::RemoteModify,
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
                let mut updates: Vec<UpdateCandidate> = Vec::new();
                let mut errors: Vec<String> = Vec::new();
                for installation in [Installation::User, Installation::System] {
                    append_rows(
                        &mut all,
                        client.installed(&installation).await,
                        &installation,
                        "apps",
                        &mut errors,
                    );
                    append_rows(
                        &mut all,
                        client.installed_runtimes(&installation).await,
                        &installation,
                        "runtimes",
                        &mut errors,
                    );
                    let remotes = match client.remote_summaries(&installation).await {
                        Ok(remotes) => remotes,
                        Err(error) => {
                            errors.push(format!("{installation}: remotes: {error}"));
                            Vec::new()
                        }
                    };
                    for remote in remotes {
                        match client
                            .available_updates_for(&installation, &remote.name)
                            .await
                        {
                            Ok(rows) => updates.extend(rows),
                            Err(error) => errors.push(format!(
                                "{installation} / {}: updates: {error}",
                                remote.name
                            )),
                        }
                    }
                }
                let _ = tx.send(WorkerEvent::Installed { rows: all });
                let _ = tx.send(WorkerEvent::Updates { rows: updates });
                if !errors.is_empty() {
                    let _ = tx.send(WorkerEvent::InstalledFailed {
                        message: format!(
                            "Some installed lists could not be read (results may be partial): {}",
                            errors.join("; ")
                        ),
                    });
                }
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
            groups,
        } => {
            // Capture every plan parameter now, so selector changes during
            // preflight cannot change what is reviewed and installed.
            let plan_installation = installation.clone();
            let plan_groups = groups.clone();
            let client = client.clone();
            let tx = evt_tx.clone();
            let token = take_or_create_token(op_id, tokens);
            let tokens = tokens.clone();
            tokio::spawn(async move {
                let total: usize = groups.iter().map(|(_, ids)| ids.len()).sum();
                let mut completed = 0usize;
                let mut merged: Option<PreflightReport> = None;
                let mut failure: Option<String> = None;
                for (remote, ids) in groups {
                    if token.is_cancelled() {
                        failure = Some(FlatpakError::Cancelled.to_string());
                        break;
                    }
                    let remote_client = client.clone().with_remote(remote);
                    let base = completed;
                    let (progress_tx, mut progress_rx) =
                        tokio::sync::mpsc::channel::<PreflightProgress>(64);
                    let progress_forward = {
                        let tx = tx.clone();
                        tokio::spawn(async move {
                            while let Some(progress) = progress_rx.recv().await {
                                let _ = tx.send(WorkerEvent::PreflightProgress {
                                    op_id,
                                    done: base + progress.done,
                                    total,
                                });
                            }
                        })
                    };
                    let result = run_preflight_controlled(
                        &remote_client,
                        &installation,
                        &ids,
                        Some(progress_tx),
                        token.clone(),
                    )
                    .await;
                    let _ = progress_forward.await;
                    match result {
                        Ok(report) => {
                            completed += ids.len();
                            match &mut merged {
                                Some(existing) => existing.merge(report),
                                None => merged = Some(report),
                            }
                        }
                        Err(error) => {
                            failure = Some(error.to_string());
                            break;
                        }
                    }
                }
                if let Ok(mut guard) = tokens.lock() {
                    guard.remove(&op_id);
                }
                let result = match (merged, failure) {
                    (_, Some(error)) => Err(error),
                    (Some(report), None) => Ok(report),
                    (None, None) => Err("no apps were selected".to_owned()),
                };
                let _ = tx.send(WorkerEvent::Preflight {
                    op_id,
                    installation: plan_installation,
                    groups: plan_groups,
                    result,
                });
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
            if token.is_cancelled() {
                if let Ok(mut guard) = tokens.lock() {
                    guard.remove(&op_id);
                }
                let _ = tx.send(WorkerEvent::OpFinished {
                    op_id,
                    kind: OpKind::Install,
                    exit_code: 130,
                    cancelled: true,
                    timed_out: false,
                });
                return;
            }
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
            refs,
        } => {
            let Some(permit) = begin_transaction(guard, evt_tx, op_id, OpKind::Uninstall) else {
                return;
            };
            let client = client.clone();
            let tx = evt_tx.clone();
            let token = take_or_create_token(op_id, tokens);
            if token.is_cancelled() {
                if let Ok(mut guard) = tokens.lock() {
                    guard.remove(&op_id);
                }
                let _ = tx.send(WorkerEvent::OpFinished {
                    op_id,
                    kind: OpKind::Uninstall,
                    exit_code: 130,
                    cancelled: true,
                    timed_out: false,
                });
                return;
            }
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
                    .uninstall(&installation, &refs, Some(line_tx), token)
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
            refs,
        } => {
            spawn_update(
                client.clone(),
                evt_tx,
                tokens,
                guard,
                op_id,
                installation,
                refs,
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
            repo_text,
            gpg_key_file,
        } => {
            let client = client.clone();
            let tx = evt_tx.clone();
            tokio::spawn(async move {
                // N5: check for an existing name first and report a conflict.
                let existing = client.remote_summaries(&installation).await.ok();
                if let Some(rows) = &existing
                    && let Some(found) = rows.iter().find(|row| row.name == remote)
                {
                    let current_url = found.url.as_deref().unwrap_or("(unknown URL)");
                    let _ = tx.send(WorkerEvent::RemotesChanged);
                    let _ = tx.send(WorkerEvent::OpError {
                        op_id,
                        kind: OpKind::AddRemote,
                        message: format!(
                            "A remote named '{remote}' already exists in the {installation} \
                             installation ({current_url}). Nothing was changed."
                        ),
                        hint: Some(
                            "Choose another remote name, or remove the existing remote in \
                             Options."
                                .to_owned(),
                        ),
                    });
                    return;
                }
                // R1: add from a local temp .flatpakrepo, or with a key file for
                // a raw repository URL. `--no-gpg-verify` is never used.
                let add_result = if let Some(repo_text) = &repo_text {
                    match write_temp_repo(repo_text) {
                        Ok((file, path)) => {
                            let result = client
                                .add_remote_from_file(&installation, &remote, &path)
                                .await;
                            drop(file);
                            result
                        }
                        Err(error) => Err(FlatpakError::Io(error)),
                    }
                } else if let Some(key_file) = &gpg_key_file {
                    client
                        .add_remote_with_key(&installation, &remote, &url, key_file)
                        .await
                } else {
                    client.add_remote(&installation, &remote, &url).await
                };
                match add_result {
                    Ok(()) => {
                        // R2: verify the new remote before reporting success.
                        match client.verify_remote(&installation, &remote).await {
                            Ok(count) => {
                                let appstream = client
                                    .clone()
                                    .with_remote(remote.clone())
                                    .update_appstream(&installation)
                                    .await;
                                let _ = tx.send(WorkerEvent::RemotesChanged);
                                let _ = tx.send(WorkerEvent::Status {
                                    message: format!(
                                        "Remote '{remote}' added; verification found \
                                         {count} app(s)."
                                    ),
                                });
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
                                                "AppStream metadata refresh failed after \
                                                 adding the {remote} remote: {error}"
                                            ),
                                            hint: error.hint(),
                                        });
                                    }
                                }
                            }
                            Err(error) => {
                                let rollback =
                                    client.remove_remote(&installation, &remote, false).await;
                                let _ = tx.send(WorkerEvent::RemotesChanged);
                                let rollback_text = match rollback {
                                    Ok(()) => "The remote was removed again.".to_owned(),
                                    Err(remove_error) => format!(
                                        "Automatic removal failed ({remove_error}); remove it \
                                         in Options."
                                    ),
                                };
                                let _ = tx.send(WorkerEvent::OpError {
                                    op_id,
                                    kind: OpKind::AddRemote,
                                    message: format!(
                                        "Remote '{remote}' was added but could not be \
                                         verified: {error}. {rollback_text}"
                                    ),
                                    hint: error.hint(),
                                });
                            }
                        }
                    }
                    Err(error) => {
                        // A failed add can still leave the remote configured.
                        // Re-read the list and offer to remove only this remote.
                        let created = match client.remote_summaries(&installation).await {
                            Ok(rows) => {
                                rows.iter().any(|row| row.name == remote)
                                    && !existing.as_ref().is_some_and(|rows| {
                                        rows.iter().any(|row| row.name == remote)
                                    })
                            }
                            Err(_) => false,
                        };
                        let _ = tx.send(WorkerEvent::RemotesChanged);
                        let hint = if created {
                            Some(format!(
                                "Flatpak added the remote '{remote}' but verification failed. \
                                 Remove it in Options if you do not want to keep it."
                            ))
                        } else {
                            error.hint()
                        };
                        let _ = tx.send(WorkerEvent::OpError {
                            op_id,
                            kind: OpKind::AddRemote,
                            message: if created {
                                format!("{error} The remote '{remote}' was left configured.")
                            } else {
                                error.to_string()
                            },
                            hint,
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
                let result = client.remove_remote(&installation, &remote, false).await;
                let _ = tx.send(WorkerEvent::RemotesChanged);
                match result {
                    Ok(()) => {
                        let _ = tx.send(WorkerEvent::OpFinished {
                            op_id,
                            kind: OpKind::RemoveRemote,
                            exit_code: 0,
                            cancelled: false,
                            timed_out: false,
                        });
                    }
                    Err(error) => {
                        // R4: when removal is refused, list installed refs that
                        // still use this remote.
                        let mut users: Vec<String> = Vec::new();
                        for row in [
                            client.installed(&installation).await,
                            client.installed_runtimes(&installation).await,
                        ]
                        .into_iter()
                        .flatten()
                        .flatten()
                        {
                            if row.origin.as_deref() == Some(remote.as_str())
                                && let Ok(reference) = FullRef::from_installed(&row)
                            {
                                users.push(reference.to_ref_string());
                            }
                        }
                        users.sort();
                        users.dedup();
                        let usage = (!users.is_empty()).then(|| {
                            format!("Installed refs that use this remote: {}", users.join(", "))
                        });
                        let hint = match (error.hint(), usage) {
                            (Some(base), Some(usage)) => Some(format!("{base}\n{usage}")),
                            (None, Some(usage)) => Some(usage),
                            (Some(base), None) => Some(base),
                            (None, None) => None,
                        };
                        let _ = tx.send(WorkerEvent::OpError {
                            op_id,
                            kind: OpKind::RemoveRemote,
                            message: error.to_string(),
                            hint,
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

fn inspect_repo(source: &RepoSource) -> Result<RepoInspection, String> {
    match source {
        RepoSource::Url(url) => {
            if !url.starts_with("https://") {
                return Err("Repository file URLs must use HTTPS.".to_owned());
            }
            let text =
                fbi_flatpak::http::get_text(url, MAX_FLATPAKREPO_BYTES, Duration::from_secs(15))?;
            let info = parse_flatpakrepo(&text)?;
            Ok(RepoInspection {
                info,
                source_label: url.clone(),
            })
        }
        RepoSource::File(path) => {
            let meta = std::fs::metadata(path)
                .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
            if !meta.is_file() {
                return Err("The chosen path is not a file.".to_owned());
            }
            if meta.len() as usize > MAX_FLATPAKREPO_BYTES {
                return Err(format!(
                    "The .flatpakrepo file is too large (limit {MAX_FLATPAKREPO_BYTES} bytes)."
                ));
            }
            let text = std::fs::read_to_string(path)
                .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
            let info = parse_flatpakrepo(&text)?;
            Ok(RepoInspection {
                info,
                source_label: path.display().to_string(),
            })
        }
    }
}

fn write_temp_repo(text: &str) -> Result<(tempfile::NamedTempFile, PathBuf), String> {
    use std::io::Write;
    let mut file = tempfile::Builder::new()
        .prefix("fbi-repo-")
        .suffix(".flatpakrepo")
        .tempfile()
        .map_err(|error| error.to_string())?;
    file.write_all(text.as_bytes())
        .map_err(|error| error.to_string())?;
    file.flush().map_err(|error| error.to_string())?;
    let path = file.path().to_path_buf();
    Ok((file, path))
}

fn append_rows<T>(
    target: &mut Vec<T>,
    result: Result<Vec<T>, FlatpakError>,
    installation: &Installation,
    what: &str,
    errors: &mut Vec<String>,
) {
    match result {
        Ok(rows) => target.extend(rows),
        Err(error) => errors.push(format!("{installation}: {what}: {error}")),
    }
}

fn spawn_update(
    client: FlatpakClient,
    evt_tx: &EventBus,
    tokens: &Arc<Mutex<HashMap<u64, CancelToken>>>,
    guard: &Arc<OperationGuard>,
    op_id: u64,
    installation: Installation,
    refs: Vec<FullRef>,
) {
    let Some(permit) = begin_transaction(guard, evt_tx, op_id, OpKind::Update) else {
        return;
    };
    let tx = evt_tx.clone();
    let token = take_or_create_token(op_id, tokens);
    if token.is_cancelled() {
        if let Ok(mut guard) = tokens.lock() {
            guard.remove(&op_id);
        }
        let _ = tx.send(WorkerEvent::OpFinished {
            op_id,
            kind: OpKind::Update,
            exit_code: 130,
            cancelled: true,
            timed_out: false,
        });
        return;
    }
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
            .update(&installation, &refs, Some(line_tx), token)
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
    let text = match fbi_flatpak::http::get_raw(
        RELEASES_API,
        256 * 1024,
        Duration::from_secs(10),
        Some(&[("Accept", "application/vnd.github+json")]),
    ) {
        Ok(Some(text)) => text,
        Ok(None) => return Ok(None),
        Err(error) => return Err(error),
    };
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

        let (cmd_tx, cmd_rx) = unbounded_channel();
        let (evt_tx, evt_rx) = std::sync::mpsc::channel();
        let cache_dir = dir.join("cache");
        let client = FlatpakClient::with_exe(exe);
        let worker = tokio::spawn(run_worker_with_client(
            client,
            cmd_rx,
            EventBus::new(evt_tx, None),
            cache_dir,
        ));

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
        let second_ref =
            FullRef::new(fbi_core::RefKind::App, second_id, "x86_64", "stable").unwrap();
        cmd_tx
            .send(WorkerCommand::Uninstall {
                op_id: 2,
                installation: Installation::User,
                refs: vec![second_ref],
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
        assert!(starts[1].contains("app/org.example.Second/x86_64/stable"));
        assert!(starts[2].contains(" update "));
        assert!(starts[3].contains(" install "));

        drop(cmd_tx);
        worker.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
