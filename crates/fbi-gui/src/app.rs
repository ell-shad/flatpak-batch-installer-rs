//! Application state and egui views. The UI thread is the only mutator of UI state.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::Duration;

use eframe::egui;
use egui_extras::{Column, TableBuilder};
use fbi_core::filters::{StatusFilter, categories, category_display_name};
use fbi_core::preflight::Severity;
use fbi_core::selection::{load_selection, save_selection};
use fbi_core::{
    Action, AppEntry, AppId, Installation, InstalledRef, PreflightReport, RefKind, RemoteName,
    RemoteSummary, Scope, format_bytes, load_cache, validate_remote_url,
};
use fbi_flatpak::{OutputStream, appstream_active_dir};
use serde::{Deserialize, Serialize};

use crate::ops::{OpKind, UpdateInfo, WorkerCommand, WorkerEvent, spawn_worker_with_exe};

const MAX_LOG_LINES: usize = 5000;
const GITHUB_PROFILE: &str = "https://github.com/ell-shad";
const SOURCE_REPO: &str = "https://github.com/ell-shad/flatpak-batch-installer-rs";
const MAX_SCREENSHOT_BYTES: u64 = 12 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ThemePref {
    System,
    Light,
    Dark,
}

impl ThemePref {
    fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
    fn next(self) -> Self {
        match self {
            Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::System,
        }
    }
}

fn default_check_updates() -> bool {
    true
}

fn default_remote() -> RemoteName {
    RemoteName::flathub()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Settings {
    theme: ThemePref,
    scope: Scope,
    #[serde(default = "default_check_updates")]
    check_updates: bool,
    #[serde(default = "default_remote")]
    remote: RemoteName,
    #[serde(default)]
    show_runtimes: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemePref::System,
            scope: Scope::User,
            check_updates: true,
            remote: RemoteName::flathub(),
            show_runtimes: false,
        }
    }
}

#[derive(Clone)]
struct AppPaths {
    config_dir: PathBuf,
    cache_dir: PathBuf,
    state_dir: PathBuf,
}

impl AppPaths {
    fn discover() -> Self {
        if let Some(base) = directories::BaseDirs::new() {
            let home = base.home_dir();
            let state_dir = std::env::var_os("XDG_STATE_HOME")
                .filter(|v| !v.is_empty())
                .map(|v| PathBuf::from(v).join("fbi"))
                .unwrap_or_else(|| home.join(".local/state/fbi"));
            Self {
                config_dir: base.config_dir().join("fbi"),
                cache_dir: base.cache_dir().join("fbi"),
                state_dir,
            }
        } else {
            Self {
                config_dir: PathBuf::from("."),
                cache_dir: PathBuf::from("."),
                state_dir: PathBuf::from("."),
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Catalog,
    Installed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CatalogSort {
    Name,
    Category,
    AppId,
    Summary,
    Size,
    Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstalledSort {
    Name,
    AppId,
    Version,
    Update,
    Kind,
    Installation,
    Arch,
    Branch,
    Origin,
}

enum ScreenshotState {
    Loading(Receiver<Result<Vec<u8>, String>>),
    Ready {
        texture: egui::TextureHandle,
        size: [usize; 2],
    },
    Failed(String),
}

#[derive(Debug, Clone)]
struct ScreenshotViewer {
    app_id: AppId,
    app_name: String,
    urls: Vec<String>,
    index: usize,
}

#[derive(Debug, Clone)]
struct ActiveOp {
    kind: OpKind,
    installation: Option<Installation>,
}

#[derive(Debug, Clone)]
struct PreflightModal {
    report: PreflightReport,
}

#[derive(Debug, Clone)]
enum ConfirmKind {
    Uninstall {
        groups: Vec<(Installation, Vec<AppId>)>,
    },
    UpdateAll {
        installation: Installation,
    },
    UpdateSelected {
        groups: Vec<(Installation, Vec<AppId>)>,
    },
    AddRemote {
        installation: Installation,
        remote: RemoteName,
        url: String,
    },
    RemoveRemote {
        installation: Installation,
        remote: RemoteName,
    },
    RepairRemote {
        installation: Installation,
        remote: RemoteName,
    },
}

#[derive(Debug, Clone)]
struct ConfirmState {
    kind: ConfirmKind,
    lines: Vec<String>,
}

pub struct FbiApp {
    paths: AppPaths,
    settings: Settings,
    system_dark: bool,
    applied_dark: Option<bool>,
    cmd_tx: Sender<WorkerCommand>,
    evt_rx: Receiver<WorkerEvent>,

    tab: Tab,
    catalog: Vec<AppEntry>,
    appstream_dir: Option<PathBuf>,
    catalog_from_cache: bool,
    catalog_stale: bool,
    installed: Vec<InstalledRef>,
    installed_loading: bool,
    loading_installed: bool,
    updates: BTreeMap<(Installation, AppId), Option<String>>,
    remotes: Vec<RemoteSummary>,
    remotes_loading: bool,
    remote_repair_needed: bool,

    selection: BTreeSet<AppId>,
    selected_installed: BTreeSet<(Installation, AppId)>,
    query: String,
    installed_query: String,
    status_filter: StatusFilter,
    category_filter: Option<String>,
    detail_app: Option<AppId>,
    catalog_sort: (CatalogSort, bool),
    installed_sort: (InstalledSort, bool),
    screenshot_viewer: Option<ScreenshotViewer>,
    screenshot_cache: HashMap<String, ScreenshotState>,
    new_remote_name: String,
    new_remote_url: String,

    log: VecDeque<String>,
    show_log: bool,
    status_message: String,
    error: Option<String>,

    active_ops: BTreeMap<u64, ActiveOp>,
    next_op_id: u64,
    preflight_running: bool,
    preflight_modal: Option<PreflightModal>,
    confirm_modal: Option<ConfirmState>,
    show_help: bool,
    show_shortcuts: bool,
    show_options: bool,
    show_about: bool,
    update_checking: bool,
    update_available: Option<UpdateInfo>,
    update_status: Option<String>,
}

impl FbiApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        Self::build(&cc.egui_ctx, AppPaths::discover(), None)
    }

    #[cfg(test)]
    fn with_test_paths(
        cc: &eframe::CreationContext<'_>,
        paths: AppPaths,
        flatpak_exe: Option<PathBuf>,
    ) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        Self::build(&cc.egui_ctx, paths, flatpak_exe)
    }

    fn build(ctx: &egui::Context, paths: AppPaths, flatpak_exe: Option<PathBuf>) -> Self {
        let _ = ctx;
        let settings = fs::read_to_string(paths.config_dir.join("settings.json"))
            .ok()
            .and_then(|raw| serde_json::from_str::<Settings>(&raw).ok())
            .unwrap_or_default();
        let system_dark = matches!(dark_light::detect(), Ok(dark_light::Mode::Dark));
        let cache_path = paths.cache_dir.join("catalog.json");
        let (catalog, catalog_from_cache, catalog_stale) = match load_cache(&cache_path, None) {
            Some(cached) => (cached.apps, true, cached.stale),
            None => (Vec::new(), false, false),
        };
        let (cmd_tx, evt_rx) = spawn_worker_with_exe(cache_path, flatpak_exe);
        let remote = settings.remote.clone();
        let _ = cmd_tx.send(WorkerCommand::LoadAllInstalled {
            remote: remote.clone(),
        });
        let installation = Installation::from_scope(settings.scope);
        let appstream_dir = appstream_active_dir(&installation, &remote);
        let _ = cmd_tx.send(WorkerCommand::RefreshCatalog {
            installation: installation.clone(),
            remote,
        });
        let _ = cmd_tx.send(WorkerCommand::LoadRemotes { installation });
        let check_updates = settings.check_updates;
        if check_updates {
            let _ = cmd_tx.send(WorkerCommand::CheckUpdate);
        }
        Self {
            paths,
            settings,
            system_dark,
            applied_dark: None,
            cmd_tx,
            evt_rx,
            tab: Tab::Catalog,
            catalog,
            appstream_dir,
            catalog_from_cache,
            catalog_stale,
            installed: Vec::new(),
            installed_loading: true,
            loading_installed: false,
            updates: BTreeMap::new(),
            remotes: Vec::new(),
            remotes_loading: true,
            remote_repair_needed: false,
            selection: BTreeSet::new(),
            selected_installed: BTreeSet::new(),
            query: String::new(),
            installed_query: String::new(),
            status_filter: StatusFilter::All,
            category_filter: None,
            detail_app: None,
            catalog_sort: (CatalogSort::Name, true),
            installed_sort: (InstalledSort::Name, true),
            screenshot_viewer: None,
            screenshot_cache: HashMap::new(),
            new_remote_name: String::new(),
            new_remote_url: String::new(),
            log: VecDeque::new(),
            show_log: false,
            status_message: "Ready.".to_owned(),
            error: None,
            active_ops: BTreeMap::new(),
            next_op_id: 1,
            preflight_running: false,
            preflight_modal: None,
            confirm_modal: None,
            show_help: false,
            show_shortcuts: false,
            show_options: false,
            show_about: false,
            update_checking: check_updates,
            update_available: None,
            update_status: if check_updates {
                Some("Checking for updates...".to_owned())
            } else {
                None
            },
        }
    }

    fn installation(&self) -> Installation {
        Installation::from_scope(self.settings.scope)
    }

    fn refresh_appstream_dir(&mut self) {
        self.appstream_dir = appstream_active_dir(&self.installation(), &self.settings.remote);
    }

    fn refresh_remotes(&mut self) {
        self.remotes_loading = true;
        let installation = self.installation();
        let _ = self
            .cmd_tx
            .send(WorkerCommand::LoadRemotes { installation });
    }

    fn selected_download(&self) -> (u64, bool) {
        let mut total = 0u64;
        let mut missing = false;
        for id in &self.selection {
            match self
                .catalog
                .iter()
                .find(|app| &app.app_id == id)
                .and_then(|app| app.download_size)
            {
                Some(size) => total = total.saturating_add(size),
                None => missing = true,
            }
        }
        (total, missing)
    }

    fn check_updates_now(&mut self) {
        if self.update_checking {
            return;
        }
        self.update_checking = true;
        self.update_status = Some("Checking for updates...".to_owned());
        let _ = self.cmd_tx.send(WorkerCommand::CheckUpdate);
    }

    fn save_settings(&self) {
        if fs::create_dir_all(&self.paths.config_dir).is_err() {
            return;
        }
        if let Ok(text) = serde_json::to_string_pretty(&self.settings) {
            let _ = fs::write(self.paths.config_dir.join("settings.json"), text);
        }
    }

    fn next_op(&mut self) -> u64 {
        let id = self.next_op_id;
        self.next_op_id = self.next_op_id.wrapping_add(1);
        id
    }

    fn transaction_busy(&self) -> bool {
        self.active_ops.values().any(|op| {
            matches!(
                op.kind,
                OpKind::Install | OpKind::Uninstall | OpKind::Update | OpKind::Preflight
            )
        })
    }

    fn maintenance_busy(&self) -> bool {
        self.transaction_busy()
            || self.active_ops.values().any(|op| {
                matches!(
                    op.kind,
                    OpKind::AddRemote
                        | OpKind::RemoveRemote
                        | OpKind::RepairRemote
                        | OpKind::UpdateAppstream
                )
            })
    }

    fn cancellable_active(&self) -> bool {
        self.active_ops.values().any(|op| {
            matches!(
                op.kind,
                OpKind::Install | OpKind::Uninstall | OpKind::Update
            )
        })
    }

    fn remove_op(&mut self, op_id: u64) -> Option<ActiveOp> {
        self.active_ops.remove(&op_id)
    }

    fn remove_kind(&mut self, kind: OpKind) -> Option<(u64, ActiveOp)> {
        let id = self
            .active_ops
            .iter()
            .find(|(_, op)| op.kind == kind)
            .map(|(id, _)| *id)?;
        self.active_ops.remove(&id).map(|op| (id, op))
    }

    fn append_log(&mut self, line: String) {
        while self.log.len() >= MAX_LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(line);
    }

    fn cancel_all(&mut self) {
        let ids: Vec<u64> = self
            .active_ops
            .iter()
            .filter(|(_, op)| {
                matches!(
                    op.kind,
                    OpKind::Install | OpKind::Uninstall | OpKind::Update
                )
            })
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            let _ = self.cmd_tx.send(WorkerCommand::Cancel { op_id: id });
        }
        self.status_message = "Cancelling...".to_owned();
    }

    fn refresh_catalog(&mut self) {
        if self
            .active_ops
            .values()
            .any(|op| op.kind == OpKind::Refresh)
        {
            return;
        }
        let op_id = self.next_op();
        let installation = self.installation();
        let remote = self.settings.remote.clone();
        self.active_ops.insert(
            op_id,
            ActiveOp {
                kind: OpKind::Refresh,
                installation: Some(installation.clone()),
            },
        );
        let _ = self.cmd_tx.send(WorkerCommand::RefreshCatalog {
            installation,
            remote,
        });
        self.status_message = "Refreshing catalog...".to_owned();
    }

    fn refresh_installed(&mut self) {
        if self.loading_installed {
            return;
        }
        self.loading_installed = true;
        let _ = self.cmd_tx.send(WorkerCommand::LoadAllInstalled {
            remote: self.settings.remote.clone(),
        });
    }

    fn request_preflight(&mut self) {
        if self.selection.is_empty() || self.transaction_busy() || self.preflight_running {
            return;
        }
        let ids: Vec<AppId> = self.selection.iter().cloned().collect();
        if ids.len() > fbi_flatpak::MAX_BATCH {
            self.error = Some(format!(
                "Too many apps selected ({}). The limit is {} per batch.",
                ids.len(),
                fbi_flatpak::MAX_BATCH
            ));
            return;
        }
        let op_id = self.next_op();
        let installation = self.installation();
        self.preflight_running = true;
        self.active_ops.insert(
            op_id,
            ActiveOp {
                kind: OpKind::Preflight,
                installation: Some(installation.clone()),
            },
        );
        let _ = self.cmd_tx.send(WorkerCommand::RunPreflight {
            op_id,
            installation,
            remote: self.settings.remote.clone(),
            ids,
        });
        self.status_message = "Running preflight checks...".to_owned();
    }

    fn start_install(&mut self, ids: Vec<AppId>) {
        if ids.is_empty() || self.transaction_busy() {
            return;
        }
        let op_id = self.next_op();
        let installation = self.installation();
        self.append_log(format!(
            "── Install {} app(s) into {} ──",
            ids.len(),
            installation
        ));
        self.show_log = true;
        self.error = None;
        self.status_message = "Installing...".to_owned();
        self.active_ops.insert(
            op_id,
            ActiveOp {
                kind: OpKind::Install,
                installation: Some(installation.clone()),
            },
        );
        let _ = self.cmd_tx.send(WorkerCommand::Install {
            op_id,
            installation,
            remote: self.settings.remote.clone(),
            ids,
        });
    }

    fn start_uninstall_group(&mut self, installation: Installation, ids: Vec<AppId>) {
        if ids.is_empty() || self.transaction_busy() {
            return;
        }
        let op_id = self.next_op();
        self.append_log(format!(
            "── Uninstall {} app(s) from {} (app data is kept) ──",
            ids.len(),
            installation
        ));
        self.show_log = true;
        self.error = None;
        self.status_message = "Uninstalling...".to_owned();
        self.active_ops.insert(
            op_id,
            ActiveOp {
                kind: OpKind::Uninstall,
                installation: Some(installation.clone()),
            },
        );
        let _ = self.cmd_tx.send(WorkerCommand::Uninstall {
            op_id,
            installation,
            ids,
        });
    }

    fn start_update_all(&mut self, installation: Installation) {
        if self.transaction_busy() {
            return;
        }
        let op_id = self.next_op();
        self.append_log(format!("── Update All for {} ──", installation));
        self.show_log = true;
        self.error = None;
        self.status_message = "Updating installed apps...".to_owned();
        self.active_ops.insert(
            op_id,
            ActiveOp {
                kind: OpKind::Update,
                installation: Some(installation.clone()),
            },
        );
        let _ = self.cmd_tx.send(WorkerCommand::UpdateAll {
            op_id,
            installation,
        });
    }

    fn start_update_selected(&mut self, groups: Vec<(Installation, Vec<AppId>)>) {
        if groups.is_empty() || self.transaction_busy() {
            return;
        }
        let mut first = true;
        for (installation, ids) in groups {
            if ids.is_empty() {
                continue;
            }
            let op_id = self.next_op();
            if first {
                first = false;
                self.append_log(format!("── Update selected apps in {} ──", installation));
                self.show_log = true;
                self.error = None;
                self.status_message = "Updating selected apps...".to_owned();
            }
            self.active_ops.insert(
                op_id,
                ActiveOp {
                    kind: OpKind::Update,
                    installation: Some(installation.clone()),
                },
            );
            let _ = self.cmd_tx.send(WorkerCommand::UpdateSelected {
                op_id,
                installation,
                ids,
            });
        }
    }

    fn start_add_remote(&mut self) {
        let installation = self.installation();
        let remote = RemoteName::flathub();
        self.start_add_remote_custom(
            installation,
            remote,
            "https://dl.flathub.org/repo/flathub.flatpakrepo".to_owned(),
        );
    }

    fn start_add_remote_custom(
        &mut self,
        installation: Installation,
        remote: RemoteName,
        url: String,
    ) {
        if self.maintenance_busy() {
            return;
        }
        self.error = None;
        let op_id = self.next_op();
        self.active_ops.insert(
            op_id,
            ActiveOp {
                kind: OpKind::AddRemote,
                installation: Some(installation.clone()),
            },
        );
        let _ = self.cmd_tx.send(WorkerCommand::AddRemote {
            op_id,
            installation,
            remote,
            url,
        });
        self.status_message = "Adding remote...".to_owned();
    }

    fn start_remove_remote(&mut self, installation: Installation, remote: RemoteName) {
        if self.maintenance_busy() {
            return;
        }
        self.error = None;
        let op_id = self.next_op();
        self.active_ops.insert(
            op_id,
            ActiveOp {
                kind: OpKind::RemoveRemote,
                installation: Some(installation.clone()),
            },
        );
        let _ = self.cmd_tx.send(WorkerCommand::RemoveRemote {
            op_id,
            installation,
            remote,
        });
        self.status_message = "Removing remote...".to_owned();
    }

    fn start_repair_remote(&mut self, installation: Installation, remote: RemoteName) {
        if self.maintenance_busy() {
            return;
        }
        self.error = None;
        let op_id = self.next_op();
        self.active_ops.insert(
            op_id,
            ActiveOp {
                kind: OpKind::RepairRemote,
                installation: Some(installation.clone()),
            },
        );
        let _ = self.cmd_tx.send(WorkerCommand::RepairRemote {
            op_id,
            installation,
            remote,
        });
        self.status_message = "Repairing remote...".to_owned();
    }

    fn start_update_appstream(&mut self) {
        if self.maintenance_busy() {
            return;
        }
        self.error = None;
        let op_id = self.next_op();
        let installation = self.installation();
        self.active_ops.insert(
            op_id,
            ActiveOp {
                kind: OpKind::UpdateAppstream,
                installation: Some(installation.clone()),
            },
        );
        let _ = self.cmd_tx.send(WorkerCommand::UpdateAppstream {
            op_id,
            installation,
            remote: self.settings.remote.clone(),
        });
        self.status_message = "Updating AppStream metadata...".to_owned();
    }

    fn save_selection_dialog(&mut self) {
        if self.selection.is_empty() {
            self.error = Some("No apps selected to save.".to_owned());
            return;
        }
        let Some(path) = rfd::FileDialog::new()
            .set_title("Save selection")
            .add_filter("Selection files", &["txt", "json"])
            .set_file_name("selection.json")
            .save_file()
        else {
            return;
        };
        let ids: Vec<AppId> = self.selection.iter().cloned().collect();
        match save_selection(&path, &ids) {
            Ok(()) => {
                self.status_message = format!("Saved {} app(s) to {}.", ids.len(), path.display());
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn load_selection_dialog(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Load selection")
            .add_filter("Selection files", &["txt", "json"])
            .pick_file()
        else {
            return;
        };
        match load_selection(&path) {
            Ok(loaded) => {
                let count = loaded.ids.len();
                for id in loaded.ids {
                    self.selection.insert(id);
                }
                self.status_message = format!("Loaded {count} app(s) from {}.", path.display());
                if loaded.skipped > 0 {
                    self.error = Some(format!(
                        "Loaded {count} app(s); skipped {} invalid or duplicate entr{}.",
                        loaded.skipped,
                        if loaded.skipped == 1 { "y" } else { "ies" }
                    ));
                }
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn handle_event(&mut self, event: WorkerEvent) {
        match event {
            WorkerEvent::Catalog { apps } => {
                self.remove_kind(OpKind::Refresh);
                self.remote_repair_needed = false;
                self.catalog = apps;
                self.catalog_from_cache = false;
                self.catalog_stale = false;
                self.refresh_appstream_dir();
                self.status_message = format!("Catalog loaded: {} apps.", self.catalog.len());
            }
            WorkerEvent::CatalogFailed {
                message,
                hint,
                repairable,
            } => {
                self.remove_kind(OpKind::Refresh);
                self.remote_repair_needed = repairable;
                let full = match hint {
                    Some(hint) => format!("{message}\n{hint}"),
                    None => message,
                };
                if self.catalog.is_empty() {
                    self.error = Some(full);
                } else {
                    self.error = Some(format!(
                        "Catalog refresh failed; showing cached catalog.\n{full}"
                    ));
                }
            }
            WorkerEvent::Installed { rows } => {
                self.installed = rows;
                self.loading_installed = false;
                self.installed_loading = false;
                let installed = &self.installed;
                self.selected_installed.retain(|(installation, id)| {
                    installed
                        .iter()
                        .any(|row| &row.installation == installation && &row.app_id == id)
                });
            }
            WorkerEvent::InstalledFailed { message } => {
                self.loading_installed = false;
                self.installed_loading = false;
                self.error = Some(format!("Could not load installed apps: {message}"));
            }
            WorkerEvent::Updates { rows } => {
                self.updates = rows
                    .into_iter()
                    .map(|row| ((row.installation, row.app_id), row.version))
                    .collect();
            }
            WorkerEvent::Remotes { installation, rows } => {
                self.remotes_loading = false;
                if installation == self.installation() {
                    self.remotes = rows;
                }
            }
            WorkerEvent::RemotesFailed {
                installation,
                message,
            } => {
                self.remotes_loading = false;
                if installation == self.installation() {
                    self.error = Some(format!("Could not list remotes: {message}"));
                }
            }
            WorkerEvent::Preflight { op_id, result } => {
                self.remove_op(op_id);
                self.preflight_running = false;
                match result {
                    Ok(report) => {
                        self.status_message = "Preflight complete. Review the report.".to_owned();
                        self.preflight_modal = Some(PreflightModal { report });
                    }
                    Err(message) => {
                        self.error = Some(format!("Preflight failed: {message}"));
                    }
                }
            }
            WorkerEvent::OpLine { stream, text } => {
                let line = match stream {
                    OutputStream::Stderr => format!("! {text}"),
                    OutputStream::Stdout => text,
                };
                self.append_log(line);
            }
            WorkerEvent::OpFinished {
                op_id,
                kind,
                exit_code,
                cancelled,
                timed_out,
            } => {
                let finished_op = self.remove_op(op_id);
                let scope_suffix = finished_op
                    .and_then(|op| op.installation)
                    .map(|installation| format!(" ({installation})"))
                    .unwrap_or_default();
                if matches!(kind, OpKind::Install | OpKind::Uninstall | OpKind::Update) {
                    self.refresh_installed();
                }
                if kind == OpKind::RepairRemote && exit_code == 0 {
                    self.remote_repair_needed = false;
                }
                if cancelled {
                    self.append_log("── Operation cancelled ──".to_owned());
                    self.status_message = "Operation cancelled.".to_owned();
                } else if timed_out {
                    self.append_log("── Operation timed out ──".to_owned());
                    self.error = Some(format!("{} timed out.", kind.label()));
                } else if exit_code == 0 {
                    self.append_log(format!("── {} finished ──", kind.label()));
                    self.error = None;
                    if kind == OpKind::UpdateAppstream {
                        self.refresh_appstream_dir();
                        self.refresh_installed();
                        self.refresh_catalog();
                    }
                    self.status_message =
                        format!("{} finished successfully{}.", kind.label(), scope_suffix);
                } else {
                    self.append_log(format!(
                        "── {} failed with exit code {exit_code} ──",
                        kind.label()
                    ));
                    self.error = Some(format!(
                        "{} failed (flatpak exit code {exit_code}). See the output log for details.",
                        kind.label()
                    ));
                }
            }
            WorkerEvent::OpError {
                op_id,
                kind,
                message,
                hint,
            } => {
                self.remove_op(op_id);
                if kind == OpKind::Preflight {
                    self.preflight_running = false;
                }
                let full = match hint {
                    Some(hint) => format!("{message}\n{hint}"),
                    None => message,
                };
                self.error = Some(format!("{}: {full}", kind.label()));
            }
            WorkerEvent::RemotesChanged => {
                self.error = None;
                self.remote_repair_needed = false;
                self.refresh_appstream_dir();
                self.refresh_remotes();
                self.refresh_installed();
                self.refresh_catalog();
            }
            WorkerEvent::Status { message } => {
                self.status_message = message;
            }
            WorkerEvent::UpdateChecked { result } => {
                self.update_checking = false;
                match result {
                    Ok(Some(info)) => {
                        if info.newer {
                            self.status_message = format!(
                                "Update available: v{} (this is v{}).",
                                info.latest, info.current
                            );
                            self.update_status = Some(format!(
                                "Update available: v{} (this is v{}).",
                                info.latest, info.current
                            ));
                            self.update_available = Some(info);
                        } else {
                            let message = format!("You are up to date (v{}).", info.current);
                            self.status_message = message.clone();
                            self.update_status = Some(message);
                            self.update_available = None;
                        }
                    }
                    Ok(None) => {
                        self.update_status = Some("No published releases found yet.".to_owned());
                    }
                    Err(message) => {
                        self.update_status = Some(format!("Update check failed: {message}"));
                    }
                }
            }
        }
    }

    fn visible_indices(&self, installed_ids: &HashSet<AppId>) -> Vec<usize> {
        let mut indices: Vec<usize> = self
            .catalog
            .iter()
            .enumerate()
            .filter(|(_, app)| match self.status_filter {
                StatusFilter::All => true,
                StatusFilter::Installed => installed_ids.contains(&app.app_id),
                StatusFilter::NotInstalled => !installed_ids.contains(&app.app_id),
                StatusFilter::Selected => self.selection.contains(&app.app_id),
            })
            .filter(|(_, app)| match self.category_filter.as_deref() {
                Some("Other") => app.category.is_none(),
                Some(cat) => app.category.as_deref() == Some(cat),
                None => true,
            })
            .filter(|(_, app)| app.matches(&self.query))
            .map(|(index, _)| index)
            .collect();
        let (column, asc) = self.catalog_sort;
        let installation = self.installation();
        indices.sort_by(|&a, &b| {
            let (Some(app_a), Some(app_b)) = (self.catalog.get(a), self.catalog.get(b)) else {
                return a.cmp(&b);
            };
            let key = |app: &AppEntry| -> String {
                match column {
                    CatalogSort::Name => app.name.to_lowercase(),
                    CatalogSort::Category => {
                        category_display_name(app.category.as_deref().unwrap_or("Other"))
                            .to_lowercase()
                    }
                    CatalogSort::AppId => app.app_id.as_str().to_lowercase(),
                    CatalogSort::Summary => app.summary.to_lowercase(),
                    CatalogSort::Size => match app.download_size {
                        Some(bytes) => format!("{bytes:020}"),
                        None => "99999999999999999999".to_owned(),
                    },
                    CatalogSort::Status => {
                        let installed = installed_ids.contains(&app.app_id);
                        let has_update = self
                            .updates
                            .contains_key(&(installation.clone(), app.app_id.clone()));
                        match (installed, has_update) {
                            (true, true) => "2".to_owned(),
                            (true, false) => "1".to_owned(),
                            _ => "0".to_owned(),
                        }
                    }
                }
            };
            let order = key(app_a).cmp(&key(app_b));
            let order = if asc { order } else { order.reverse() };
            order.then_with(|| app_a.app_id.as_str().cmp(app_b.app_id.as_str()))
        });
        indices
    }

    fn apply_theme(&mut self, ctx: &egui::Context) {
        let dark = match self.settings.theme {
            ThemePref::System => self.system_dark,
            ThemePref::Light => false,
            ThemePref::Dark => true,
        };
        if self.applied_dark != Some(dark) {
            ctx.set_theme(if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            self.applied_dark = Some(dark);
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let (f5, ctrl_f, ctrl_d, ctrl_enter, ctrl_k, f1, esc, space) = ctx.input(|i| {
            let ctrl = i.modifiers.command || i.modifiers.ctrl;
            (
                i.key_pressed(egui::Key::F5),
                ctrl && i.key_pressed(egui::Key::F),
                ctrl && i.key_pressed(egui::Key::D),
                ctrl && i.key_pressed(egui::Key::Enter),
                ctrl && i.key_pressed(egui::Key::K),
                i.key_pressed(egui::Key::F1),
                i.key_pressed(egui::Key::Escape),
                i.key_pressed(egui::Key::Space),
            )
        });
        if f5 {
            self.refresh_catalog();
            self.refresh_installed();
        }
        if ctrl_f {
            self.tab = Tab::Catalog;
            ctx.memory_mut(|memory| memory.request_focus(egui::Id::unique("search")));
        }
        if ctrl_d {
            if self.tab == Tab::Catalog {
                self.selection.clear();
            } else {
                self.selected_installed.clear();
            }
        }
        if ctrl_enter {
            self.request_preflight();
        }
        if ctrl_k {
            self.show_shortcuts = true;
        }
        if f1 {
            self.show_help = true;
        }
        if esc {
            if self.preflight_modal.is_some() {
                self.preflight_modal = None;
            } else if self.confirm_modal.is_some() {
                self.confirm_modal = None;
            } else if self.screenshot_viewer.is_some() {
                self.screenshot_viewer = None;
            } else if self.show_help || self.show_shortcuts || self.show_options || self.show_about
            {
                self.show_help = false;
                self.show_shortcuts = false;
                self.show_options = false;
                self.show_about = false;
                if self.screenshot_viewer.is_some() {
                    self.screenshot_viewer = None;
                }
            } else if !self.query.is_empty() || self.category_filter.is_some() {
                self.query.clear();
                self.category_filter = None;
            }
        }
        if space
            && ctx.memory(|m| m.focused().is_none())
            && self.tab == Tab::Catalog
            && let Some(app_id) = self.detail_app.clone()
            && !self.selection.remove(&app_id)
        {
            self.selection.insert(app_id);
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("top_bar").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.heading("Flatpak Batch Installer");
                ui.separator();
                if ui
                    .selectable_label(self.tab == Tab::Catalog, "Catalog")
                    .clicked()
                {
                    self.tab = Tab::Catalog;
                }
                let installed_app_count = self
                    .installed
                    .iter()
                    .filter(|row| row.kind == RefKind::App)
                    .count();
                if ui
                    .selectable_label(
                        self.tab == Tab::Installed,
                        format!("Installed Apps ({installed_app_count})"),
                    )
                    .clicked()
                {
                    self.tab = Tab::Installed;
                    self.refresh_installed();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button(format!("Theme: {}", self.settings.theme.label()))
                        .on_hover_text("Toggle System, Light and Dark theme")
                        .clicked()
                    {
                        self.settings.theme = self.settings.theme.next();
                        self.save_settings();
                    }
                    if ui.button("Options").clicked() {
                        self.show_options = true;
                        self.refresh_remotes();
                    }
                    if ui.button("About").clicked() {
                        self.show_about = true;
                    }
                    if ui.button("Help").on_hover_text("F1").clicked() {
                        self.show_help = true;
                    }
                    if ui
                        .add_enabled(!self.transaction_busy(), egui::Button::new("Update All"))
                        .on_hover_text("Update every installed app in the selected scope")
                        .clicked()
                    {
                        self.confirm_modal = Some(ConfirmState {
                            kind: ConfirmKind::UpdateAll {
                                installation: self.installation(),
                            },
                            lines: vec![format!(
                                "Update all installed apps in the {} installation?",
                                self.installation()
                            )],
                        });
                    }
                    if ui
                        .button("Refresh")
                        .on_hover_text("Reload catalog and installed apps (F5)")
                        .clicked()
                    {
                        self.refresh_catalog();
                        self.refresh_installed();
                    }
                    if self.cancellable_active()
                        && ui
                            .button("Cancel")
                            .on_hover_text("Stop the running Flatpak operation")
                            .clicked()
                    {
                        self.cancel_all();
                    }
                    if !self.active_ops.is_empty() {
                        ui.spinner();
                        if let Some((_, op)) = self.active_ops.iter().next() {
                            ui.label(op.kind.label());
                        }
                    }
                });
            });
            ui.add_space(4.0);
        });
    }

    fn sidebar(&mut self, ui: &mut egui::Ui, visible: &[usize]) {
        egui::Panel::left("sidebar")
            .resizable(false)
            .exact_size(232.0)
            .show(ui, |ui| {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("Scope");
                    let previous_scope = self.settings.scope;
                    egui::ComboBox::from_id_salt("scope_select")
                        .selected_text(match self.settings.scope {
                            Scope::User => "User (no password)",
                            Scope::System => "System (admin login)",
                        })
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.settings.scope,
                                Scope::User,
                                "User (no password)",
                            );
                            ui.selectable_value(
                                &mut self.settings.scope,
                                Scope::System,
                                "System (admin login)",
                            );
                        })
                        .response
                        .on_hover_text(
                            "User scope installs for your account and needs no password. \
                             System scope installs for all users and may open an admin login dialog.",
                        );
                    if self.settings.scope != previous_scope {
                        self.save_settings();
                        self.refresh_appstream_dir();
                        self.refresh_catalog();
                        self.refresh_installed();
                        self.refresh_remotes();
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Remote");
                    let previous_remote = self.settings.remote.clone();
                    let mut remote_choices: Vec<RemoteName> =
                        self.remotes.iter().map(|remote| remote.name.clone()).collect();
                    if !remote_choices.contains(&previous_remote) {
                        remote_choices.insert(0, previous_remote.clone());
                    }
                    egui::ComboBox::from_id_salt("remote_select")
                        .selected_text(previous_remote.as_str())
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            for name in &remote_choices {
                                ui.selectable_value(
                                    &mut self.settings.remote,
                                    name.clone(),
                                    name.as_str(),
                                );
                            }
                        });
                    if self.remotes_loading {
                        ui.spinner();
                    }
                    if self.settings.remote != previous_remote {
                        self.save_settings();
                        self.refresh_appstream_dir();
                        self.refresh_catalog();
                        self.refresh_installed();
                    }
                });
                ui.separator();

                ui.add(
                    egui::TextEdit::singleline(&mut self.query)
                        .id(egui::Id::unique("search"))
                        .hint_text("Search apps (Ctrl+F)")
                        .desired_width(f32::INFINITY),
                );
                ui.horizontal(|ui| {
                    ui.label("Status");
                    egui::ComboBox::from_id_salt("status_select")
                        .selected_text(match self.status_filter {
                            StatusFilter::All => "All",
                            StatusFilter::Installed => "Installed",
                            StatusFilter::NotInstalled => "Not installed",
                            StatusFilter::Selected => "Selected",
                        })
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.status_filter, StatusFilter::All, "All");
                            ui.selectable_value(
                                &mut self.status_filter,
                                StatusFilter::Installed,
                                "Installed",
                            );
                            ui.selectable_value(
                                &mut self.status_filter,
                                StatusFilter::NotInstalled,
                                "Not installed",
                            );
                            ui.selectable_value(
                                &mut self.status_filter,
                                StatusFilter::Selected,
                                "Selected",
                            );
                        });
                });
                ui.horizontal(|ui| {
                    ui.label("Category");
                    let cats = categories(&self.catalog);
                    egui::ComboBox::from_id_salt("category_select")
                        .selected_text(
                            self.category_filter
                                .as_deref()
                                .map(category_display_name)
                                .unwrap_or("All categories"),
                        )
                        .width(138.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.category_filter, None, "All categories");
                            for cat in cats {
                                let label = category_display_name(&cat);
                                ui.selectable_value(
                                    &mut self.category_filter,
                                    Some(cat.clone()),
                                    label,
                                );
                            }
                        });
                });
                ui.separator();

                ui.label(
                    egui::RichText::new(format!(
                        "{} selected · {} shown · {} total",
                        self.selection.len(),
                        visible.len(),
                        self.catalog.len()
                    ))
                    .small(),
                );
                let (selected_bytes, missing_sizes) = self.selected_download();
                ui.label(
                    egui::RichText::new(if missing_sizes {
                        format!(
                            "Download: {} (some sizes unknown)",
                            format_bytes(selected_bytes)
                        )
                    } else {
                        format!("Download: {}", format_bytes(selected_bytes))
                    })
                    .weak()
                    .small(),
                );
                ui.horizontal(|ui| {
                    if ui.button("Select visible").clicked() {
                        for index in visible {
                            if let Some(app) = self.catalog.get(*index) {
                                self.selection.insert(app.app_id.clone());
                            }
                        }
                    }
                    if ui.button("Clear").on_hover_text("Ctrl+D").clicked() {
                        self.selection.clear();
                    }
                });
                ui.add_space(4.0);
                let install_label = format!("Install ({})", self.selection.len());
                if ui
                    .add_enabled(
                        !self.selection.is_empty()
                            && !self.transaction_busy()
                            && !self.preflight_running,
                        egui::Button::new(install_label).min_size(egui::vec2(200.0, 32.0)),
                    )
                    .on_hover_text("Review preflight checks, then install (Ctrl+Enter)")
                    .clicked()
                {
                    self.request_preflight();
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui
                        .button("Save...")
                        .on_hover_text("Save the selected apps to a file")
                        .clicked()
                    {
                        self.save_selection_dialog();
                    }
                    if ui
                        .button("Load...")
                        .on_hover_text("Load selected apps from a file")
                        .clicked()
                    {
                        self.load_selection_dialog();
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new("Remotes and metadata: see Options")
                        .weak()
                        .small(),
                );
            });
    }

    fn central(&mut self, ui: &mut egui::Ui, visible: &[usize], installed_ids: &HashSet<AppId>) {
        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(info) = self.update_available.clone() {
                let mut open_url = false;
                let mut copy_url = false;
                let mut dismiss = false;
                egui::Frame::new()
                    .fill(egui::Color32::from_rgb(24, 68, 120))
                    .inner_margin(8.0)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Update available: v{} (you have v{}).",
                                    info.latest, info.current
                                ))
                                .color(egui::Color32::WHITE)
                                .strong(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.button("Dismiss").clicked() {
                                        dismiss = true;
                                    }
                                    if ui.button("Copy link").clicked() {
                                        copy_url = true;
                                    }
                                    if ui.button("Open release page").clicked() {
                                        open_url = true;
                                    }
                                },
                            );
                        });
                    });
                if open_url && open::that(&info.url).is_err() {
                    copy_url = true;
                    self.status_message =
                        "Could not open a browser. The release link was copied.".to_owned();
                }
                if copy_url {
                    ui.ctx().copy_text(info.url.clone());
                }
                if dismiss {
                    self.update_available = None;
                }
                ui.add_space(6.0);
            }
            let mut repair_requested = false;
            if let Some(error) = self.error.clone() {
                egui::Frame::new()
                    .fill(egui::Color32::from_rgb(90, 30, 30))
                    .inner_margin(8.0)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(error).color(egui::Color32::WHITE));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.button("Dismiss").clicked() {
                                        self.error = None;
                                    }
                                    if self.remote_repair_needed
                                        && ui.button("Repair remote...").clicked()
                                    {
                                        repair_requested = true;
                                    }
                                },
                            );
                        });
                    });
                ui.add_space(6.0);
            }
            if repair_requested {
                self.confirm_modal = Some(ConfirmState {
                    kind: ConfirmKind::RepairRemote {
                        installation: self.installation(),
                        remote: self.settings.remote.clone(),
                    },
                    lines: vec![
                        format!(
                            "Remove and re-add the '{}' remote in the {} installation?",
                            self.settings.remote,
                            self.installation()
                        ),
                        "Installed apps stay. AppStream metadata will be downloaded again. \
                         System scope may open an admin login dialog."
                            .to_owned(),
                    ],
                });
            }
            match self.tab {
                Tab::Catalog => self.catalog_view(ui, visible, installed_ids),
                Tab::Installed => self.installed_view(ui),
            }
        });
    }

    fn catalog_view(
        &mut self,
        ui: &mut egui::Ui,
        visible: &[usize],
        installed_ids: &HashSet<AppId>,
    ) {
        let catalog_loading = self
            .active_ops
            .values()
            .any(|op| op.kind == OpKind::Refresh);
        if self.catalog.is_empty() {
            if catalog_loading {
                ui.vertical_centered(|ui| {
                    ui.add_space(80.0);
                    ui.spinner();
                    ui.label("Loading catalog...");
                });
            } else {
                ui.vertical_centered(|ui| {
                    ui.add_space(60.0);
                    ui.label("No catalog data yet.");
                    ui.label("Check that Flatpak and the Flathub remote are configured.");
                    ui.add_space(8.0);
                    if ui
                        .add_enabled(
                            !self.maintenance_busy(),
                            egui::Button::new("Add Flathub remote"),
                        )
                        .on_hover_text(
                            "Add Flathub for the selected scope. User scope needs no password. \
                             System scope opens an admin login dialog.",
                        )
                        .clicked()
                    {
                        self.start_add_remote();
                    }
                    if ui.button("Try again").clicked() {
                        self.refresh_catalog();
                    }
                });
            }
            return;
        }
        ui.horizontal(|ui| {
            ui.label(format!("{} app(s) shown", visible.len()));
            if self.catalog_from_cache {
                ui.label(if self.catalog_stale {
                    "(cached catalog, out of date)"
                } else {
                    "(cached catalog)"
                });
            }
            if catalog_loading {
                ui.spinner();
            }
        });
        ui.separator();
        if visible.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label("No apps match the current filters.");
                if ui.button("Clear filters").clicked() {
                    self.query.clear();
                    self.category_filter = None;
                    self.status_filter = StatusFilter::All;
                }
            });
            return;
        }

        let mut selection = std::mem::take(&mut self.selection);
        let mut detail = self.detail_app.take();
        let mut sort = self.catalog_sort;
        let icon_dir = self.appstream_dir.clone();
        let catalog = &self.catalog;
        let updates = &self.updates;
        let installation = self.installation();
        TableBuilder::new(ui)
            .striped(true)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::exact(30.0))
            .column(Column::initial(195.0).at_least(120.0).clip(true))
            .column(Column::initial(110.0).at_least(80.0).clip(true))
            .column(Column::initial(185.0).at_least(120.0).clip(true))
            .column(Column::remainder().at_least(120.0).clip(true))
            .column(Column::exact(86.0))
            .column(Column::exact(120.0))
            .header(22.0, |mut header| {
                header.col(|ui| {
                    ui.label("");
                });
                header.col(|ui| {
                    if let Some(next) = sort_button(ui, "Name", sort, CatalogSort::Name) {
                        sort = next;
                    }
                });
                header.col(|ui| {
                    if let Some(next) = sort_button(ui, "Category", sort, CatalogSort::Category) {
                        sort = next;
                    }
                });
                header.col(|ui| {
                    if let Some(next) = sort_button(ui, "App ID", sort, CatalogSort::AppId) {
                        sort = next;
                    }
                });
                header.col(|ui| {
                    if let Some(next) = sort_button(ui, "Summary", sort, CatalogSort::Summary) {
                        sort = next;
                    }
                });
                header.col(|ui| {
                    if let Some(next) = sort_button(ui, "Size", sort, CatalogSort::Size) {
                        sort = next;
                    }
                });
                header.col(|ui| {
                    if let Some(next) = sort_button(ui, "Status", sort, CatalogSort::Status) {
                        sort = next;
                    }
                });
            })
            .body(|body| {
                body.rows(22.0, visible.len(), |mut row| {
                    let Some(&index) = visible.get(row.index()) else {
                        return;
                    };
                    let Some(app) = catalog.get(index) else {
                        return;
                    };
                    row.col(|ui| {
                        let mut checked = selection.contains(&app.app_id);
                        if ui.checkbox(&mut checked, "").changed() {
                            if checked {
                                selection.insert(app.app_id.clone());
                            } else {
                                selection.remove(&app.app_id);
                            }
                        }
                    });
                    row.col(|ui| {
                        ui.horizontal(|ui| {
                            let mut shown = false;
                            if let Some(icon_rel) = &app.icon
                                && let Some(dir) = &icon_dir
                            {
                                let path = dir.join(icon_rel);
                                if path.is_file() {
                                    let uri = format!("file://{}", path.display());
                                    ui.add(
                                        egui::Image::new(uri)
                                            .fit_to_exact_size(egui::vec2(18.0, 18.0)),
                                    );
                                    shown = true;
                                }
                            }
                            if !shown {
                                ui.add_space(18.0);
                            }
                            if ui
                                .selectable_label(detail.as_ref() == Some(&app.app_id), &app.name)
                                .clicked()
                            {
                                detail = Some(app.app_id.clone());
                            }
                        });
                    });
                    row.col(|ui| {
                        ui.label(category_display_name(
                            app.category.as_deref().unwrap_or("Other"),
                        ));
                    });
                    row.col(|ui| {
                        ui.monospace(app.app_id.as_str());
                    });
                    row.col(|ui| {
                        ui.label(truncate(&app.summary, 160));
                    });
                    row.col(|ui| {
                        ui.label(
                            app.download_size
                                .map(format_bytes)
                                .unwrap_or_else(|| "-".to_owned()),
                        );
                    });
                    row.col(|ui| {
                        let label = if installed_ids.contains(&app.app_id) {
                            if updates.contains_key(&(installation.clone(), app.app_id.clone())) {
                                "Installed (update)"
                            } else {
                                "Installed"
                            }
                        } else {
                            "Available"
                        };
                        ui.label(label);
                    });
                });
            });
        self.selection = selection;
        self.detail_app = detail;
        self.catalog_sort = sort;
    }

    fn installed_view(&mut self, ui: &mut egui::Ui) {
        let app_count = self
            .installed
            .iter()
            .filter(|row| row.kind == RefKind::App)
            .count();
        let runtime_count = self.installed.len().saturating_sub(app_count);
        ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "{app_count} installed app(s), {runtime_count} runtime(s)"
            ));
            if ui.button("Refresh").clicked() {
                self.refresh_installed();
            }
            ui.add(
                egui::TextEdit::singleline(&mut self.installed_query)
                    .hint_text("Search installed apps")
                    .desired_width(190.0),
            );
            let previous_show = self.settings.show_runtimes;
            ui.checkbox(&mut self.settings.show_runtimes, "Show runtimes");
            if self.settings.show_runtimes != previous_show {
                self.save_settings();
            }
            let selected_updates: Vec<(Installation, AppId)> = self
                .selected_installed
                .iter()
                .filter(|key| self.updates.contains_key(*key))
                .cloned()
                .collect();
            let update_label = format!("Update Selected ({})", selected_updates.len());
            if ui
                .add_enabled(
                    !selected_updates.is_empty() && !self.transaction_busy(),
                    egui::Button::new(update_label),
                )
                .on_hover_text("Update only the selected apps that have an update")
                .clicked()
            {
                let mut groups: BTreeMap<Installation, Vec<AppId>> = BTreeMap::new();
                let mut lines = Vec::new();
                for (installation, app_id) in &selected_updates {
                    groups
                        .entry(installation.clone())
                        .or_default()
                        .push(app_id.clone());
                    let version = self
                        .updates
                        .get(&(installation.clone(), app_id.clone()))
                        .and_then(|value| value.clone());
                    lines.push(match version {
                        Some(version) => format!("{app_id} ({installation}) -> v{version}"),
                        None => format!("{app_id} ({installation}) -> update available"),
                    });
                }
                self.confirm_modal = Some(ConfirmState {
                    kind: ConfirmKind::UpdateSelected {
                        groups: groups.into_iter().collect(),
                    },
                    lines,
                });
            }
            let uninstall_label = format!("Uninstall Selected ({})", self.selected_installed.len());
            if ui
                .add_enabled(
                    !self.selected_installed.is_empty() && !self.transaction_busy(),
                    egui::Button::new(uninstall_label),
                )
                .clicked()
            {
                let mut groups: BTreeMap<Installation, Vec<AppId>> = BTreeMap::new();
                let mut lines = Vec::new();
                for (installation, app_id) in &self.selected_installed {
                    groups
                        .entry(installation.clone())
                        .or_default()
                        .push(app_id.clone());
                    lines.push(format!("{app_id}  ({installation})"));
                }
                lines.push(
                    "App data is kept. Uninstall removes only the selected app refs.".to_owned(),
                );
                self.confirm_modal = Some(ConfirmState {
                    kind: ConfirmKind::Uninstall {
                        groups: groups.into_iter().collect(),
                    },
                    lines,
                });
            }
            if self.loading_installed || self.installed_loading {
                ui.spinner();
            }
        });
        ui.separator();
        if self.installed.is_empty() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                if self.loading_installed || self.installed_loading {
                    ui.label("Loading installed apps...");
                } else {
                    ui.label("No installed apps found.");
                }
            });
            return;
        }
        let query = self.installed_query.trim().to_lowercase();
        let show_runtimes = self.settings.show_runtimes;
        let updates = &self.updates;
        let mut rows: Vec<InstalledRef> = self
            .installed
            .iter()
            .filter(|row| show_runtimes || row.kind == RefKind::App)
            .filter(|row| {
                if query.is_empty() {
                    return true;
                }
                let haystack = format!(
                    "{} {} {} {} {} {} {}",
                    row.app_id,
                    row.name,
                    row.version,
                    row.installation,
                    row.arch,
                    row.branch,
                    row.origin.as_deref().unwrap_or("")
                )
                .to_lowercase();
                haystack.contains(&query)
            })
            .cloned()
            .collect();
        let (installed_column, installed_asc) = self.installed_sort;
        rows.sort_by(|a, b| {
            let key = |row: &InstalledRef| -> String {
                match installed_column {
                    InstalledSort::Name => row.name.to_lowercase(),
                    InstalledSort::AppId => row.app_id.as_str().to_lowercase(),
                    InstalledSort::Version => row.version.to_lowercase(),
                    InstalledSort::Update => {
                        if row.kind == RefKind::App {
                            match updates.get(&(row.installation.clone(), row.app_id.clone())) {
                                Some(Some(version)) => format!("0{version}"),
                                Some(None) => "1".to_owned(),
                                None => "2".to_owned(),
                            }
                        } else {
                            "2".to_owned()
                        }
                    }
                    InstalledSort::Kind => row.kind.label().to_lowercase(),
                    InstalledSort::Installation => row.installation.label().to_lowercase(),
                    InstalledSort::Arch => row.arch.to_lowercase(),
                    InstalledSort::Branch => row.branch.to_lowercase(),
                    InstalledSort::Origin => row.origin.clone().unwrap_or_default().to_lowercase(),
                }
            };
            let order = key(a).cmp(&key(b));
            let order = if installed_asc {
                order
            } else {
                order.reverse()
            };
            order.then_with(|| a.app_id.as_str().cmp(b.app_id.as_str()))
        });
        if rows.is_empty() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                ui.label("No installed apps match the current filters.");
                if ui.button("Clear filters").clicked() {
                    self.installed_query.clear();
                    self.settings.show_runtimes = false;
                    self.save_settings();
                }
            });
            return;
        }
        let icon_dir = self.appstream_dir.clone();
        let catalog = &self.catalog;
        let mut selected = std::mem::take(&mut self.selected_installed);
        let mut sort = self.installed_sort;
        TableBuilder::new(ui)
            .striped(true)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::exact(30.0))
            .column(Column::initial(190.0).at_least(120.0).clip(true))
            .column(Column::initial(195.0).at_least(120.0).clip(true))
            .column(Column::initial(80.0).clip(true))
            .column(Column::initial(130.0).clip(true))
            .column(Column::initial(68.0).clip(true))
            .column(Column::initial(80.0).clip(true))
            .column(Column::initial(70.0).clip(true))
            .column(Column::initial(70.0).clip(true))
            .column(Column::remainder().clip(true))
            .header(22.0, |mut header| {
                let columns = [
                    (None, ""),
                    (Some(InstalledSort::Name), "Name"),
                    (Some(InstalledSort::AppId), "App ID"),
                    (Some(InstalledSort::Version), "Version"),
                    (Some(InstalledSort::Update), "Update"),
                    (Some(InstalledSort::Kind), "Kind"),
                    (Some(InstalledSort::Installation), "Installation"),
                    (Some(InstalledSort::Arch), "Arch"),
                    (Some(InstalledSort::Branch), "Branch"),
                    (Some(InstalledSort::Origin), "Origin"),
                ];
                for (column, title) in columns {
                    header.col(|ui| match column {
                        Some(column) => {
                            if let Some(next) = sort_button(ui, title, sort, column) {
                                sort = next;
                            }
                        }
                        None => {
                            ui.label(title);
                        }
                    });
                }
            })
            .body(|body| {
                body.rows(22.0, rows.len(), |mut row| {
                    let Some(entry) = rows.get(row.index()) else {
                        return;
                    };
                    let key = (entry.installation.clone(), entry.app_id.clone());
                    row.col(|ui| {
                        let mut checked = selected.contains(&key);
                        if ui.checkbox(&mut checked, "").changed() {
                            if checked {
                                selected.insert(key.clone());
                            } else {
                                selected.remove(&key);
                            }
                        }
                    });
                    row.col(|ui| {
                        ui.horizontal(|ui| {
                            let mut shown = false;
                            if let Some(icon_rel) = catalog
                                .iter()
                                .find(|app| app.app_id == entry.app_id)
                                .and_then(|app| app.icon.as_ref())
                                && let Some(dir) = &icon_dir
                            {
                                let path = dir.join(icon_rel);
                                if path.is_file() {
                                    let uri = format!("file://{}", path.display());
                                    ui.add(
                                        egui::Image::new(uri)
                                            .fit_to_exact_size(egui::vec2(18.0, 18.0)),
                                    );
                                    shown = true;
                                }
                            }
                            if !shown {
                                ui.add_space(18.0);
                            }
                            ui.label(&entry.name);
                        });
                    });
                    row.col(|ui| {
                        ui.monospace(entry.app_id.as_str());
                    });
                    row.col(|ui| {
                        ui.label(&entry.version);
                    });
                    row.col(|ui| {
                        if entry.kind == RefKind::App
                            && let Some(update) = updates.get(&key)
                        {
                            ui.label(match update {
                                Some(version) => format!("v{version}"),
                                None => "Update available".to_owned(),
                            });
                        }
                    });
                    row.col(|ui| {
                        ui.label(entry.kind.label());
                    });
                    row.col(|ui| {
                        ui.label(entry.installation.label());
                    });
                    row.col(|ui| {
                        ui.label(&entry.arch);
                    });
                    row.col(|ui| {
                        ui.label(&entry.branch);
                    });
                    row.col(|ui| {
                        ui.label(entry.origin.as_deref().unwrap_or(""));
                    });
                });
            });
        self.selected_installed = selected;
        self.installed_sort = sort;
    }

    fn detail_panel(&mut self, ui: &mut egui::Ui) {
        let Some(app_id) = self.detail_app.clone() else {
            return;
        };
        let entry = self
            .catalog
            .iter()
            .find(|app| app.app_id == app_id)
            .cloned();
        let installation = self.installation();
        let installed_here = self
            .installed
            .iter()
            .any(|row| row.app_id == app_id && row.installation == installation);
        let mut close = false;
        let mut toggle = false;
        let mut open_url: Option<String> = None;
        let mut viewer: Option<ScreenshotViewer> = None;
        egui::Panel::right("detail_panel")
            .resizable(false)
            .exact_size(280.0)
            .show(ui, |ui| {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("App details").strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            close = true;
                        }
                    });
                });
                ui.separator();
                match entry {
                    Some(app) => {
                        ui.heading(&app.name);
                        ui.monospace(app.app_id.as_str());
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "Category: {}",
                                category_display_name(app.category.as_deref().unwrap_or("Other"))
                            ))
                            .weak(),
                        );
                        if let Some(developer) = &app.developer {
                            ui.label(format!("Developer: {developer}"));
                        }
                        if let Some(license) = &app.license {
                            ui.label(format!("License: {license}"));
                        }
                        if let Some(version) = &app.version {
                            ui.label(format!("Version: {version}"));
                        }
                        if let Some(size) = app.download_size {
                            ui.label(format!("Download size: {}", format_bytes(size)));
                        }
                        ui.label(if installed_here {
                            "Installed in this scope"
                        } else {
                            "Not installed in this scope"
                        });
                        if installed_here
                            && let Some(update) = self
                                .updates
                                .get(&(installation.clone(), app.app_id.clone()))
                        {
                            match update {
                                Some(version) => {
                                    ui.label(format!("Update available: v{version}"));
                                }
                                None => {
                                    ui.label("Update available");
                                }
                            }
                        }
                        if let Some(homepage) = &app.homepage
                            && ui.button("Open website").on_hover_text(homepage).clicked()
                        {
                            open_url = Some(homepage.clone());
                        }
                        ui.separator();
                        ui.label("Summary");
                        ui.label(truncate(&app.summary, 600));
                        let warnings = app.app_id.reverse_dns_warnings();
                        if !warnings.is_empty() {
                            ui.separator();
                            ui.label(egui::RichText::new("Advisory warnings").strong());
                            for warning in warnings {
                                ui.label(format!("• {warning}"));
                            }
                        }
                        if !app.screenshots.is_empty() {
                            ui.separator();
                            ui.label(egui::RichText::new("Screenshots").strong());
                            for index in 0..app.screenshots.len() {
                                if ui
                                    .button(format!("View screenshot {}", index + 1))
                                    .on_hover_text(&app.screenshots[index])
                                    .clicked()
                                {
                                    viewer = Some(ScreenshotViewer {
                                        app_id: app.app_id.clone(),
                                        app_name: app.name.clone(),
                                        urls: app.screenshots.clone(),
                                        index,
                                    });
                                }
                            }
                        }
                        ui.add_space(8.0);
                        let selected = self.selection.contains(&app.app_id);
                        if ui
                            .button(if selected {
                                "Remove from selection"
                            } else {
                                "Add to selection"
                            })
                            .clicked()
                        {
                            toggle = true;
                        }
                    }
                    None => {
                        ui.label("This app is not in the current catalog.");
                    }
                }
            });
        if close {
            self.detail_app = None;
        }
        if let Some(viewer) = viewer {
            self.screenshot_viewer = Some(viewer);
        }
        if let Some(url) = open_url
            && open::that(&url).is_err()
        {
            ui.ctx().copy_text(url);
            self.status_message = "Could not open a browser. The link was copied.".to_owned();
        }
        if toggle && !self.selection.remove(&app_id) {
            self.selection.insert(app_id);
        }
    }

    fn ensure_screenshot(&mut self, ctx: &egui::Context, url: &str) {
        if !self.screenshot_cache.contains_key(url) {
            if !(url.starts_with("https://") || url.starts_with("http://")) {
                self.screenshot_cache.insert(
                    url.to_owned(),
                    ScreenshotState::Failed("Unsupported image link.".to_owned()),
                );
                return;
            }
            let (tx, rx) = std::sync::mpsc::channel();
            self.screenshot_cache
                .insert(url.to_owned(), ScreenshotState::Loading(rx));
            let url_owned = url.to_owned();
            std::thread::spawn(move || {
                let _ = tx.send(fetch_screenshot_bytes(&url_owned));
            });
        }
        let Some(state) = self.screenshot_cache.get_mut(url) else {
            return;
        };
        let received = match state {
            ScreenshotState::Loading(rx) => match rx.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(100));
                    None
                }
                Err(TryRecvError::Disconnected) => {
                    Some(Err("The image download stopped.".to_owned()))
                }
            },
            _ => None,
        };
        if let Some(result) = received {
            *state = match result {
                Ok(bytes) => match image::load_from_memory(&bytes) {
                    Ok(image) => {
                        let rgba = image.to_rgba8();
                        let (width, height) = (rgba.width() as usize, rgba.height() as usize);
                        if width == 0 || height == 0 || width > 10_000 || height > 10_000 {
                            ScreenshotState::Failed("The image has an unsupported size.".to_owned())
                        } else {
                            let color = egui::ColorImage::from_rgba_unmultiplied(
                                [width, height],
                                rgba.as_raw(),
                            );
                            let texture = ctx.load_texture(
                                format!("screenshot:{url}"),
                                color,
                                egui::TextureOptions::LINEAR,
                            );
                            ScreenshotState::Ready {
                                texture,
                                size: [width, height],
                            }
                        }
                    }
                    Err(error) => {
                        ScreenshotState::Failed(format!("Could not decode the image ({error})."))
                    }
                },
                Err(error) => ScreenshotState::Failed(error),
            };
        }
    }

    fn screenshot_window(&mut self, ctx: &egui::Context) {
        let Some(viewer) = self.screenshot_viewer.clone() else {
            return;
        };
        if viewer.urls.is_empty() {
            self.screenshot_viewer = None;
            return;
        }
        let index = viewer.index.min(viewer.urls.len() - 1);
        let url = viewer.urls[index].clone();
        self.ensure_screenshot(ctx, &url);
        let mut open = true;
        let mut close_clicked = false;
        let mut open_url: Option<String> = None;
        let mut next: Option<usize> = None;
        let cache = &self.screenshot_cache;
        egui::Window::new(format!("Screenshot: {}", viewer.app_name))
            .id(egui::Id::unique("screenshot_viewer"))
            .open(&mut open)
            .resizable(true)
            .default_size(egui::vec2(860.0, 620.0))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(format!(
                        "{} - screenshot {} of {}",
                        viewer.app_id.as_str(),
                        index + 1,
                        viewer.urls.len()
                    ));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            close_clicked = true;
                        }
                        if ui.button("Open in browser").clicked() {
                            open_url = Some(url.clone());
                        }
                    });
                });
                if viewer.urls.len() > 1 {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(index > 0, egui::Button::new("Previous"))
                            .clicked()
                        {
                            next = Some(index.saturating_sub(1));
                        }
                        if ui
                            .add_enabled(index + 1 < viewer.urls.len(), egui::Button::new("Next"))
                            .clicked()
                        {
                            next = Some(index + 1);
                        }
                    });
                }
                ui.separator();
                match cache.get(&url) {
                    Some(ScreenshotState::Ready { texture, size }) => {
                        let available = ui.available_size();
                        let [width, height] = *size;
                        if width > 0 && height > 0 && available.x > 0.0 && available.y > 0.0 {
                            let scale = (available.x / width as f32)
                                .min(available.y / height as f32)
                                .min(2.0);
                            let shown = egui::vec2(width as f32 * scale, height as f32 * scale);
                            egui::ScrollArea::both()
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.add(egui::Image::new((texture.id(), shown)));
                                });
                        }
                    }
                    Some(ScreenshotState::Loading(_)) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Loading screenshot...");
                        });
                    }
                    Some(ScreenshotState::Failed(error)) => {
                        ui.label(format!("Could not show the screenshot: {error}"));
                    }
                    None => {}
                }
            });
        if let Some(url) = open_url
            && open::that(&url).is_err()
        {
            self.error =
                Some("Could not open a browser. The screenshot link was not opened.".to_owned());
        }
        if let Some(index) = next
            && let Some(viewer) = self.screenshot_viewer.as_mut()
        {
            viewer.index = index;
        }
        if !open || close_clicked {
            self.screenshot_viewer = None;
        }
    }

    fn about_window(&mut self, ctx: &egui::Context) {
        if !self.show_about {
            return;
        }
        let mut open = true;
        let mut open_url: Option<&'static str> = None;
        let mut copy_url: Option<&'static str> = None;
        egui::Window::new("About")
            .open(&mut open)
            .resizable(false)
            .default_width(460.0)
            .show(ctx, |ui| {
                ui.heading("Flatpak Batch Installer");
                ui.label(format!(
                    "Version {} ({})",
                    env!("CARGO_PKG_VERSION"),
                    env!("FBI_GIT_HASH")
                ));
                ui.add_space(4.0);
                ui.label(
                    "A desktop app to browse the Flathub catalog, select apps and install \
                     them in one batch. It is a graphical front end for the host flatpak \
                     command.",
                );
                ui.separator();
                ui.strong("Author");
                ui.label("Elshad Guliyev");
                ui.label(GITHUB_PROFILE);
                ui.horizontal(|ui| {
                    if ui.button("Open GitHub profile").clicked() {
                        open_url = Some(GITHUB_PROFILE);
                    }
                    if ui.button("Copy GitHub link").clicked() {
                        copy_url = Some(GITHUB_PROFILE);
                    }
                });
                ui.separator();
                ui.strong("Source code");
                ui.label(SOURCE_REPO);
                ui.horizontal(|ui| {
                    if ui.button("Open source repository").clicked() {
                        open_url = Some(SOURCE_REPO);
                    }
                    if ui.button("Copy source link").clicked() {
                        copy_url = Some(SOURCE_REPO);
                    }
                });
                ui.separator();
                ui.label("License: GPL-3.0-or-later");
                ui.label("Catalog data and app metadata come from Flathub and AppStream.");
            });
        if let Some(url) = copy_url {
            ctx.copy_text(url.to_owned());
            self.status_message = format!("Copied {url}");
        }
        self.show_about = open;
        if let Some(url) = open_url
            && open::that(url).is_err()
        {
            ctx.copy_text(url.to_owned());
            self.status_message = "Could not open a browser. The link was copied.".to_owned();
        }
    }

    fn log_panel(&mut self, ui: &mut egui::Ui) {
        if !self.show_log {
            return;
        }
        let ctx = ui.ctx().clone();
        let mut clear = false;
        let mut hide = false;
        let mut copy = false;
        egui::Panel::bottom("log_panel")
            .resizable(true)
            .default_size(170.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Output log").strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Hide").clicked() {
                            hide = true;
                        }
                        if ui.button("Clear").clicked() {
                            clear = true;
                        }
                        if ui.button("Copy").clicked() {
                            copy = true;
                        }
                    });
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for line in &self.log {
                            ui.monospace(truncate(line, 400));
                        }
                    });
            });
        if hide {
            self.show_log = false;
        }
        if clear {
            self.log.clear();
        }
        if copy {
            let text = self.log.iter().cloned().collect::<Vec<_>>().join("\n");
            ctx.copy_text(text);
        }
    }

    fn modals(&mut self, ctx: &egui::Context) {
        self.preflight_modal(ctx);
        self.confirm_modal(ctx);
        self.help_window(ctx);
        self.shortcuts_window(ctx);
        self.options_window(ctx);
        self.about_window(ctx);
        self.screenshot_window(ctx);
    }

    fn preflight_modal(&mut self, ctx: &egui::Context) {
        let Some(modal) = self.preflight_modal.take() else {
            return;
        };
        let mut do_install = false;
        let mut do_save = false;
        let mut do_close = false;
        let report = modal.report.clone();
        let actionable: Vec<AppId> = report
            .actionable_apps()
            .iter()
            .map(|app| app.app_id.clone())
            .collect();
        let global_blocked = report
            .global
            .iter()
            .any(|f| f.severity == Severity::Blocker);
        let response = egui::Modal::new(egui::Id::unique("preflight_modal")).show(ctx, |ui| {
            ui.set_max_width(760.0);
            ui.heading("Preflight review");
            ui.label(format!(
                "Installation: {} · Apps: {}",
                report.installation, report.totals.app_count
            ));
            ui.label(format!(
                "Download: {} · Installed size: {} · Runtimes to fetch: {}",
                format_bytes(report.totals.download_bytes),
                format_bytes(report.totals.installed_bytes),
                if report.totals.runtimes.is_empty() {
                    "unknown".to_owned()
                } else {
                    report.totals.runtimes.join(", ")
                }
            ));
            ui.separator();
            if report.global.is_empty() {
                ui.label("No global issues found.");
            }
            for finding in &report.global {
                ui.colored_label(
                    severity_color(finding.severity),
                    format!("[{}] {}", finding.severity.label(), finding.message),
                );
            }
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .show(ui, |ui| {
                    for app in &report.apps {
                        ui.group(|ui| {
                            ui.horizontal(|ui| {
                                ui.strong(app.app_id.as_str());
                                let action_text = match &app.action {
                                    Action::Install => "Install".to_owned(),
                                    Action::Reinstall => "Reinstall".to_owned(),
                                    Action::Skip(reason) => format!("Skip: {reason}"),
                                };
                                ui.label(format!("· {action_text}"));
                                if let Some(info) = &app.info {
                                    if let Some(size) = info.download_size {
                                        ui.label(format!("· {} download", format_bytes(size)));
                                    }
                                    if let Some(size) = info.installed_size {
                                        ui.label(format!("· {} installed", format_bytes(size)));
                                    }
                                    if let Some(version) = &info.version {
                                        ui.label(format!("· v{version}"));
                                    }
                                }
                            });
                            if let Some(info) = &app.info
                                && let Some(runtime) = &info.runtime
                            {
                                ui.label(format!("Runtime: {runtime}"));
                            }
                            if !app.permission_risks.is_empty() {
                                ui.horizontal_wrapped(|ui| {
                                    for risk in &app.permission_risks {
                                        ui.label(
                                            egui::RichText::new(format!("⚠ {}", risk.token))
                                                .color(egui::Color32::from_rgb(230, 180, 60)),
                                        )
                                        .on_hover_text(&risk.explanation);
                                    }
                                });
                            }
                            for finding in &app.findings {
                                ui.colored_label(
                                    severity_color(finding.severity),
                                    format!("[{}] {}", finding.severity.label(), finding.message),
                                );
                            }
                            if app.is_blocked() {
                                ui.colored_label(
                                    egui::Color32::from_rgb(255, 120, 120),
                                    "Blocked: this app cannot be installed.",
                                );
                            }
                        });
                        ui.add_space(4.0);
                    }
                });
            ui.separator();
            ui.horizontal(|ui| {
                let can_install = !actionable.is_empty() && !global_blocked;
                if ui
                    .add_enabled(
                        can_install,
                        egui::Button::new(format!("Install {} app(s)", actionable.len())),
                    )
                    .clicked()
                {
                    do_install = true;
                }
                if ui.button("Save report...").clicked() {
                    do_save = true;
                }
                if ui.button("Cancel").clicked() {
                    do_close = true;
                }
                if !can_install {
                    ui.label("Resolve blockers, or deselect blocked apps.");
                }
            });
        });
        if response.should_close() {
            do_close = true;
        }
        if do_install {
            self.start_install(actionable);
        } else if do_save {
            let Some(path) = rfd::FileDialog::new()
                .set_title("Save preflight report")
                .add_filter("JSON", &["json"])
                .set_file_name("preflight-report.json")
                .save_file()
            else {
                self.preflight_modal = Some(modal);
                return;
            };
            match serde_json::to_string_pretty(&report) {
                Ok(text) => match fs::write(&path, text) {
                    Ok(()) => {
                        self.status_message = format!("Saved report to {}.", path.display());
                    }
                    Err(error) => self.error = Some(error.to_string()),
                },
                Err(error) => self.error = Some(error.to_string()),
            }
            if !do_close {
                self.preflight_modal = Some(modal);
            }
        } else if !do_close {
            self.preflight_modal = Some(modal);
        }
    }

    fn confirm_modal(&mut self, ctx: &egui::Context) {
        let Some(confirm) = self.confirm_modal.take() else {
            return;
        };
        let mut do_confirm = false;
        let mut do_close = false;
        let title = match &confirm.kind {
            ConfirmKind::Uninstall { .. } => "Confirm uninstall",
            ConfirmKind::UpdateAll { .. } | ConfirmKind::UpdateSelected { .. } => "Confirm update",
            ConfirmKind::AddRemote { .. } => "Confirm add remote",
            ConfirmKind::RemoveRemote { .. } => "Confirm remove remote",
            ConfirmKind::RepairRemote { .. } => "Confirm repair remote",
        };
        let response = egui::Modal::new(egui::Id::unique("confirm_modal")).show(ctx, |ui| {
            ui.set_max_width(560.0);
            ui.heading(title);
            egui::ScrollArea::vertical()
                .max_height(260.0)
                .show(ui, |ui| {
                    for line in &confirm.lines {
                        ui.label(line);
                    }
                });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Confirm").clicked() {
                    do_confirm = true;
                }
                if ui.button("Cancel").clicked() {
                    do_close = true;
                }
            });
        });
        if response.should_close() {
            do_close = true;
        }
        if do_confirm {
            match confirm.kind.clone() {
                ConfirmKind::Uninstall { groups } => {
                    let mut first = true;
                    for (installation, ids) in groups {
                        if first {
                            self.start_uninstall_group(installation, ids);
                            first = false;
                        } else {
                            // Serialize extra installation groups through the queue.
                            let op_id = self.next_op();
                            self.active_ops.insert(
                                op_id,
                                ActiveOp {
                                    kind: OpKind::Uninstall,
                                    installation: Some(installation.clone()),
                                },
                            );
                            let _ = self.cmd_tx.send(WorkerCommand::Uninstall {
                                op_id,
                                installation,
                                ids,
                            });
                        }
                    }
                }
                ConfirmKind::UpdateAll { installation } => {
                    self.start_update_all(installation);
                }
                ConfirmKind::UpdateSelected { groups } => {
                    self.start_update_selected(groups);
                }
                ConfirmKind::AddRemote {
                    installation,
                    remote,
                    url,
                } => {
                    self.start_add_remote_custom(installation, remote, url);
                }
                ConfirmKind::RemoveRemote {
                    installation,
                    remote,
                } => {
                    self.start_remove_remote(installation, remote);
                }
                ConfirmKind::RepairRemote {
                    installation,
                    remote,
                } => {
                    self.start_repair_remote(installation, remote);
                }
            }
        } else if !do_close {
            self.confirm_modal = Some(confirm);
        }
    }

    fn help_window(&mut self, ctx: &egui::Context) {
        if !self.show_help {
            return;
        }
        let mut open = true;
        egui::Window::new("Help guide")
            .open(&mut open)
            .resizable(true)
            .default_width(620.0)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().max_height(520.0).show(ui, |ui| {
                    ui.heading("Flatpak Batch Installer");
                    ui.label(
                        "Browse the Flathub catalog, select apps and install them in one batch. \
                         The app is a GUI front end for the host flatpak command.",
                    );
                    ui.separator();
                    ui.strong("Workflow");
                    ui.label("1. Choose the installation scope in the sidebar: User (safe default) or System.");
                    ui.label("2. Press F5 or Refresh to load the catalog.");
                    ui.label("3. Search and filter, then check apps or click Select visible.");
                    ui.label("4. Click Install (N). Review the preflight report and confirm.");
                    ui.label("5. Watch live output in the log. Press Cancel to stop an operation.");
                    ui.separator();
                    ui.strong("Installed Apps tab");
                    ui.label(
                        "Shows apps and runtimes from both user and system installations. \
                         Use the search box to filter. Select apps to update or uninstall. \
                         The Update column shows available versions. App data is kept on uninstall.",
                    );
                    ui.label(
                        "Use Show runtimes to include runtime rows. The search box also matches \
                         the installation, origin, branch and version.",
                    );
                    ui.separator();
                    ui.strong("Catalog and remotes");
                    ui.label(
                        "The catalog loads from the selected remote. Choose the remote in the \
                         sidebar. Add, remove and reload remotes in Options.",
                    );
                    ui.label(
                        "Categories are readable labels from AppStream metadata. The search box \
                         matches name, app ID, summary and category.",
                    );
                    ui.label(
                        "The sidebar shows the total download size of the selected apps. The app \
                         detail panel shows developer, license, website and screenshots. Click View \
                         screenshot to open the screenshot in the app. The Size column shows the \
                         download size. Click a column header to sort the catalog or installed \
                         table.",
                    );
                    ui.label("Open About to see version information and the author GitHub link.");
                    ui.separator();
                    ui.strong("Preflight checks");
                    ui.label(
                        "Before an install, the app checks Flatpak, the remote, app availability, \
                         installed state, sizes, end-of-life, permissions and disk space. \
                         Blockers stop installation. Warnings are advisory.",
                    );
                    ui.separator();
                    ui.strong("Troubleshooting");
                    ui.label("• Missing remote: click Add Flathub remote.");
                    ui.label(
                        "• Broken remote metadata or signing key: click Repair remote, then confirm. \
                         The app removes and re-adds the remote. Installed apps stay.",
                    );
                    ui.label("• Stale categories or sizes: refresh AppStream metadata.");
                    ui.label("• User scope needs no administrator password.");
                    ui.label(
                        "• System scope shows an administrator login dialog (polkit) when needed.",
                    );
                    ui.label("• Logs: $XDG_STATE_HOME/fbi/logs/fbi.log (7 days retained).");
                    ui.label("• Crash reports: $XDG_STATE_HOME/fbi/crashes/.");
                    ui.separator();
                    ui.label(format!(
                        "Version {} ({})",
                        env!("CARGO_PKG_VERSION"),
                        env!("FBI_GIT_HASH")
                    ));
                    ui.label("The app can check GitHub for a newer release on startup or from Options.");
                });
            });
        self.show_help = open;
    }

    fn shortcuts_window(&mut self, ctx: &egui::Context) {
        if !self.show_shortcuts {
            return;
        }
        let mut open = true;
        egui::Window::new("Keyboard shortcuts")
            .open(&mut open)
            .resizable(false)
            .default_width(420.0)
            .show(ctx, |ui| {
                let rows = [
                    ("Space", "Toggle the app shown in the detail panel"),
                    ("Ctrl+A", "Select all visible apps"),
                    ("Ctrl+D", "Deselect all"),
                    ("Ctrl+F", "Focus search"),
                    ("F5", "Refresh catalog and installed apps"),
                    ("Ctrl+Enter", "Open preflight review for the selection"),
                    ("F1", "Open help"),
                    ("Ctrl+K", "Show shortcuts"),
                    ("Esc", "Close dialog or clear filters"),
                ];
                egui::Grid::new("shortcuts_grid")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        for (keys, description) in rows {
                            ui.monospace(keys);
                            ui.label(description);
                            ui.end_row();
                        }
                    });
            });
        self.show_shortcuts = open;
    }

    fn options_window(&mut self, ctx: &egui::Context) {
        if !self.show_options {
            return;
        }
        let mut open = true;
        let mut want_check = false;
        let mut open_url: Option<String> = None;
        egui::Window::new("Options")
            .open(&mut open)
            .resizable(false)
            .default_width(460.0)
            .show(ctx, |ui| {
                ui.strong("Theme");
                let previous_theme = self.settings.theme;
                ui.horizontal(|ui| {
                    ui.radio_value(&mut self.settings.theme, ThemePref::System, "System");
                    ui.radio_value(&mut self.settings.theme, ThemePref::Light, "Light");
                    ui.radio_value(&mut self.settings.theme, ThemePref::Dark, "Dark");
                });
                if self.settings.theme != previous_theme {
                    self.save_settings();
                }
                ui.separator();
                ui.strong("Maintenance");
                ui.horizontal(|ui| {
                    let maintenance_enabled = !self.maintenance_busy();
                    if ui
                        .add_enabled(
                            maintenance_enabled,
                            egui::Button::new("Refresh AppStream metadata"),
                        )
                        .clicked()
                    {
                        self.start_update_appstream();
                    }
                    if ui
                        .add_enabled(maintenance_enabled, egui::Button::new("Add Flathub remote"))
                        .on_hover_text(
                            "Add Flathub for the selected scope. User scope needs no password. \
                             System scope opens an admin login dialog.",
                        )
                        .clicked()
                    {
                        self.start_add_remote();
                    }
                });
                ui.separator();
                ui.strong("Remotes");
                if ui
                    .add_enabled(
                        !self.maintenance_busy(),
                        egui::Button::new("Reload remotes"),
                    )
                    .clicked()
                {
                    self.refresh_remotes();
                }
                if self.remotes_loading {
                    ui.spinner();
                }
                if self.remotes.is_empty() {
                    ui.label("No remotes found for this scope.");
                } else {
                    for remote in self.remotes.clone() {
                        ui.horizontal(|ui| {
                            ui.label(remote.label());
                            if let Some(url) = &remote.url {
                                ui.label(egui::RichText::new(url).weak().small());
                            }
                            if ui
                                .add_enabled(
                                    !self.maintenance_busy(),
                                    egui::Button::new("Remove"),
                                )
                                .clicked()
                            {
                                let installation = self.installation();
                                self.confirm_modal = Some(ConfirmState {
                                    kind: ConfirmKind::RemoveRemote {
                                        installation: installation.clone(),
                                        remote: remote.name.clone(),
                                    },
                                    lines: vec![
                                        format!(
                                            "Remove the remote '{}' from the {} installation?",
                                            remote.name, installation
                                        ),
                                        "Installed apps stay. Flatpak refuses to remove a remote that is in use."
                                            .to_owned(),
                                    ],
                                });
                            }
                        });
                    }
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label("Name");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_remote_name)
                            .desired_width(110.0),
                    );
                    ui.label("URL");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_remote_url)
                            .hint_text("https://example.org/repo")
                            .desired_width(220.0),
                    );
                    if ui
                        .add_enabled(
                            !self.maintenance_busy(),
                            egui::Button::new("Add remote"),
                        )
                        .clicked()
                    {
                        let name = RemoteName::parse(self.new_remote_name.trim());
                        let url = validate_remote_url(&self.new_remote_url);
                        match (name, url) {
                            (Ok(name), Ok(())) => {
                                let url = self.new_remote_url.trim().to_owned();
                                let installation = self.installation();
                                self.confirm_modal = Some(ConfirmState {
                                    kind: ConfirmKind::AddRemote {
                                        installation: installation.clone(),
                                        remote: name.clone(),
                                        url: url.clone(),
                                    },
                                    lines: vec![format!(
                                        "Add the remote '{name}' ({url}) to the {installation} installation?"
                                    )],
                                });
                            }
                            (Err(error), _) => {
                                self.error = Some(format!("Invalid remote name: {error}"));
                            }
                            (_, Err(error)) => {
                                self.error = Some(error);
                            }
                        }
                    }
                });
                ui.separator();
                ui.strong("App updates");
                ui.label(format!(
                    "Current version: {} ({})",
                    env!("CARGO_PKG_VERSION"),
                    env!("FBI_GIT_HASH")
                ));
                let previous_check = self.settings.check_updates;
                ui.checkbox(
                    &mut self.settings.check_updates,
                    "Check for app updates on startup",
                );
                if self.settings.check_updates != previous_check {
                    self.save_settings();
                }
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.update_checking,
                            egui::Button::new(if self.update_checking {
                                "Checking..."
                            } else {
                                "Check now"
                            }),
                        )
                        .clicked()
                    {
                        want_check = true;
                    }
                    if self.update_available.is_some() && ui.button("Open release page").clicked() {
                        open_url = self.update_available.as_ref().map(|info| info.url.clone());
                    }
                    if self.update_checking {
                        ui.spinner();
                    }
                });
                if let Some(status) = &self.update_status {
                    ui.label(status);
                }
                ui.separator();
                ui.strong("Data locations");
                ui.label(format!("Config: {}", self.paths.config_dir.display()));
                ui.label(format!("Cache: {}", self.paths.cache_dir.display()));
                ui.label(format!(
                    "Logs and crashes: {}",
                    self.paths.state_dir.display()
                ));
                ui.separator();
                ui.strong("About");
                ui.label(format!(
                    "Flatpak Batch Installer {} by Elshad Guliyev",
                    env!("CARGO_PKG_VERSION")
                ));
                ui.horizontal(|ui| {
                    if ui.button("About...").clicked() {
                        self.show_about = true;
                    }
                    if ui.button("Open GitHub profile").clicked() {
                        open_url = Some(GITHUB_PROFILE.to_owned());
                    }
                });
            });
        self.show_options = open;
        if let Some(url) = open_url
            && open::that(&url).is_err()
        {
            self.status_message =
                "Could not open a browser. Use Copy link in the update banner.".to_owned();
        }
        if want_check {
            self.check_updates_now();
        }
    }
}

impl eframe::App for FbiApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let events: Vec<WorkerEvent> = self.evt_rx.try_iter().collect();
        for event in events {
            self.handle_event(event);
        }
        self.apply_theme(&ctx);
        self.handle_shortcuts(&ctx);
        let installed_ids: HashSet<AppId> = self
            .installed
            .iter()
            .map(|row| row.app_id.clone())
            .collect();
        let visible = self.visible_indices(&installed_ids);
        self.top_bar(ui);
        self.sidebar(ui, &visible);
        if self.detail_app.is_some() {
            self.detail_panel(ui);
        }
        self.log_panel(ui);
        self.central(ui, &visible, &installed_ids);
        self.modals(&ctx);
        if !self.active_ops.is_empty() || self.preflight_running || self.loading_installed {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
}

fn sort_button<T: PartialEq + Copy>(
    ui: &mut egui::Ui,
    title: &str,
    sort: (T, bool),
    column: T,
) -> Option<(T, bool)> {
    let active = sort.0 == column;
    let arrow = if active {
        if sort.1 { " (asc)" } else { " (desc)" }
    } else {
        ""
    };
    if ui
        .selectable_label(active, format!("{title}{arrow}"))
        .on_hover_text("Click to sort this column")
        .clicked()
    {
        Some(if active {
            (column, !sort.1)
        } else {
            (column, true)
        })
    } else {
        None
    }
}

fn severity_color(severity: Severity) -> egui::Color32 {
    match severity {
        Severity::Info => egui::Color32::from_rgb(160, 190, 230),
        Severity::Warning => egui::Color32::from_rgb(235, 190, 80),
        Severity::Blocker => egui::Color32::from_rgb(255, 110, 110),
    }
}

fn fetch_screenshot_bytes(url: &str) -> Result<Vec<u8>, String> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(25)))
        .user_agent(format!(
            "flatpak-batch-installer/{}",
            env!("CARGO_PKG_VERSION")
        ))
        .build();
    let agent = config.new_agent();
    let mut response = agent
        .get(url)
        .call()
        .map_err(|error| format!("download failed ({error})"))?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(MAX_SCREENSHOT_BYTES)
        .read_to_vec()
        .map_err(|error| format!("read failed ({error})"))?;
    if bytes.is_empty() {
        return Err("the image file is empty".to_owned());
    }
    Ok(bytes)
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_owned()
    } else {
        let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use fbi_test_support::write_fake_flatpak;

    fn wait_for(harness: &mut Harness<'_, FbiApp>, what: &str, check: impl Fn(&FbiApp) -> bool) {
        for _ in 0..400 {
            harness.step();
            if check(harness.state()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let state = harness.state();
        panic!(
            "timed out waiting for {what}; status={:?} error={:?} active={:?} modal={} confirm={} selection={} log_tail={:?}",
            state.status_message,
            state.error,
            state
                .active_ops
                .values()
                .map(|op| op.kind)
                .collect::<Vec<_>>(),
            state.preflight_modal.is_some(),
            state.confirm_modal.is_some(),
            state.selection.len(),
            state.log.iter().rev().take(5).collect::<Vec<_>>()
        );
    }

    #[test]
    fn gui_flow_select_preflight_install() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths {
            config_dir: dir.path().join("config"),
            cache_dir: dir.path().join("cache"),
            state_dir: dir.path().join("state"),
        };
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(
            paths.config_dir.join("settings.json"),
            r#"{"theme":"system","scope":"user","check_updates":false,"remote":"flathub","show_runtimes":false}"#,
        )
        .unwrap();
        let log = dir.path().join("flatpak.log");
        let script = format!(
            r#"printf '%s\n' "$*" >> '{log}'
case " $* " in
  *" --version "*) echo "Flatpak 1.16.0" ;;
  *" --updates "*) ;;
  *" remote-ls "*) printf 'org.gimp.GIMP\tGIMP\tImage editor\t2.10.38\t35.4 MB\norg.videolan.VLC\tVLC\tVideo player\t3.0.20\t20.0 MB\n' ;;
  *" list --runtime "*) printf 'org.freedesktop.Platform\tFreedesktop Platform\t24.08\tflathub\tx86_64\t24.08\n' ;;
  *" list --app "*) ;;
  *" remotes --columns=name,title,url "*) printf 'flathub\tFlathub\thttps://dl.flathub.org/repo/\n' ;;
  *" remotes "*) printf 'flathub\n' ;;
  *" remote-info "*) printf 'ID: org.gimp.GIMP\nVersion: 2.10.38\nDownload Size: 35.4 MB\nInstalled Size: 150.2 MB\nRuntime: org.gnome.Platform/x86_64/46\nPermissions:\n --socket=wayland\n' ;;
  *" update --appstream "*) echo "updated" ;;
  *" install "*) echo "Installing app..." ;;
esac
exit 0"#,
            log = log.display()
        );
        let exe = write_fake_flatpak(dir.path(), &script).unwrap();
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1400.0, 900.0))
            .with_accessibility_check(false)
            .build_eframe(move |cc| FbiApp::with_test_paths(cc, paths, Some(exe)));

        wait_for(&mut harness, "catalog and installed data", |app| {
            app.catalog.len() == 2 && !app.installed.is_empty() && !app.loading_installed
        });
        wait_for(&mut harness, "remote list", |app| app.remotes.len() == 1);
        assert!(
            harness
                .state()
                .installed
                .iter()
                .any(|row| row.kind == RefKind::Runtime)
        );
        harness.get_by_label("Select visible").click_accesskit();
        harness.step();
        harness.step();
        assert_eq!(harness.state().selection.len(), 2);
        let (bytes, missing) = harness.state().selected_download();
        assert_eq!(bytes, 55_400_000);
        assert!(!missing);

        harness.get_by_label("Install (2)").click_accesskit();
        wait_for(&mut harness, "preflight modal", |app| {
            app.preflight_modal.is_some()
        });
        harness.step();
        harness.get_by_label("Install 2 app(s)").click_accesskit();
        wait_for(&mut harness, "install to finish", |app| {
            !app.transaction_busy() && app.status_message.contains("Install finished successfully")
        });
        harness.step();
        let logged = fs::read_to_string(&log).unwrap();
        assert!(
            logged.lines().any(|line| line.contains(
                "install --assumeyes --noninteractive -- flathub org.gimp.GIMP org.videolan.VLC"
            )),
            "missing install args in {logged}"
        );
        let state = harness.state();
        assert!(state.log.iter().any(|line| line.contains("Installing app")));
        assert!(state.show_log);
    }
}
