//! Application state and egui views. The UI thread is the only mutator of UI state.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui;
use egui_extras::{Column, TableBuilder};
use fbi_core::cache::cache_path_for;
use fbi_core::filters::{StatusFilter, categories, category_display_name};
use fbi_core::preflight::Severity;
use fbi_core::selection::{SelectedApp, load_selection, save_selection};
use fbi_core::{
    Action, AppEntry, AppId, FullRef, Installation, InstalledRef, PreflightReport, RefKind,
    RemoteName, RemoteSummary, RemoteUrlScheme, Scope, atomic_write, format_bytes, load_cache,
    valid_cached_icon_path, validate_remote_url,
};
use fbi_flatpak::{OutputStream, appstream_active_dir};
use serde::{Deserialize, Serialize};

use crate::ops::{
    OpKind, RepoInspection, RepoSource, UpdateInfo, WorkerCommand, WorkerEvent,
    spawn_worker_with_exe,
};

const MAX_LOG_LINES: usize = 5000;
const GITHUB_PROFILE: &str = "https://github.com/ell-shad";
const SOURCE_REPO: &str = "https://github.com/ell-shad/flatpak-batch-installer-rs";
const MAX_SCREENSHOT_BYTES: usize = 12 * 1024 * 1024;
const MAX_SCREENSHOT_TEXTURE_SIDE: u32 = 4096;
const MAX_ICON_TEXTURE_SIDE: u32 = 1024;
const MAX_ICON_FILE_BYTES: u64 = 1024 * 1024;
const SCREENSHOT_CACHE_CAPACITY: usize = 8;
const QUIT_CANCEL_TIMEOUT: Duration = Duration::from_secs(8);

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
    /// N2: opt-in for downloading screenshots from the internet.
    #[serde(default)]
    load_remote_images: bool,
    /// R5: load the catalog from every configured remote.
    #[serde(default)]
    catalog_all_remotes: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemePref::System,
            scope: Scope::User,
            check_updates: true,
            remote: RemoteName::flathub(),
            show_runtimes: false,
            load_remote_images: false,
            catalog_all_remotes: false,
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

struct DecodedImage {
    rgba: Vec<u8>,
    width: usize,
    height: usize,
}

enum ScreenshotState {
    Loading(Receiver<Result<DecodedImage, String>>),
    Ready {
        texture: egui::TextureHandle,
        size: [usize; 2],
    },
    Failed(String),
}

#[derive(Debug, Clone)]
struct PendingOpen {
    url: String,
    label: &'static str,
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
    installation: Installation,
    /// Actionable apps grouped by remote (R5).
    groups: Vec<(RemoteName, Vec<AppId>)>,
    report: PreflightReport,
    /// Apps whose Critical permission findings the user confirmed (G4).
    critical_ack: HashSet<AppId>,
}

#[derive(Debug, Clone)]
enum ConfirmKind {
    Uninstall {
        groups: Vec<(Installation, Vec<FullRef>)>,
    },
    UpdateAll {
        installation: Installation,
    },
    UpdateSelected {
        groups: Vec<(Installation, Vec<FullRef>)>,
    },
    AddRemote {
        installation: Installation,
        remote: RemoteName,
        url: String,
        insecure_http: bool,
        repo_text: Option<String>,
        gpg_key_file: Option<PathBuf>,
    },
    SetRemoteUrl {
        installation: Installation,
        remote: RemoteName,
        url: String,
        insecure_http: bool,
    },
    RemoveRemote {
        installation: Installation,
        remote: RemoteName,
    },
    RepairRemote {
        installation: Installation,
        remote: RemoteName,
    },
    SelectMany {
        add: Vec<SelectedApp>,
    },
}

const LARGE_SELECTION_THRESHOLD: usize = 50;

#[derive(Debug, Clone)]
struct ConfirmState {
    kind: ConfirmKind,
    lines: Vec<String>,
}

pub struct FbiApp {
    paths: AppPaths,
    settings: Settings,
    system_dark: bool,
    last_theme_check: Instant,
    applied_dark: Option<bool>,
    cmd_tx: tokio::sync::mpsc::UnboundedSender<WorkerCommand>,
    evt_rx: Receiver<WorkerEvent>,

    tab: Tab,
    catalog: Vec<AppEntry>,
    visible_key: Option<VisibleKey>,
    visible_cache: Vec<usize>,
    appstream_dir: Option<PathBuf>,
    catalog_from_cache: bool,
    catalog_stale: bool,
    catalog_generation: u64,
    catalog_revision: u64,
    installed: Vec<InstalledRef>,
    installed_loading: bool,
    loading_installed: bool,
    updates: BTreeMap<(Installation, FullRef), Option<String>>,
    remotes: Vec<RemoteSummary>,
    remotes_loading: bool,
    remote_repair_needed: bool,
    flatpak_bin_override: Option<String>,

    selection: BTreeSet<SelectedApp>,
    last_cleared_selection: Vec<SelectedApp>,
    selection_drawer: bool,
    pending_flatpakref: Option<fbi_flatpak::FlatpakrefInfo>,
    selected_installed: BTreeSet<(Installation, FullRef)>,
    query: String,
    installed_query: String,
    status_filter: StatusFilter,
    category_filter: Option<String>,
    detail_app: Option<AppId>,
    catalog_sort: (CatalogSort, bool),
    installed_sort: (InstalledSort, bool),
    screenshot_viewer: Option<ScreenshotViewer>,
    screenshot_cache: HashMap<String, ScreenshotState>,
    screenshot_order: VecDeque<String>,
    icon_cache: HashMap<String, Option<egui::TextureHandle>>,
    image_hosts_allowed: HashSet<String>,
    pending_open_url: Option<PendingOpen>,
    new_remote_name: String,
    new_remote_url: String,
    repo_url_input: String,
    repo_info: Option<RepoInspection>,
    pending_repo_request: Option<u64>,
    next_repo_request: u64,
    remote_gpg_key: Option<PathBuf>,
    remote_url_edit: Option<(RemoteName, String)>,

    log: VecDeque<String>,
    show_log: bool,
    operation_started: Option<Instant>,
    status_message: String,
    error: Option<String>,

    active_ops: BTreeMap<u64, ActiveOp>,
    next_op_id: u64,
    preflight_running: bool,
    preflight_progress: Option<(usize, usize)>,
    preflight_modal: Option<PreflightModal>,
    confirm_modal: Option<ConfirmState>,
    close_confirm: bool,
    quit_after_cancel: Option<Instant>,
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
        Self::build(&cc.egui_ctx, AppPaths::discover(), None)
    }

    #[cfg(test)]
    fn with_test_paths(
        cc: &eframe::CreationContext<'_>,
        paths: AppPaths,
        flatpak_exe: Option<PathBuf>,
    ) -> Self {
        Self::build(&cc.egui_ctx, paths, flatpak_exe)
    }

    fn build(ctx: &egui::Context, paths: AppPaths, flatpak_exe: Option<PathBuf>) -> Self {
        let settings_path = paths.config_dir.join("settings.json");
        let (settings, settings_error) = match fs::read_to_string(&settings_path) {
            Ok(raw) => match serde_json::from_str::<Settings>(&raw) {
                Ok(settings) => (settings, None),
                Err(error) => (
                    Settings::default(),
                    Some(format!(
                        "Settings file could not be read ({error}); defaults are used: {}",
                        settings_path.display()
                    )),
                ),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                (Settings::default(), None)
            }
            Err(error) => (
                Settings::default(),
                Some(format!(
                    "Settings file could not be read ({error}); defaults are used."
                )),
            ),
        };
        let system_dark = matches!(dark_light::detect(), Ok(dark_light::Mode::Dark));
        let remote = settings.remote.clone();
        let installation = Installation::from_scope(settings.scope);
        let cache_remote = if settings.catalog_all_remotes {
            None
        } else {
            Some(remote.clone())
        };
        let cache_path = cache_path_for(&paths.cache_dir, &installation, cache_remote.as_ref());
        let (catalog, catalog_from_cache, catalog_stale) = match load_cache(&cache_path, None) {
            Some(cached) => (cached.apps, true, cached.stale),
            None => (Vec::new(), false, false),
        };
        let flatpak_bin_override = if flatpak_exe.is_none() {
            std::env::var_os("FBI_FLATPAK_BIN").map(|value| {
                let text = value.to_string_lossy().into_owned();
                tracing::warn!("FBI_FLATPAK_BIN overrides the flatpak executable: {text}");
                text
            })
        } else {
            None
        };
        let (cmd_tx, evt_rx) =
            spawn_worker_with_exe(paths.cache_dir.clone(), flatpak_exe, Some(ctx.clone()));
        let check_updates = settings.check_updates;
        let appstream_dir = appstream_active_dir(&installation, &remote);
        let mut app = Self {
            paths,
            settings,
            system_dark,
            last_theme_check: Instant::now(),
            applied_dark: None,
            cmd_tx,
            evt_rx,
            tab: Tab::Catalog,
            catalog,
            visible_key: None,
            visible_cache: Vec::new(),
            appstream_dir,
            catalog_from_cache,
            catalog_stale,
            catalog_generation: 0,
            catalog_revision: 0,
            installed: Vec::new(),
            installed_loading: true,
            loading_installed: false,
            updates: BTreeMap::new(),
            remotes: Vec::new(),
            remotes_loading: true,
            remote_repair_needed: false,
            flatpak_bin_override,
            selection: BTreeSet::new(),
            last_cleared_selection: Vec::new(),
            selection_drawer: false,
            pending_flatpakref: None,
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
            screenshot_order: VecDeque::new(),
            icon_cache: HashMap::new(),
            image_hosts_allowed: HashSet::new(),
            pending_open_url: None,
            new_remote_name: String::new(),
            new_remote_url: String::new(),
            repo_url_input: String::new(),
            repo_info: None,
            pending_repo_request: None,
            next_repo_request: 1,
            remote_gpg_key: None,
            remote_url_edit: None,
            log: VecDeque::new(),
            show_log: false,
            operation_started: None,
            status_message: "Ready.".to_owned(),
            error: settings_error,
            active_ops: BTreeMap::new(),
            next_op_id: 1,
            preflight_running: false,
            preflight_progress: None,
            preflight_modal: None,
            confirm_modal: None,
            close_confirm: false,
            quit_after_cancel: None,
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
        };
        // T10: route startup through refresh_catalog() so the loading state is
        // shown instead of "No catalog data yet".
        app.refresh_catalog();
        app.refresh_installed();
        app.refresh_remotes();
        if check_updates {
            let _ = app.cmd_tx.send(WorkerCommand::CheckUpdate);
        }
        app
    }

    fn installation(&self) -> Installation {
        Installation::from_scope(self.settings.scope)
    }

    fn refresh_appstream_dir(&mut self) {
        self.appstream_dir = appstream_active_dir(&self.installation(), &self.settings.remote);
    }

    /// Load the cache for the current remote and scope (T11), replacing the
    /// catalog when this key has no usable cache.
    fn effective_remote(&self) -> Option<RemoteName> {
        if self.settings.catalog_all_remotes {
            None
        } else {
            Some(self.settings.remote.clone())
        }
    }

    fn selection_key(&self, app: &AppEntry) -> SelectedApp {
        SelectedApp::new(
            app.remote
                .clone()
                .unwrap_or_else(|| self.settings.remote.clone()),
            app.app_id.clone(),
        )
    }

    fn load_catalog_cache_for_current(&mut self) {
        let path = cache_path_for(
            &self.paths.cache_dir,
            &self.installation(),
            self.effective_remote().as_ref(),
        );
        match load_cache(&path, None) {
            Some(cached) => {
                self.catalog = cached.apps;
                self.catalog_revision = self.catalog_revision.wrapping_add(1);
                self.catalog_from_cache = true;
                self.catalog_stale = cached.stale;
            }
            None => {
                self.catalog = Vec::new();
                self.catalog_from_cache = false;
                self.catalog_stale = false;
            }
        }
    }

    fn has_update(&self, installation: &Installation, app_id: &AppId) -> bool {
        self.updates
            .keys()
            .any(|(inst, reference)| inst == installation && &reference.app_id == app_id)
    }

    fn update_for_app(
        &self,
        installation: &Installation,
        app_id: &AppId,
    ) -> Option<&Option<String>> {
        self.updates
            .iter()
            .find(|((inst, reference), _)| inst == installation && &reference.app_id == app_id)
            .map(|(_, version)| version)
    }

    fn update_all_lines(&self, installation: &Installation) -> Vec<String> {
        let mut lines: Vec<String> = self
            .updates
            .iter()
            .filter(|((inst, _), _)| inst == installation)
            .map(|((_, reference), version)| match version {
                Some(version) => format!("{reference} -> v{version}"),
                None => format!("{reference} -> update available"),
            })
            .collect();
        lines.sort();
        if lines.is_empty() {
            lines.push(
                "Flatpak will check all configured remotes for app and runtime updates.".to_owned(),
            );
        }
        lines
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
        for selected in &self.selection {
            match self
                .catalog
                .iter()
                .find(|app| {
                    app.app_id == selected.app_id
                        && app
                            .remote
                            .clone()
                            .unwrap_or_else(|| self.settings.remote.clone())
                            == selected.remote
                })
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
        if let Ok(text) = serde_json::to_string_pretty(&self.settings)
            && let Err(error) = atomic_write(
                &self.paths.config_dir.join("settings.json"),
                text.as_bytes(),
            )
        {
            tracing::warn!("Could not save settings: {error}");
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
                OpKind::Install | OpKind::Uninstall | OpKind::Update | OpKind::Preflight
            )
        })
    }

    fn remove_op(&mut self, op_id: u64) -> Option<ActiveOp> {
        self.active_ops.remove(&op_id)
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
                    OpKind::Install | OpKind::Uninstall | OpKind::Update | OpKind::Preflight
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
        let op_id = self.next_op();
        self.catalog_generation = self.catalog_generation.wrapping_add(1);
        let generation = self.catalog_generation;
        let installation = self.installation();
        let remote = self.effective_remote();
        self.active_ops.insert(
            op_id,
            ActiveOp {
                kind: OpKind::Refresh,
                installation: Some(installation.clone()),
            },
        );
        let _ = self.cmd_tx.send(WorkerCommand::RefreshCatalog {
            op_id,
            generation,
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
        let _ = self.cmd_tx.send(WorkerCommand::LoadAllInstalled);
    }

    fn request_preflight(&mut self) {
        if self.selection.is_empty() || self.transaction_busy() || self.preflight_running {
            return;
        }
        let mut grouped: BTreeMap<RemoteName, Vec<AppId>> = BTreeMap::new();
        for selected in &self.selection {
            grouped
                .entry(selected.remote.clone())
                .or_default()
                .push(selected.app_id.clone());
        }
        let total = self.selection.len();
        if total > fbi_flatpak::MAX_BATCH {
            self.error = Some(format!(
                "Too many apps selected ({total}). The limit is {} per batch.",
                fbi_flatpak::MAX_BATCH
            ));
            return;
        }
        let groups: Vec<(RemoteName, Vec<AppId>)> = grouped.into_iter().collect();
        let op_id = self.next_op();
        let installation = self.installation();
        self.preflight_running = true;
        self.preflight_progress = Some((0, total));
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
            groups,
        });
        self.status_message = "Running preflight checks...".to_owned();
    }

    /// Start installs from the reviewed plan only, one batch per remote. The
    /// installation and remotes captured at preflight time are used, never
    /// current UI state (R5).
    fn start_install_groups(
        &mut self,
        installation: Installation,
        groups: Vec<(RemoteName, Vec<AppId>)>,
    ) {
        let groups: Vec<(RemoteName, Vec<AppId>)> = groups
            .into_iter()
            .filter(|(_, ids)| !ids.is_empty())
            .collect();
        if groups.is_empty() || self.transaction_busy() {
            return;
        }
        let mut first = true;
        for (remote, ids) in groups {
            let op_id = self.next_op();
            if first {
                first = false;
                self.append_log(format!("── Install batch into {} ──", installation));
                self.show_log = true;
                self.error = None;
                self.status_message = "Installing...".to_owned();
            }
            self.append_log(format!(
                "── Install {} app(s) from remote {} ──",
                ids.len(),
                remote
            ));
            self.active_ops.insert(
                op_id,
                ActiveOp {
                    kind: OpKind::Install,
                    installation: Some(installation.clone()),
                },
            );
            let _ = self.cmd_tx.send(WorkerCommand::Install {
                op_id,
                installation: installation.clone(),
                remote,
                ids,
            });
        }
    }

    fn start_uninstall_group(&mut self, installation: Installation, refs: Vec<FullRef>) {
        if refs.is_empty() || self.transaction_busy() {
            return;
        }
        let op_id = self.next_op();
        self.append_log(format!(
            "── Uninstall {} ref(s) from {} (app data is kept) ──",
            refs.len(),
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
            refs,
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

    fn start_update_selected(&mut self, groups: Vec<(Installation, Vec<FullRef>)>) {
        if groups.is_empty() || self.transaction_busy() {
            return;
        }
        let mut first = true;
        for (installation, refs) in groups {
            if refs.is_empty() {
                continue;
            }
            let op_id = self.next_op();
            if first {
                first = false;
                self.append_log(format!("── Update selected refs in {} ──", installation));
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
                refs,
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
        self.start_add_remote_with(installation, remote, url, None, None);
    }

    fn start_add_remote_with(
        &mut self,
        installation: Installation,
        remote: RemoteName,
        url: String,
        repo_text: Option<String>,
        gpg_key_file: Option<PathBuf>,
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
            repo_text,
            gpg_key_file,
        });
        self.repo_info = None;
        self.remote_gpg_key = None;
        self.status_message = "Adding remote...".to_owned();
    }

    fn start_set_remote_url(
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
                kind: OpKind::RemoteModify,
                installation: Some(installation.clone()),
            },
        );
        let _ = self.cmd_tx.send(WorkerCommand::SetRemoteUrl {
            op_id,
            installation,
            remote,
            url,
        });
        self.status_message = "Updating remote URL...".to_owned();
    }

    fn start_set_remote_enabled(
        &mut self,
        installation: Installation,
        remote: RemoteName,
        enabled: bool,
    ) {
        if self.maintenance_busy() {
            return;
        }
        self.error = None;
        let op_id = self.next_op();
        self.active_ops.insert(
            op_id,
            ActiveOp {
                kind: OpKind::RemoteModify,
                installation: Some(installation.clone()),
            },
        );
        let _ = self.cmd_tx.send(WorkerCommand::SetRemoteEnabled {
            op_id,
            installation,
            remote,
            enabled,
        });
        self.status_message = if enabled {
            "Enabling remote...".to_owned()
        } else {
            "Disabling remote...".to_owned()
        };
    }

    fn inspect_flatpakrepo(&mut self, source: RepoSource) {
        if self.maintenance_busy() {
            return;
        }
        self.error = None;
        self.repo_info = None;
        let request_id = self.next_repo_request;
        self.next_repo_request = self.next_repo_request.wrapping_add(1);
        self.pending_repo_request = Some(request_id);
        let _ = self
            .cmd_tx
            .send(WorkerCommand::InspectRepo { request_id, source });
        self.status_message = "Reading .flatpakrepo file...".to_owned();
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
        let remote = self.settings.remote.clone();
        self.start_update_appstream_for(remote);
    }

    fn start_update_appstream_for(&mut self, remote: RemoteName) {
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
            remote,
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
        let apps: Vec<SelectedApp> = self.selection.iter().cloned().collect();
        match save_selection(&path, &apps, &self.settings.remote) {
            Ok(()) => {
                self.status_message = format!("Saved {} app(s) to {}.", apps.len(), path.display());
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn load_selection_dialog(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Load selection")
            .add_filter("Selection files", &["txt", "json", "flatpakref"])
            .pick_file()
        else {
            return;
        };
        let is_flatpakref = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("flatpakref"));
        if is_flatpakref {
            match fs::metadata(&path) {
                Ok(meta) if meta.len() as usize > fbi_flatpak::MAX_FLATPAKREF_BYTES => {
                    self.error = Some("The .flatpakref file is too large.".to_owned());
                }
                Ok(_) => match fs::read_to_string(&path) {
                    Ok(text) => match fbi_flatpak::parse_flatpakref(&text) {
                        Ok(info) => {
                            self.pending_flatpakref = Some(info);
                            self.status_message =
                                "Review the .flatpakref before adding it.".to_owned();
                        }
                        Err(error) => {
                            self.error = Some(format!("Invalid .flatpakref file: {error}"));
                        }
                    },
                    Err(error) => {
                        self.error = Some(format!("Could not read the .flatpakref: {error}"));
                    }
                },
                Err(error) => {
                    self.error = Some(format!("Could not read the .flatpakref: {error}"));
                }
            }
            return;
        }
        match load_selection(&path, &self.settings.remote) {
            Ok(loaded) => {
                let count = loaded.apps.len();
                for app in loaded.apps {
                    self.selection.insert(app);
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
            WorkerEvent::RepoInspected { request_id, result } => {
                if self.pending_repo_request != Some(request_id) {
                    return;
                }
                self.pending_repo_request = None;
                match result {
                    Ok(inspection) => {
                        self.status_message =
                            "Repository file read. Review it and add it.".to_owned();
                        self.repo_info = Some(inspection);
                    }
                    Err(message) => {
                        self.error = Some(format!("Could not read the .flatpakrepo: {message}"));
                    }
                }
            }
            WorkerEvent::Catalog {
                op_id,
                generation,
                installation,
                remote,
                apps,
            } => {
                self.remove_op(op_id);
                // T11: drop stale responses from an earlier remote/scope.
                if generation != self.catalog_generation
                    || installation != self.installation()
                    || remote != self.effective_remote()
                {
                    return;
                }
                self.remote_repair_needed = false;
                self.catalog = apps;
                self.catalog_revision = self.catalog_revision.wrapping_add(1);
                self.catalog_from_cache = false;
                self.catalog_stale = false;
                self.refresh_appstream_dir();
                self.status_message = format!("Catalog loaded: {} apps.", self.catalog.len());
            }
            WorkerEvent::CatalogFailed {
                op_id,
                generation,
                installation,
                remote,
                message,
                hint,
                repairable,
            } => {
                self.remove_op(op_id);
                if generation != self.catalog_generation
                    || installation != self.installation()
                    || remote != self.effective_remote()
                {
                    return;
                }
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
                self.selected_installed.retain(|(installation, reference)| {
                    installed.iter().any(|row| {
                        &row.installation == installation
                            && FullRef::from_installed(row).ok().as_ref() == Some(reference)
                    })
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
                    .map(|row| ((row.installation, row.reference), row.version))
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
            WorkerEvent::PreflightProgress { op_id, done, total } => {
                let active = self
                    .active_ops
                    .get(&op_id)
                    .is_some_and(|op| op.kind == OpKind::Preflight);
                if active {
                    self.preflight_progress = Some((done, total));
                    self.status_message = format!("Checking app {done} of {total}...");
                }
            }
            WorkerEvent::Preflight {
                op_id,
                installation,
                groups,
                result,
            } => {
                self.remove_op(op_id);
                self.preflight_running = false;
                self.preflight_progress = None;
                match result {
                    Ok(report) => {
                        let actionable: HashSet<AppId> = report
                            .actionable_apps()
                            .iter()
                            .map(|app| app.app_id.clone())
                            .collect();
                        let install_groups: Vec<(RemoteName, Vec<AppId>)> = groups
                            .into_iter()
                            .map(|(remote, ids)| {
                                (
                                    remote,
                                    ids.into_iter()
                                        .filter(|id| actionable.contains(id))
                                        .collect::<Vec<_>>(),
                                )
                            })
                            .filter(|(_, ids)| !ids.is_empty())
                            .collect();
                        self.status_message = "Preflight complete. Review the report.".to_owned();
                        self.preflight_modal = Some(PreflightModal {
                            installation,
                            groups: install_groups,
                            report,
                            critical_ack: HashSet::new(),
                        });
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
                    self.status_message =
                        "Operation cancelled. Some items may have completed.".to_owned();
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

    fn visible_indices(&mut self, installed_ids: &HashSet<AppId>) -> Vec<usize> {
        let mut installed_ids_sorted: Vec<&str> =
            installed_ids.iter().map(|id| id.as_str()).collect();
        installed_ids_sorted.sort_unstable();
        let mut installed_hash = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(&installed_ids_sorted, &mut installed_hash);
        let key = VisibleKey {
            query: self.query.clone(),
            category: self.category_filter.clone(),
            status: self.status_filter,
            remote: self.settings.remote.clone(),
            all_remotes: self.settings.catalog_all_remotes,
            generation: self.catalog_generation,
            revision: self.catalog_revision,
            installed_hash: std::hash::Hasher::finish(&installed_hash),
            updates_len: self.updates.len(),
            sort: self.catalog_sort,
            selection: self.selection.clone(),
        };
        if self.visible_key.as_ref() == Some(&key) {
            return self.visible_cache.clone();
        }
        let mut indices: Vec<usize> = self
            .catalog
            .iter()
            .enumerate()
            .filter(|(_, app)| match self.status_filter {
                StatusFilter::All => true,
                StatusFilter::Installed => installed_ids.contains(&app.app_id),
                StatusFilter::NotInstalled => !installed_ids.contains(&app.app_id),
                StatusFilter::Selected => self.selection.contains(&SelectedApp::new(
                    app.remote
                        .clone()
                        .unwrap_or_else(|| self.settings.remote.clone()),
                    app.app_id.clone(),
                )),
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
                        let has_update = self.has_update(&installation, &app.app_id);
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
        self.visible_key = Some(key);
        self.visible_cache = indices.clone();
        indices
    }

    fn apply_theme(&mut self, ctx: &egui::Context) {
        let dark = match self.settings.theme {
            ThemePref::System => {
                // G6: poll the desktop theme so live changes are followed.
                if self.last_theme_check.elapsed() >= Duration::from_secs(3) {
                    self.last_theme_check = Instant::now();
                    self.system_dark = matches!(dark_light::detect(), Ok(dark_light::Mode::Dark));
                }
                ctx.request_repaint_after(Duration::from_secs(3));
                self.system_dark
            }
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

    fn dialog_open(&self) -> bool {
        self.preflight_modal.is_some()
            || self.confirm_modal.is_some()
            || self.pending_open_url.is_some()
            || self.close_confirm
            || self.pending_flatpakref.is_some()
            || self.show_help
            || self.show_shortcuts
            || self.show_options
            || self.show_about
            || self.screenshot_viewer.is_some()
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let (f5, ctrl_a, ctrl_f, ctrl_d, ctrl_enter, ctrl_k, f1, esc, space) = ctx.input(|i| {
            let ctrl = i.modifiers.command || i.modifiers.ctrl;
            (
                i.key_pressed(egui::Key::F5),
                ctrl && i.key_pressed(egui::Key::A),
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
        // G2: Ctrl+A selects visible apps when no text field has focus.
        if ctrl_a && self.tab == Tab::Catalog && ctx.memory(|m| m.focused().is_none()) {
            let installed_ids: HashSet<AppId> = self
                .installed
                .iter()
                .map(|row| row.app_id.clone())
                .collect();
            let visible = self.visible_indices(&installed_ids);
            for index in visible {
                if let Some(app) = self.catalog.get(index) {
                    let key = self.selection_key(app);
                    self.selection.insert(key);
                }
            }
        }
        if ctrl_d {
            if self.tab == Tab::Catalog {
                // G3: keep a one-step undo snapshot.
                self.last_cleared_selection = self.selection.iter().cloned().collect();
                self.selection.clear();
                if !self.last_cleared_selection.is_empty() {
                    self.status_message =
                        "Selection cleared. Use Undo in the sidebar to restore it.".to_owned();
                }
            } else {
                self.selected_installed.clear();
            }
        }
        if ctrl_enter && !self.dialog_open() {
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
            && let Some(key) = self
                .catalog
                .iter()
                .find(|app| app.app_id == app_id)
                .map(|app| self.selection_key(app))
            && !self.selection.remove(&key)
        {
            self.selection.insert(key);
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
                        .on_hover_text("Update every installed app and runtime in the selected scope")
                        .clicked()
                    {
                        let installation = self.installation();
                        let mut lines = vec![format!(
                            "Update all installed apps and runtimes in the {installation} installation?"
                        )];
                        lines.extend(self.update_all_lines(&installation));
                        self.confirm_modal = Some(ConfirmState {
                            kind: ConfirmKind::UpdateAll { installation },
                            lines,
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
            .resizable(true)
            .default_size(232.0)
            .show(ui, |ui| {
                ui.add_space(6.0);
                let selectors_enabled = !self.preflight_running;
                ui.add_enabled_ui(selectors_enabled, |ui| {
                    ui.horizontal(|ui| {
                        let previous_scope = self.settings.scope;
                        egui::ComboBox::new("scope_select", "Scope")
                            .selected_text(match self.settings.scope {
                                Scope::User => "User (no password)",
                                Scope::System => "System (may ask password)",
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
                                    "System (may ask password)",
                                );
                            })
                            .response
                            .on_hover_text(
                                "User scope installs for your account and needs no password. \
                                 System scope installs for all users and may ask for an \
                                 administrator password.",
                            );
                        if self.settings.scope != previous_scope {
                            self.save_settings();
                            self.refresh_appstream_dir();
                            self.load_catalog_cache_for_current();
                            self.refresh_catalog();
                            self.refresh_installed();
                            self.refresh_remotes();
                        }
                    });
                    ui.horizontal(|ui| {
                        let previous_remote = self.settings.remote.clone();
                        let mut remote_choices: Vec<RemoteName> = self
                            .remotes
                            .iter()
                            .map(|remote| remote.name.clone())
                            .collect();
                        if !remote_choices.contains(&previous_remote) {
                            remote_choices.insert(0, previous_remote.clone());
                        }
                        egui::ComboBox::new("remote_select", "Remote")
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
                            if !self.selection.is_empty() {
                                self.selection.clear();
                                self.status_message =
                                    "Selection cleared because the remote changed.".to_owned();
                            }
                            self.refresh_appstream_dir();
                            self.load_catalog_cache_for_current();
                            self.refresh_catalog();
                            self.refresh_installed();
                        }
                    });
                    ui.horizontal(|ui| {
                        let previous_all = self.settings.catalog_all_remotes;
                        ui.checkbox(&mut self.settings.catalog_all_remotes, "All remotes")
                            .on_hover_text(
                                "Load the catalog from every configured remote. Apps are \
                                 installed in one batch per remote.",
                            );
                        if self.settings.catalog_all_remotes != previous_all {
                            self.save_settings();
                            if !self.selection.is_empty() {
                                self.last_cleared_selection =
                                    self.selection.iter().cloned().collect();
                                self.selection.clear();
                                self.status_message = "Selection cleared because the catalog \
                                 scope changed."
                                    .to_owned();
                            }
                            self.refresh_appstream_dir();
                            self.load_catalog_cache_for_current();
                            self.refresh_catalog();
                            self.refresh_installed();
                        }
                    });
                });
                ui.separator();

                ui.add(
                    egui::TextEdit::singleline(&mut self.query)
                        .id(egui::Id::unique("search"))
                        .hint_text("Search apps (Ctrl+F)")
                        .desired_width(f32::INFINITY),
                );
                ui.horizontal(|ui| {
                    egui::ComboBox::new("status_select", "Status")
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
                    let cats = categories(&self.catalog);
                    egui::ComboBox::new("category_select", "Category")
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
                        let mut add: Vec<SelectedApp> = Vec::new();
                        let mut seen: BTreeSet<SelectedApp> = self.selection.clone();
                        for index in visible {
                            if let Some(app) = self.catalog.get(*index) {
                                let key = self.selection_key(app);
                                if seen.insert(key.clone()) {
                                    add.push(key);
                                }
                            }
                        }
                        let total = self.selection.len() + add.len();
                        if total > LARGE_SELECTION_THRESHOLD {
                            // G3: confirm large selections before changing the batch.
                            self.confirm_modal = Some(ConfirmState {
                                kind: ConfirmKind::SelectMany { add },
                                lines: vec![
                                    format!("Add {total} app(s) to the selection?"),
                                    format!(
                                        "A batch larger than {} app(s) cannot be installed \
                                         in one Flatpak transaction; use smaller batches.",
                                        fbi_flatpak::MAX_BATCH
                                    ),
                                    "You can review and remove apps in Selection.".to_owned(),
                                ],
                            });
                        } else {
                            for key in add {
                                self.selection.insert(key);
                            }
                        }
                    }
                    if ui.button("Clear").on_hover_text("Ctrl+D").clicked() {
                        self.last_cleared_selection = self.selection.iter().cloned().collect();
                        self.selection.clear();
                    }
                    if !self.last_cleared_selection.is_empty() && ui.button("Undo").clicked() {
                        for app in self.last_cleared_selection.drain(..) {
                            self.selection.insert(app);
                        }
                    }
                });
                if ui
                    .button(format!("Selection ({})...", self.selection.len()))
                    .clicked()
                {
                    self.selection_drawer = true;
                }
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
            let dark = ui.visuals().dark_mode;
            if let Some(info) = self.update_available.clone() {
                let mut open_url = false;
                let mut copy_url = false;
                let mut dismiss = false;
                egui::Frame::new()
                    .fill(if dark {
                        egui::Color32::from_rgb(24, 68, 120)
                    } else {
                        egui::Color32::from_rgb(210, 228, 248)
                    })
                    .inner_margin(8.0)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Update available: v{} (you have v{}).",
                                    info.latest, info.current
                                ))
                                .color(if dark {
                                    egui::Color32::WHITE
                                } else {
                                    egui::Color32::from_rgb(10, 40, 80)
                                })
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
                if open_url {
                    self.pending_open_url = Some(PendingOpen {
                        url: info.url.clone(),
                        label: "release",
                    });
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
                    .fill(if dark {
                        egui::Color32::from_rgb(90, 30, 30)
                    } else {
                        egui::Color32::from_rgb(252, 222, 222)
                    })
                    .inner_margin(8.0)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(error).color(if dark {
                                egui::Color32::WHITE
                            } else {
                                egui::Color32::from_rgb(110, 10, 20)
                            }));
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
                            "Repair the '{}' remote in the {} installation?",
                            self.settings.remote,
                            self.installation()
                        ),
                        "The app first retries the AppStream refresh. If that fails and the \
                         remote is a built-in remote with its standard URL, the app downloads \
                         its signing key over HTTPS and updates the remote in place. The remote \
                         is never removed first. Custom remotes are left unchanged and get \
                         manual steps."
                            .to_owned(),
                        "Installed apps stay. System scope may ask for an administrator password."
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
                             System scope may ask for an administrator password.",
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
        let installation = self.installation();
        let updated_apps: HashSet<AppId> = self
            .updates
            .keys()
            .filter(|(inst, _)| inst == &installation)
            .map(|(_, reference)| reference.app_id.clone())
            .collect();
        let mut icon_cache = std::mem::take(&mut self.icon_cache);
        let ctx = ui.ctx().clone();
        let fallback_remote = self.settings.remote.clone();
        TableBuilder::new(ui)
            .striped(true)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::exact(30.0))
            .column(Column::initial(180.0).at_least(120.0).clip(true))
            .column(Column::initial(100.0).at_least(80.0).clip(true))
            .column(Column::initial(170.0).at_least(110.0).clip(true))
            .column(Column::remainder().at_least(120.0).clip(true))
            .column(Column::exact(80.0))
            .column(Column::exact(110.0))
            .column(Column::exact(92.0))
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
                header.col(|ui| {
                    ui.label("Remote");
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
                    let key = SelectedApp::new(
                        app.remote
                            .clone()
                            .unwrap_or_else(|| fallback_remote.clone()),
                        app.app_id.clone(),
                    );
                    row.col(|ui| {
                        let mut checked = selection.contains(&key);
                        let response = ui
                            .checkbox(&mut checked, "")
                            .on_hover_text(format!("Select {}", app.app_id));
                        response.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::Role::CheckBox,
                                true,
                                checked,
                                format!("Select {}", app.name),
                            )
                        });
                        if response.changed() {
                            if checked {
                                selection.insert(key.clone());
                            } else {
                                selection.remove(&key);
                            }
                        }
                    });
                    row.col(|ui| {
                        ui.horizontal(|ui| {
                            let mut shown = false;
                            if let Some(icon_rel) = &app.icon
                                && let Some(dir) = &icon_dir
                                && let Some(texture) =
                                    load_icon_texture(&ctx, &mut icon_cache, dir, icon_rel)
                            {
                                ui.add(egui::Image::new((texture.id(), egui::vec2(18.0, 18.0))));
                                shown = true;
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
                            if updated_apps.contains(&app.app_id) {
                                "Installed (update)"
                            } else {
                                "Installed"
                            }
                        } else {
                            "Available"
                        };
                        ui.label(label);
                    });
                    row.col(|ui| {
                        ui.label(app.remote.as_ref().unwrap_or(&fallback_remote).as_str());
                    });
                });
            });
        self.selection = selection;
        self.detail_app = detail;
        self.catalog_sort = sort;
        self.icon_cache = icon_cache;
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
            let selected_updates: Vec<(Installation, FullRef)> = self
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
                .on_hover_text("Update only the selected refs that have an update")
                .clicked()
            {
                let mut groups: BTreeMap<Installation, Vec<FullRef>> = BTreeMap::new();
                let mut lines = Vec::new();
                for (installation, reference) in &selected_updates {
                    groups
                        .entry(installation.clone())
                        .or_default()
                        .push(reference.clone());
                    let version = self
                        .updates
                        .get(&(installation.clone(), reference.clone()))
                        .and_then(|value| value.clone());
                    let reference_text = reference.to_ref_string();
                    lines.push(match version {
                        Some(version) => {
                            format!("{reference_text} ({installation}) -> v{version}")
                        }
                        None => format!("{reference_text} ({installation}) -> update available"),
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
                let mut groups: BTreeMap<Installation, Vec<FullRef>> = BTreeMap::new();
                let mut lines = Vec::new();
                let mut removes_runtime_or_extension = false;
                for (installation, reference) in &self.selected_installed {
                    groups
                        .entry(installation.clone())
                        .or_default()
                        .push(reference.clone());
                    lines.push(format!("{}  ({installation})", reference.to_ref_string()));
                    if reference.kind == RefKind::Runtime
                        || is_extension_id(reference.app_id.as_str())
                    {
                        removes_runtime_or_extension = true;
                    }
                }
                if removes_runtime_or_extension {
                    lines.push(
                        "Warning: this selection includes runtimes or extensions. Apps that \
                         need them may stop working or lose translations or debug information."
                            .to_owned(),
                    );
                }
                lines
                    .push("App data is kept. Uninstall removes only the selected refs.".to_owned());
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
                        let key = FullRef::from_installed(row)
                            .ok()
                            .map(|reference| (row.installation.clone(), reference));
                        match key.as_ref().and_then(|key| updates.get(key)) {
                            Some(Some(version)) => format!("0{version}"),
                            Some(None) => "1".to_owned(),
                            None => "2".to_owned(),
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
        let mut icon_cache = std::mem::take(&mut self.icon_cache);
        let ctx = ui.ctx().clone();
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
                    let key = FullRef::from_installed(entry)
                        .ok()
                        .map(|reference| (entry.installation.clone(), reference));
                    row.col(|ui| {
                        if let Some(key) = &key {
                            let mut checked = selected.contains(key);
                            let response = ui
                                .checkbox(&mut checked, "")
                                .on_hover_text(format!("Select {}", entry.app_id.as_str()));
                            response.widget_info(|| {
                                egui::WidgetInfo::selected(
                                    egui::Role::CheckBox,
                                    true,
                                    checked,
                                    format!("Select {}", entry.app_id.as_str()),
                                )
                            });
                            if response.changed() {
                                if checked {
                                    selected.insert(key.clone());
                                } else {
                                    selected.remove(key);
                                }
                            }
                        } else {
                            ui.add_enabled(false, egui::Checkbox::without_text(&mut false));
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
                                && let Some(texture) =
                                    load_icon_texture(&ctx, &mut icon_cache, dir, icon_rel)
                            {
                                ui.add(egui::Image::new((texture.id(), egui::vec2(18.0, 18.0))));
                                shown = true;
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
                        if let Some(key) = &key
                            && let Some(update) = updates.get(key)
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
        self.icon_cache = icon_cache;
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
        let mut viewer: Option<ScreenshotViewer> = None;
        egui::Panel::right("detail_panel")
            .resizable(true)
            .default_size(280.0)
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
                            && let Some(update) = self.update_for_app(&installation, &app.app_id)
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
                        if let Some(homepage) = &app.homepage {
                            ui.label(format!("Website: {homepage}"));
                            if ui
                                .button("Open website")
                                .on_hover_text("Show the full URL before opening")
                                .clicked()
                            {
                                self.pending_open_url = Some(PendingOpen {
                                    url: homepage.clone(),
                                    label: "website",
                                });
                            }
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
                                if let Some(ScreenshotState::Ready { texture, size }) =
                                    self.screenshot_cache.get(&app.screenshots[index])
                                {
                                    let width = size[0].max(1) as f32;
                                    let scale = (110.0 / width).min(1.0);
                                    ui.add(
                                        egui::Image::new((
                                            texture.id(),
                                            egui::vec2(
                                                width * scale,
                                                size[1].max(1) as f32 * scale,
                                            ),
                                        ))
                                        .sense(egui::Sense::hover()),
                                    );
                                }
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
                        let selected = self.selection.contains(&SelectedApp::new(
                            app.remote
                                .clone()
                                .unwrap_or_else(|| self.settings.remote.clone()),
                            app.app_id.clone(),
                        ));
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
        if toggle {
            let remote = self
                .catalog
                .iter()
                .find(|app| app.app_id == app_id)
                .and_then(|app| app.remote.clone())
                .unwrap_or_else(|| self.settings.remote.clone());
            let key = SelectedApp::new(remote, app_id);
            if !self.selection.remove(&key) {
                self.selection.insert(key);
            }
        }
    }

    fn ensure_screenshot(&mut self, ctx: &egui::Context, url: &str) {
        if !self.screenshot_cache.contains_key(url) {
            if !url.starts_with("https://") {
                self.screenshot_cache.insert(
                    url.to_owned(),
                    ScreenshotState::Failed("Only HTTPS image links are allowed.".to_owned()),
                );
                return;
            }
            let texture_limit = ctx.input(|i| i.max_texture_side) as u32;
            let max_side = if texture_limit == 0 {
                MAX_SCREENSHOT_TEXTURE_SIDE
            } else {
                texture_limit.min(MAX_SCREENSHOT_TEXTURE_SIDE)
            };
            let (tx, rx) = std::sync::mpsc::channel();
            self.screenshot_cache
                .insert(url.to_owned(), ScreenshotState::Loading(rx));
            self.screenshot_order.push_back(url.to_owned());
            while self.screenshot_order.len() > SCREENSHOT_CACHE_CAPACITY {
                if let Some(oldest) = self.screenshot_order.pop_front() {
                    self.screenshot_cache.remove(&oldest);
                } else {
                    break;
                }
            }
            let url_owned = url.to_owned();
            std::thread::spawn(move || {
                let _ = tx.send(fetch_and_decode_screenshot(&url_owned, max_side));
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
                Ok(decoded) => {
                    let color = egui::ColorImage::from_rgba_unmultiplied(
                        [decoded.width, decoded.height],
                        &decoded.rgba,
                    );
                    let texture = ctx.load_texture(
                        format!("screenshot:{url}"),
                        color,
                        egui::TextureOptions::LINEAR,
                    );
                    ScreenshotState::Ready {
                        texture,
                        size: [decoded.width, decoded.height],
                    }
                }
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
        let host = url_host(&url);
        let remote_host = self.remote_host();
        let images_allowed = self.settings.load_remote_images;
        let host_trusted = host.is_some()
            && (host == remote_host
                || host
                    .as_ref()
                    .is_some_and(|host| self.image_hosts_allowed.contains(host)));
        let mut allow_host: Option<String> = None;
        if images_allowed && url.starts_with("https://") && host_trusted {
            self.ensure_screenshot(ctx, &url);
        }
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
                // N2: images are opt-in and the host is confirmed before the
                // first download from a host other than the remote's host.
                if !images_allowed {
                    ui.label(
                        "Internet images are turned off. Turn on \"Load images from the \
                         internet\" in Options to view screenshots in the app.",
                    );
                } else if !url.starts_with("https://") {
                    ui.label("This screenshot link does not use HTTPS, so it is not loaded.");
                } else if !host_trusted {
                    let shown_host = host.clone().unwrap_or_else(|| "an unknown host".to_owned());
                    ui.label(format!(
                        "This screenshot is loaded from another host: {shown_host}"
                    ));
                    if ui.button(format!("Load image from {shown_host}")).clicked() {
                        allow_host = host.clone();
                    }
                } else {
                    ui.label("Screenshot URL:");
                    ui.add(egui::Label::new(egui::RichText::new(&url).monospace()).wrap());
                }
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
        if let Some(host) = allow_host {
            self.image_hosts_allowed.insert(host);
        }
        if let Some(url) = open_url {
            self.pending_open_url = Some(PendingOpen {
                url,
                label: "screenshot",
            });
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
                if let Some(bin) = &self.flatpak_bin_override {
                    ui.separator();
                    ui.label(format!("Flatpak executable (FBI_FLATPAK_BIN): {bin}"));
                }
            });
        if let Some(url) = copy_url {
            ctx.copy_text(url.to_owned());
            self.status_message = format!("Copied {url}");
        }
        self.show_about = open;
        if let Some(url) = open_url {
            self.pending_open_url = Some(PendingOpen {
                url: url.to_owned(),
                label: "link",
            });
        }
    }

    fn remote_host(&self) -> Option<String> {
        let remote = &self.settings.remote;
        let url = self
            .remotes
            .iter()
            .find(|summary| &summary.name == remote)
            .and_then(|summary| summary.url.as_deref())?;
        url_host(url)
    }

    fn open_url_modal(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.pending_open_url.clone() else {
            return;
        };
        let mut open = false;
        let mut copy = false;
        let mut cancel = false;
        let response = egui::Modal::new(egui::Id::unique("open_url_modal")).show(ctx, |ui| {
            ui.set_max_width(560.0);
            ui.heading("Open external link");
            ui.label(format!("Open this {} link in the browser?", pending.label));
            ui.add(egui::Label::new(egui::RichText::new(&pending.url).monospace()).wrap());
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Open URL").clicked() {
                    open = true;
                }
                if ui.button("Copy URL").clicked() {
                    copy = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
        if response.should_close() {
            cancel = true;
        }
        if open {
            if open::that(&pending.url).is_err() {
                ctx.copy_text(pending.url.clone());
                self.status_message = "Could not open a browser. The link was copied.".to_owned();
            }
            self.pending_open_url = None;
        } else if copy {
            ctx.copy_text(pending.url.clone());
            self.status_message = "Link copied.".to_owned();
            self.pending_open_url = None;
        } else if cancel {
            self.pending_open_url = None;
        }
    }

    fn close_confirm_modal(&mut self, ctx: &egui::Context) {
        if !self.close_confirm {
            return;
        }
        let mut keep_waiting = false;
        let mut cancel_and_quit = false;
        let response = egui::Modal::new(egui::Id::unique("close_confirm_modal")).show(ctx, |ui| {
            ui.set_max_width(480.0);
            ui.heading("Flatpak operation in progress");
            ui.label(
                "A Flatpak operation is still running. Quit now to cancel it and wait for the \
                 process group to stop.",
            );
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Keep waiting").clicked() {
                    keep_waiting = true;
                }
                if ui.button("Cancel and quit").clicked() {
                    cancel_and_quit = true;
                }
            });
        });
        if keep_waiting || response.should_close() {
            self.close_confirm = false;
        }
        if cancel_and_quit {
            self.close_confirm = false;
            self.cancel_all();
            self.quit_after_cancel = Some(Instant::now());
        }
    }

    fn check_close(&mut self, ctx: &egui::Context) {
        if self.quit_after_cancel.is_some() {
            let active = self.transaction_busy() || !self.active_ops.is_empty();
            let expired = self
                .quit_after_cancel
                .is_some_and(|started| started.elapsed() >= QUIT_CANCEL_TIMEOUT);
            if active && !expired {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.request_repaint_after(Duration::from_millis(50));
            } else {
                self.quit_after_cancel = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }
        if ctx.input(|i| i.viewport().close_requested()) && self.transaction_busy() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_confirm = true;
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
        let mut save = false;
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
                        if ui.button("Save...").clicked() {
                            save = true;
                        }
                        if ui.button("Copy").clicked() {
                            copy = true;
                        }
                    });
                });
                ui.separator();
                let line_height = ui.text_style_height(&egui::TextStyle::Monospace);
                let log = &self.log;
                // G5: virtualize the log with show_rows so long logs stay cheap.
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show_rows(ui, line_height, log.len(), |ui, range| {
                        for index in range {
                            if let Some(line) = log.get(index) {
                                ui.monospace(truncate(line, 400));
                            }
                        }
                    });
            });
        if hide {
            self.show_log = false;
        }
        if clear {
            self.log.clear();
        }
        if save
            && let Some(path) = rfd::FileDialog::new()
                .set_file_name("flatpak-batch-installer.log")
                .save_file()
        {
            let text = self.log.iter().cloned().collect::<Vec<_>>().join("\n");
            match atomic_write(&path, text.as_bytes()) {
                Ok(()) => {
                    self.status_message = format!("Log saved to {}.", path.display());
                }
                Err(error) => {
                    self.error = Some(format!("Could not save the log: {error}"));
                }
            }
        }
        if copy {
            let text = self.log.iter().cloned().collect::<Vec<_>>().join("\n");
            ctx.copy_text(text);
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("status_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                let busy = !self.active_ops.is_empty() || self.preflight_running;
                if busy {
                    ui.spinner();
                }
                ui.label(truncate(&self.status_message, 160));
                if let Some((done, total)) = self.preflight_progress {
                    ui.label(format!("({done} of {total})"));
                }
                if busy {
                    if self.operation_started.is_none() {
                        self.operation_started = Some(Instant::now());
                    }
                    if let Some(started) = self.operation_started {
                        ui.label(format!("Elapsed: {}s", started.elapsed().as_secs()));
                        ui.ctx().request_repaint_after(Duration::from_millis(500));
                    }
                } else {
                    self.operation_started = None;
                }
                if let Some(error) = &self.error {
                    ui.colored_label(
                        severity_color(Severity::Blocker, ui.visuals().dark_mode),
                        truncate(error, 120),
                    );
                }
            });
        });
    }

    fn modals(&mut self, ctx: &egui::Context) {
        self.preflight_modal(ctx);
        self.confirm_modal(ctx);
        self.flatpakref_modal(ctx);
        self.selection_drawer_window(ctx);
        self.open_url_modal(ctx);
        self.close_confirm_modal(ctx);
        self.help_window(ctx);
        self.shortcuts_window(ctx);
        self.options_window(ctx);
        self.about_window(ctx);
        self.screenshot_window(ctx);
    }

    fn remote_matching_url(&self, url: Option<&str>) -> Option<RemoteName> {
        let url = url?.trim_end_matches('/');
        self.remotes
            .iter()
            .find(|remote| {
                remote
                    .url
                    .as_deref()
                    .is_some_and(|configured| configured.trim_end_matches('/') == url)
            })
            .map(|remote| remote.name.clone())
    }

    fn flatpakref_modal(&mut self, ctx: &egui::Context) {
        let Some(info) = self.pending_flatpakref.clone() else {
            return;
        };
        let mut add = false;
        let mut cancel = false;
        let response = egui::Modal::new(egui::Id::unique("flatpakref_modal")).show(ctx, |ui| {
            ui.set_max_width(560.0);
            ui.heading("Open .flatpakref");
            ui.label(format!(
                "App: {}",
                info.name.as_deref().unwrap_or("(missing Name)")
            ));
            if let Some(title) = &info.title {
                ui.label(format!("Title: {title}"));
            }
            ui.label(format!(
                "Repository URL: {}",
                info.url.as_deref().unwrap_or("(none)")
            ));
            if let Some(repo) = &info.runtime_repo {
                ui.label(format!("Runtime repo: {repo}"));
            }
            ui.label(if info.gpg_key_present {
                format!(
                    "GPG key: present, SHA-256 {}",
                    info.gpg_key_sha256.as_deref().unwrap_or("(unavailable)")
                )
            } else {
                "GPG key: none found".to_owned()
            });
            if info.is_runtime {
                ui.label("This file describes a runtime, not an app.");
            }
            ui.separator();
            ui.label(
                "The app is added to the selection under a configured remote. If its \
                 repository is not configured yet, add it first in Options -> Add from \
                 .flatpakrepo.",
            );
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        info.app_id.is_some() && !info.is_runtime,
                        egui::Button::new("Add to selection"),
                    )
                    .clicked()
                {
                    add = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
        if response.should_close() {
            cancel = true;
        }
        if add {
            if let Some(app_id) = info.app_id.clone() {
                let remote = self
                    .remote_matching_url(info.url.as_deref())
                    .unwrap_or_else(|| self.settings.remote.clone());
                self.selection
                    .insert(SelectedApp::new(remote.clone(), app_id.clone()));
                self.status_message =
                    format!("Added {app_id} from .flatpakref under remote {remote}.");
            }
            self.pending_flatpakref = None;
        } else if cancel {
            self.pending_flatpakref = None;
        }
    }

    fn selection_drawer_window(&mut self, ctx: &egui::Context) {
        if !self.selection_drawer {
            return;
        }
        let mut open = true;
        let mut close_clicked = false;
        let mut remove: Option<SelectedApp> = None;
        let fallback_remote = self.settings.remote.clone();
        let selected_entries: Vec<SelectedApp> = self.selection.iter().cloned().collect();
        let rows: Vec<(SelectedApp, String, bool)> = selected_entries
            .iter()
            .map(|selected| {
                match self.catalog.iter().find(|app| {
                    app.app_id == selected.app_id
                        && app
                            .remote
                            .clone()
                            .unwrap_or_else(|| fallback_remote.clone())
                            == selected.remote
                }) {
                    Some(app) => (selected.clone(), app.name.clone(), false),
                    None => (
                        selected.clone(),
                        "(not in the current catalog)".to_owned(),
                        true,
                    ),
                }
            })
            .collect();
        let missing_count = rows.iter().filter(|(_, _, missing)| *missing).count();
        egui::Window::new(format!("Selection ({})", rows.len()))
            .id(egui::Id::unique("selection_drawer"))
            .open(&mut open)
            .resizable(true)
            .default_size([440.0, 420.0])
            .show(ctx, |ui| {
                ui.label(format!(
                    "{} selected · {} not in the current catalog",
                    rows.len(),
                    missing_count
                ));
                ui.separator();
                if rows.is_empty() {
                    ui.label("No apps selected.");
                }
                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .show(ui, |ui| {
                        for (selected, name, missing) in &rows {
                            ui.horizontal(|ui| {
                                ui.label(format!("{}  [{}]", selected.app_id, selected.remote));
                                if *missing {
                                    ui.colored_label(egui::Color32::from_rgb(235, 190, 80), name);
                                } else {
                                    ui.label(egui::RichText::new(name).weak().small());
                                }
                                if ui.small_button("Remove").clicked() {
                                    remove = Some(selected.clone());
                                }
                            });
                        }
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    if !self.last_cleared_selection.is_empty() && ui.button("Undo clear").clicked()
                    {
                        for app in self.last_cleared_selection.drain(..) {
                            self.selection.insert(app);
                        }
                    }
                    if ui.button("Close").clicked() {
                        close_clicked = true;
                    }
                });
            });
        if let Some(key) = remove {
            self.selection.remove(&key);
        }
        if !open || close_clicked {
            self.selection_drawer = false;
        }
    }

    fn preflight_modal(&mut self, ctx: &egui::Context) {
        let Some(mut modal) = self.preflight_modal.take() else {
            return;
        };
        let mut do_install = false;
        let mut do_save = false;
        let mut do_close = false;
        let mut do_copy_command = false;
        let installation = modal.installation.clone();
        let groups = modal.groups.clone();
        let remote_urls: Vec<(RemoteName, String)> = groups
            .iter()
            .filter_map(|(remote, _)| {
                self.remotes
                    .iter()
                    .find(|summary| &summary.name == remote)
                    .and_then(|summary| summary.url.clone())
                    .map(|url| (remote.clone(), url))
            })
            .collect();
        let remotes_label: Vec<String> = groups
            .iter()
            .map(|(remote, _)| remote.as_str().to_owned())
            .collect();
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
        let blocked_count = report.apps.iter().filter(|app| app.is_blocked()).count();
        let warning_count = report
            .global
            .iter()
            .filter(|f| f.severity == Severity::Warning)
            .count()
            + report
                .apps
                .iter()
                .flat_map(|app| app.findings.iter())
                .filter(|f| f.severity == Severity::Warning)
                .count();
        let critical_apps: Vec<AppId> = report
            .actionable_apps()
            .into_iter()
            .filter(|app| {
                app.permission_risks
                    .iter()
                    .any(|risk| risk.tier == fbi_core::RiskTier::Critical)
            })
            .map(|app| app.app_id.clone())
            .collect();
        let all_critical_acked = critical_apps
            .iter()
            .all(|id| modal.critical_ack.contains(id));
        // R7: equivalent typed command, built from the same argv builder.
        let command_preview = groups
            .iter()
            .map(|(remote, ids)| {
                fbi_flatpak::install_command_preview(&installation, remote, ids)
                    .unwrap_or_else(|error| format!("(command preview unavailable: {error})"))
            })
            .collect::<Vec<_>>()
            .join("\n");
        let response = egui::Modal::new(egui::Id::unique("preflight_modal")).show(ctx, |ui| {
            ui.set_max_width(760.0);
            ui.heading("Preflight review");
            ui.label(format!(
                "Installation: {} · Remote(s): {} · Apps: {}",
                installation,
                if remotes_label.is_empty() {
                    "(none)".to_owned()
                } else {
                    remotes_label.join(", ")
                },
                report.totals.app_count
            ));
            for (remote, url) in &remote_urls {
                ui.label(format!("Remote {remote} URL: {url}"));
            }
            ui.horizontal(|ui| {
                if ui.button("Copy equivalent command").clicked() {
                    do_copy_command = true;
                }
                ui.label(egui::RichText::new(&command_preview).monospace().small());
            });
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
            let dark = ui.visuals().dark_mode;
            for finding in &report.global {
                ui.colored_label(
                    severity_color(finding.severity, dark),
                    format!("[{}] {}", finding.severity.label(), finding.message),
                );
            }
            ui.separator();
            ui.label(format!(
                "Summary: {} app(s) · {blocked_count} blocked · {warning_count} warning(s) \
                 · {} with Critical permissions",
                report.apps.len(),
                critical_apps.len()
            ));
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .show(ui, |ui| {
                    for (section, priority, default_open) in [
                        ("Blocked", 4u8, true),
                        ("Critical permissions", 3, true),
                        ("Warnings and permissions", 2, true),
                        ("No findings", 1, false),
                    ] {
                        let section_apps: Vec<&fbi_core::AppPreflight> = report
                            .apps
                            .iter()
                            .filter(|app| app_section(app) == priority)
                            .collect();
                        if section_apps.is_empty() {
                            continue;
                        }
                        egui::CollapsingHeader::new(format!("{section} ({})", section_apps.len()))
                            .id_salt(format!("preflight_section_{priority}"))
                            .default_open(default_open)
                            .show(ui, |ui| {
                                for app in section_apps {
                                    render_preflight_app(ui, app, &mut modal.critical_ack);
                                }
                            });
                    }
                });
            ui.separator();
            ui.horizontal(|ui| {
                let can_install = !actionable.is_empty() && !global_blocked && all_critical_acked;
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
                    ui.label(if !all_critical_acked {
                        "Confirm the Critical permission notices first."
                    } else {
                        "Resolve blockers, or deselect blocked apps."
                    });
                }
            });
        });
        if response.should_close() {
            do_close = true;
        }
        if do_copy_command {
            ctx.copy_text(command_preview);
            self.status_message = "Equivalent command copied.".to_owned();
        }
        if do_install {
            self.start_install_groups(installation, groups);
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
                Ok(text) => match atomic_write(&path, text.as_bytes()) {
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
            ConfirmKind::AddRemote { insecure_http, .. } => {
                if *insecure_http {
                    "Confirm add remote (plain HTTP)"
                } else {
                    "Confirm add remote"
                }
            }
            ConfirmKind::SetRemoteUrl { insecure_http, .. } => {
                if *insecure_http {
                    "Confirm change remote URL (plain HTTP)"
                } else {
                    "Confirm change remote URL"
                }
            }
            ConfirmKind::RemoveRemote { .. } => "Confirm remove remote",
            ConfirmKind::RepairRemote { .. } => "Confirm repair remote",
            ConfirmKind::SelectMany { .. } => "Confirm large selection",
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
                ConfirmKind::SelectMany { add, .. } => {
                    for key in add {
                        self.selection.insert(key);
                    }
                }
                ConfirmKind::Uninstall { groups } => {
                    let mut first = true;
                    for (installation, refs) in groups {
                        if first {
                            self.start_uninstall_group(installation, refs);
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
                                refs,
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
                    insecure_http: _,
                    repo_text,
                    gpg_key_file,
                } => {
                    self.start_add_remote_with(installation, remote, url, repo_text, gpg_key_file);
                }
                ConfirmKind::SetRemoteUrl {
                    installation,
                    remote,
                    url,
                    insecure_http: _,
                } => {
                    self.start_set_remote_url(installation, remote, url);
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
                         The app refreshes the metadata and, for a built-in remote with its \
                         standard URL, updates the signing key in place. The remote is never \
                         removed first. Installed apps stay.",
                    );
                    ui.label("• Stale categories or sizes: refresh AppStream metadata.");
                    ui.label("• User scope needs no administrator password.");
                    ui.label(
                        "• System scope may ask for an administrator password (polkit) when needed.",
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
            .resizable(true)
            .default_width(580.0)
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
                ui.strong("Images");
                let previous_images = self.settings.load_remote_images;
                ui.checkbox(
                    &mut self.settings.load_remote_images,
                    "Load images from the internet in the screenshot viewer",
                );
                ui.label(
                    "Off by default. Screenshots are downloaded over HTTPS. The app asks before \
                     loading from a host other than the selected remote's host.",
                );
                if self.settings.load_remote_images != previous_images {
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
                });
                ui.separator();
                ui.strong("Remote presets");
                ui.horizontal_wrapped(|ui| {
                    let enabled = !self.maintenance_busy();
                    if ui
                        .add_enabled(enabled, egui::Button::new("Flathub"))
                        .on_hover_text(
                            "Add Flathub for the selected scope. User scope needs no password. \
                             System scope may ask for an administrator password.",
                        )
                        .clicked()
                    {
                        self.start_add_remote();
                    }
                    if ui
                        .add_enabled(enabled, egui::Button::new("Flathub Beta (unstable)"))
                        .clicked()
                        && let Ok(name) = RemoteName::parse("flathub-beta")
                    {
                        self.start_add_remote_custom(
                            self.installation(),
                            name,
                            "https://dl.flathub.org/beta-repo/flathub-beta.flatpakrepo"
                                .to_owned(),
                        );
                    }
                    if ui
                        .add_enabled(enabled, egui::Button::new("GNOME Nightly (unstable)"))
                        .clicked()
                        && let Ok(name) = RemoteName::parse("gnome-nightly")
                    {
                        self.start_add_remote_custom(
                            self.installation(),
                            name,
                            "https://sdk.gnome.org/gnome-nightly.flatpakrepo".to_owned(),
                        );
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
                        ui.group(|ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(remote.label());
                                if remote.disabled {
                                    ui.label(egui::RichText::new("disabled").weak());
                                }
                                if remote.no_gpg_verify() {
                                    ui.label("no-gpg-verify");
                                }
                                if remote.filtered() {
                                    ui.label("filtered");
                                }
                                if remote.has_subset() {
                                    ui.label(format!(
                                        "subset: {}",
                                        remote.subset.as_deref().unwrap_or("")
                                    ));
                                }
                                if let Some(priority) = &remote.priority {
                                    ui.label(egui::RichText::new(format!("priority {priority}")).weak().small());
                                }
                            });
                            if let Some(url) = &remote.url {
                                ui.label(egui::RichText::new(url).weak().small());
                            }
                            if let Some(homepage) = &remote.homepage {
                                ui.label(egui::RichText::new(homepage).weak().small());
                            }
                            ui.horizontal_wrapped(|ui| {
                                let busy = self.maintenance_busy();
                                if ui
                                    .add_enabled(
                                        !busy,
                                        egui::Button::new(if remote.disabled {
                                            "Enable"
                                        } else {
                                            "Disable"
                                        }),
                                    )
                                    .clicked()
                                {
                                    self.start_set_remote_enabled(
                                        self.installation(),
                                        remote.name.clone(),
                                        remote.disabled,
                                    );
                                }
                                if ui
                                    .add_enabled(!busy, egui::Button::new("Set URL..."))
                                    .clicked()
                                {
                                    self.remote_url_edit = Some((
                                        remote.name.clone(),
                                        remote.url.clone().unwrap_or_default(),
                                    ));
                                }
                                if ui
                                    .add_enabled(!busy, egui::Button::new("Refresh metadata"))
                                    .clicked()
                                {
                                    self.start_update_appstream_for(remote.name.clone());
                                }
                                if ui
                                    .add_enabled(!busy, egui::Button::new("Repair"))
                                    .clicked()
                                {
                                    self.start_repair_remote(
                                        self.installation(),
                                        remote.name.clone(),
                                    );
                                }
                                if ui
                                    .add_enabled(!busy, egui::Button::new("Remove"))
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
                            if let Some((edit_remote, edit_url)) = self.remote_url_edit.clone()
                                && edit_remote == remote.name
                            {
                                let mut text = edit_url;
                                let mut keep = true;
                                ui.horizontal_wrapped(|ui| {
                                    ui.label("New URL");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut text)
                                            .desired_width(260.0),
                                    );
                                    if ui
                                        .add_enabled(
                                            !self.maintenance_busy(),
                                            egui::Button::new("Save URL"),
                                        )
                                        .clicked()
                                    {
                                        match validate_remote_url(&text) {
                                            Ok(scheme) => {
                                                let url = text.trim().to_owned();
                                                let installation = self.installation();
                                                let mut lines = vec![format!(
                                                    "Change the URL of remote '{}' to {url}?",
                                                    remote.name
                                                )];
                                                let insecure_http =
                                                    scheme == RemoteUrlScheme::Http;
                                                if insecure_http {
                                                    lines.push(
                                                        "Warning: this remote URL uses plain \
                                                         HTTP. Flatpak repo metadata and app \
                                                         refs are not authenticated and can be \
                                                         changed on the network."
                                                            .to_owned(),
                                                    );
                                                }
                                                self.confirm_modal = Some(ConfirmState {
                                                    kind: ConfirmKind::SetRemoteUrl {
                                                        installation,
                                                        remote: remote.name.clone(),
                                                        url,
                                                        insecure_http,
                                                    },
                                                    lines,
                                                });
                                                keep = false;
                                            }
                                            Err(error) => self.error = Some(error),
                                        }
                                    }
                                    if ui.button("Cancel").clicked() {
                                        keep = false;
                                    }
                                });
                                if keep {
                                    self.remote_url_edit = Some((edit_remote, text));
                                } else if self
                                    .remote_url_edit
                                    .as_ref()
                                    .is_some_and(|(name, _)| name == &remote.name)
                                {
                                    self.remote_url_edit = None;
                                }
                            }
                        });
                    }
                }
                ui.separator();
                ui.strong("Add from .flatpakrepo");
                ui.label(
                    egui::RichText::new(
                        "Inspect a .flatpakrepo file or HTTPS URL first. The app shows \
                         the title, URL and GPG key SHA-256 before it adds the remote.",
                    )
                    .weak()
                    .small(),
                );
                ui.horizontal_wrapped(|ui| {
                    let busy = self.maintenance_busy();
                    ui.label("File URL");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.repo_url_input)
                            .hint_text("https://example.org/repo.flatpakrepo")
                            .desired_width(230.0),
                    );
                    if ui
                        .add_enabled(!busy, egui::Button::new("Inspect URL"))
                        .clicked()
                    {
                        let url = self.repo_url_input.trim().to_owned();
                        if url.is_empty() {
                            self.error = Some("Enter a .flatpakrepo URL.".to_owned());
                        } else if !url.starts_with("https://") {
                            self.error =
                                Some("Repository file URLs must use HTTPS.".to_owned());
                        } else {
                            self.inspect_flatpakrepo(RepoSource::Url(url));
                        }
                    }
                    if ui
                        .add_enabled(!busy, egui::Button::new("Choose file..."))
                        .clicked()
                        && let Some(path) = rfd::FileDialog::new()
                            .set_title("Choose .flatpakrepo file")
                            .add_filter("Flatpak repo file", &["flatpakrepo"])
                            .pick_file()
                    {
                        self.inspect_flatpakrepo(RepoSource::File(path));
                    }
                });
                if self.pending_repo_request.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Reading .flatpakrepo...");
                    });
                }
                if let Some(inspection) = self.repo_info.clone() {
                    ui.group(|ui| {
                        ui.label(format!("Source: {}", inspection.source_label));
                        ui.label(format!(
                            "Title: {}",
                            inspection.info.title.as_deref().unwrap_or("(none)")
                        ));
                        ui.label(format!(
                            "URL: {}",
                            inspection.info.url.as_deref().unwrap_or("(none)")
                        ));
                        if let Some(runtime) = &inspection.info.runtime {
                            ui.label(format!("Runtime: {runtime}"));
                        }
                        if inspection.info.gpg_key_present {
                            ui.label(format!(
                                "GPG key: present, SHA-256 {}",
                                inspection
                                    .info
                                    .gpg_key_sha256
                                    .as_deref()
                                    .unwrap_or("(unavailable)")
                            ));
                        } else {
                            ui.label("GPG key: none found");
                        }
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Remote name");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.new_remote_name)
                                    .desired_width(140.0),
                            );
                            if ui
                                .add_enabled(
                                    !self.maintenance_busy(),
                                    egui::Button::new("Add this repository..."),
                                )
                                .clicked()
                            {
                                match RemoteName::parse(self.new_remote_name.trim()) {
                                    Ok(name) => {
                                        let info = &inspection.info;
                                        let url = info
                                            .url
                                            .clone()
                                            .unwrap_or_else(|| inspection.source_label.clone());
                                        match validate_remote_url(&url) {
                                            Ok(scheme) => {
                                                let installation = self.installation();
                                                let insecure_http = scheme
                                                    == RemoteUrlScheme::Http
                                                    || url.starts_with("http://");
                                                let key_line = if info.gpg_key_present {
                                                    format!(
                                                        "present (SHA-256 {})",
                                                        info.gpg_key_sha256
                                                            .as_deref()
                                                            .unwrap_or("(unavailable)")
                                                    )
                                                } else {
                                                    "no GPGKey found".to_owned()
                                                };
                                                let mut lines = vec![
                                                    format!(
                                                        "Add the remote '{name}' from {} to the \
                                                         {installation} installation?",
                                                        inspection.source_label
                                                    ),
                                                    format!("Repository URL: {url}"),
                                                    format!("GPG key: {key_line}"),
                                                ];
                                                if !info.gpg_key_present {
                                                    lines.push(
                                                        "Warning: no GPGKey is in this file. \
                                                         Flatpak may refuse this remote."
                                                            .to_owned(),
                                                    );
                                                }
                                                if insecure_http {
                                                    lines.push(
                                                        "Warning: this repository URL uses \
                                                         plain HTTP. Flatpak repo metadata \
                                                         and app refs are not authenticated \
                                                         and can be changed on the network."
                                                            .to_owned(),
                                                    );
                                                }
                                                self.confirm_modal = Some(ConfirmState {
                                                    kind: ConfirmKind::AddRemote {
                                                        installation,
                                                        remote: name,
                                                        url,
                                                        insecure_http,
                                                        repo_text: Some(info.raw.clone()),
                                                        gpg_key_file: None,
                                                    },
                                                    lines,
                                                });
                                            }
                                            Err(error) => self.error = Some(error),
                                        }
                                    }
                                    Err(error) => {
                                        self.error = Some(format!(
                                            "Invalid remote name: {error}"
                                        ));
                                    }
                                }
                            }
                            if ui.button("Discard").clicked() {
                                self.repo_info = None;
                            }
                        });
                    });
                }
                ui.separator();
                ui.strong("Add custom remote");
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
                            egui::Button::new("Key file..."),
                        )
                        .on_hover_text(
                            "Required for a raw repository URL: a key file passed with \
                             --gpg-import.",
                        )
                        .clicked()
                        && let Some(path) = rfd::FileDialog::new()
                            .set_title("Choose GPG key file")
                            .pick_file()
                    {
                        self.remote_gpg_key = Some(path);
                    }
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
                            (Ok(name), Ok(scheme)) => {
                                let url = self.new_remote_url.trim().to_owned();
                                let is_repo_file = url
                                    .to_ascii_lowercase()
                                    .ends_with(".flatpakrepo");
                                let gpg_key_file = if is_repo_file {
                                    None
                                } else {
                                    self.remote_gpg_key.clone()
                                };
                                if !is_repo_file && gpg_key_file.is_none() {
                                    self.error = Some(
                                        "Raw repository URLs need a GPG key file. Choose a \
                                         key file with Key file... first."
                                            .to_owned(),
                                    );
                                } else {
                                    let installation = self.installation();
                                    let mut lines = vec![format!(
                                        "Add the remote '{name}' ({url}) to the {installation} installation?"
                                    )];
                                    let insecure_http = scheme == RemoteUrlScheme::Http;
                                    if insecure_http {
                                        lines.push(
                                            "Warning: this remote URL uses plain HTTP. Flatpak repo \
                                             metadata and app refs are not authenticated and can be \
                                             changed on the network. Use HTTPS unless you control the \
                                             network."
                                                .to_owned(),
                                        );
                                    }
                                    if let Some(key) = &gpg_key_file {
                                        lines.push(format!(
                                            "GPG key file: {}",
                                            key.display()
                                        ));
                                    }
                                    self.confirm_modal = Some(ConfirmState {
                                        kind: ConfirmKind::AddRemote {
                                            installation: installation.clone(),
                                            remote: name.clone(),
                                            url: url.clone(),
                                            insecure_http,
                                            repo_text: None,
                                            gpg_key_file,
                                        },
                                        lines,
                                    });
                                }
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
                if let Some(key) = self.remote_gpg_key.clone() {
                    ui.horizontal(|ui| {
                        ui.label(format!("Selected key file: {}", key.display()));
                        if ui.button("Clear key file").clicked() {
                            self.remote_gpg_key = None;
                        }
                    });
                }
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
        if let Some(url) = open_url {
            self.pending_open_url = Some(PendingOpen {
                url,
                label: "release",
            });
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
        self.check_close(&ctx);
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
        self.status_bar(ui);
        self.log_panel(ui);
        self.central(ui, &visible, &installed_ids);
        self.modals(&ctx);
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
        if sort.1 { " 🔼" } else { " 🔽" }
    } else {
        ""
    };
    if ui
        .selectable_label(active, format!("{title}{arrow}"))
        .on_hover_text(if active {
            if sort.1 {
                "Sorted ascending; click to sort descending"
            } else {
                "Sorted descending; click to sort ascending"
            }
        } else {
            "Click to sort this column"
        })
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

#[derive(PartialEq, Eq)]
struct VisibleKey {
    query: String,
    revision: u64,
    category: Option<String>,
    status: StatusFilter,
    remote: RemoteName,
    all_remotes: bool,
    generation: u64,
    installed_hash: u64,
    updates_len: usize,
    sort: (CatalogSort, bool),
    selection: BTreeSet<SelectedApp>,
}

fn severity_color(severity: Severity, dark: bool) -> egui::Color32 {
    if dark {
        match severity {
            Severity::Info => egui::Color32::from_rgb(160, 190, 230),
            Severity::Warning => egui::Color32::from_rgb(235, 200, 90),
            Severity::Blocker => egui::Color32::from_rgb(255, 120, 120),
        }
    } else {
        match severity {
            Severity::Info => egui::Color32::from_rgb(20, 75, 130),
            Severity::Warning => egui::Color32::from_rgb(125, 75, 0),
            Severity::Blocker => egui::Color32::from_rgb(170, 0, 30),
        }
    }
}

fn risk_color(tier: fbi_core::RiskTier, dark: bool) -> egui::Color32 {
    if dark {
        match tier {
            fbi_core::RiskTier::Critical => egui::Color32::from_rgb(255, 120, 120),
            fbi_core::RiskTier::High => egui::Color32::from_rgb(240, 160, 80),
            fbi_core::RiskTier::Medium => egui::Color32::from_rgb(230, 190, 70),
        }
    } else {
        match tier {
            fbi_core::RiskTier::Critical => egui::Color32::from_rgb(170, 0, 30),
            fbi_core::RiskTier::High => egui::Color32::from_rgb(140, 70, 0),
            fbi_core::RiskTier::Medium => egui::Color32::from_rgb(120, 90, 0),
        }
    }
}

fn app_section(app: &fbi_core::AppPreflight) -> u8 {
    if app.is_blocked() {
        4
    } else if app
        .permission_risks
        .iter()
        .any(|risk| risk.tier == fbi_core::RiskTier::Critical)
    {
        3
    } else if !app.findings.is_empty() || !app.permission_risks.is_empty() {
        2
    } else {
        1
    }
}

fn render_preflight_app(
    ui: &mut egui::Ui,
    app: &fbi_core::AppPreflight,
    critical_ack: &mut HashSet<AppId>,
) {
    let dark = ui.visuals().dark_mode;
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
                        egui::RichText::new(format!("⚠ [{}] {}", risk.tier.label(), risk.token))
                            .color(risk_color(risk.tier, dark)),
                    )
                    .on_hover_text(&risk.explanation);
                }
            });
        }
        for finding in &app.findings {
            ui.colored_label(
                severity_color(finding.severity, dark),
                format!("[{}] {}", finding.severity.label(), finding.message),
            );
        }
        if app.is_blocked() {
            ui.colored_label(
                severity_color(Severity::Blocker, dark),
                "Blocked: this app cannot be installed.",
            );
        }
        let has_critical = app
            .permission_risks
            .iter()
            .any(|risk| risk.tier == fbi_core::RiskTier::Critical);
        if has_critical && !app.is_blocked() {
            let mut checked = critical_ack.contains(&app.app_id);
            if ui
                .checkbox(
                    &mut checked,
                    format!("I understand the Critical permissions of {}", app.app_id),
                )
                .changed()
            {
                if checked {
                    critical_ack.insert(app.app_id.clone());
                } else {
                    critical_ack.remove(&app.app_id);
                }
            }
        }
    });
    ui.add_space(4.0);
}

fn fetch_and_decode_screenshot(url: &str, max_side: u32) -> Result<DecodedImage, String> {
    if !url.starts_with("https://") {
        return Err("only HTTPS image links are allowed".to_owned());
    }
    let bytes = fbi_flatpak::http::get_bytes(url, MAX_SCREENSHOT_BYTES, Duration::from_secs(25))?;
    if bytes.is_empty() {
        return Err("the image file is empty".to_owned());
    }
    decode_image_limited(&bytes, max_side.max(1))
}

fn decode_image_limited(bytes: &[u8], max_side: u32) -> Result<DecodedImage, String> {
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(256 * 1024 * 1024);
    limits.max_image_width = Some(10_000);
    limits.max_image_height = Some(10_000);
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| format!("could not read the image ({error})"))?;
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|error| format!("could not decode the image ({error})"))?;
    let (width, height) = (image.width(), image.height());
    if width == 0 || height == 0 {
        return Err("the image has an unsupported size".to_owned());
    }
    let image = if width > max_side || height > max_side {
        image.thumbnail(max_side, max_side)
    } else {
        image
    };
    let rgba = image.to_rgba8();
    let (width, height) = (rgba.width() as usize, rgba.height() as usize);
    if width == 0 || height == 0 || width > 10_000 || height > 10_000 {
        return Err("the image has an unsupported size".to_owned());
    }
    Ok(DecodedImage {
        rgba: rgba.into_raw(),
        width,
        height,
    })
}

fn load_icon_texture(
    ctx: &egui::Context,
    cache: &mut HashMap<String, Option<egui::TextureHandle>>,
    dir: &Path,
    rel: &str,
) -> Option<egui::TextureHandle> {
    if !valid_cached_icon_path(rel) {
        return None;
    }
    let path = dir.join(rel);
    let key = path.to_string_lossy().into_owned();
    if let Some(cached) = cache.get(&key) {
        return cached.clone();
    }
    let texture = decode_icon_file(ctx, &path);
    cache.insert(key, texture.clone());
    texture
}

fn decode_icon_file(ctx: &egui::Context, path: &Path) -> Option<egui::TextureHandle> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_ICON_FILE_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(32 * 1024 * 1024);
    limits.max_image_width = Some(MAX_ICON_TEXTURE_SIDE);
    limits.max_image_height = Some(MAX_ICON_TEXTURE_SIDE);
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let image = if image.width() > 64 || image.height() > 64 {
        image.thumbnail(64, 64)
    } else {
        image
    };
    let rgba = image.to_rgba8();
    let (width, height) = (rgba.width() as usize, rgba.height() as usize);
    if width == 0 || height == 0 {
        return None;
    }
    let color = egui::ColorImage::from_rgba_unmultiplied([width, height], rgba.as_raw());
    Some(ctx.load_texture(
        format!("icon:{}", path.display()),
        color,
        egui::TextureOptions::LINEAR,
    ))
}

fn url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority
        .rsplit_once('@')
        .map(|(_, host)| host)
        .unwrap_or(authority);
    let host = if let Some(inner) = authority.strip_prefix('[') {
        format!("[{}]", inner.split_once(']').map(|(host, _)| host)?)
    } else {
        authority.split(':').next()?.to_owned()
    };
    (!host.is_empty()).then(|| host.to_lowercase())
}

fn is_extension_id(app_id: &str) -> bool {
    app_id.ends_with(".Locale") || app_id.ends_with(".Debug") || app_id.ends_with(".Sources")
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

    // G4: Critical permissions must be acknowledged before Install is enabled.
    fn ack_critical(harness: &mut egui_kittest::Harness<'_, FbiApp>) {
        let critical: Vec<String> = harness
            .state()
            .preflight_modal
            .as_ref()
            .map(|modal| {
                modal
                    .report
                    .actionable_apps()
                    .into_iter()
                    .filter(|app| {
                        app.permission_risks
                            .iter()
                            .any(|risk| risk.tier == fbi_core::RiskTier::Critical)
                    })
                    .map(|app| app.app_id.as_str().to_owned())
                    .collect()
            })
            .unwrap_or_default();
        for app_id in critical {
            harness
                .get_by_label(&format!(
                    "I understand the Critical permissions of {app_id}"
                ))
                .click_accesskit();
        }
        harness.step();
    }

    fn gui_harness(dir: &tempfile::TempDir) -> (egui_kittest::Harness<'static, FbiApp>, PathBuf) {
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
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fbi-flatpak/tests/fixtures/1.16.0");
        let exe = fbi_test_support::write_replay_flatpak(dir.path(), &fixtures, &log).unwrap();
        let harness = Harness::builder()
            .with_size(egui::vec2(1400.0, 900.0))
            .build_eframe(move |cc| FbiApp::with_test_paths(cc, paths, Some(exe)));
        (harness, log)
    }

    #[test]
    fn gui_flow_select_preflight_install() {
        let dir = tempfile::tempdir().unwrap();
        let (mut harness, log) = gui_harness(&dir);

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
        assert!(
            harness
                .state()
                .preflight_modal
                .as_ref()
                .is_some_and(|modal| modal
                    .groups
                    .iter()
                    .any(|(remote, _)| remote.as_str() == "flathub")
                    && modal.installation == Installation::User)
        );
        ack_critical(&mut harness);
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

    #[test]
    fn changing_scope_during_preflight_keeps_the_reviewed_plan() {
        let dir = tempfile::tempdir().unwrap();
        let (mut harness, log) = gui_harness(&dir);
        wait_for(&mut harness, "catalog and installed data", |app| {
            app.catalog.len() == 2 && !app.installed.is_empty() && !app.loading_installed
        });
        harness.get_by_label("Select visible").click_accesskit();
        harness.step();
        harness.get_by_label("Install (2)").click_accesskit();
        wait_for(&mut harness, "preflight modal", |app| {
            app.preflight_modal.is_some()
        });
        harness.step();
        // Simulate selector state changing after the review opened.
        harness.state_mut().settings.scope = Scope::System;
        harness.state_mut().settings.remote = RemoteName::parse("other").unwrap();
        harness.step();
        ack_critical(&mut harness);
        harness.get_by_label("Install 2 app(s)").click_accesskit();
        wait_for(&mut harness, "install to finish", |app| {
            !app.transaction_busy() && app.status_message.contains("Install finished successfully")
        });
        let logged = fs::read_to_string(&log).unwrap();
        assert!(
            logged.lines().any(|line| line.contains(
                "--user install --assumeyes --noninteractive -- flathub org.gimp.GIMP org.videolan.VLC"
            )),
            "install did not use the reviewed plan: {logged}"
        );
        assert!(!logged.contains("--system install"), "logged: {logged}");
    }

    #[test]
    fn build_starts_with_catalog_loading_state() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths {
            config_dir: dir.path().join("config"),
            cache_dir: dir.path().join("cache"),
            state_dir: dir.path().join("state"),
        };
        fs::create_dir_all(&paths.config_dir).unwrap();
        let log = dir.path().join("flatpak.log");
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fbi-flatpak/tests/fixtures/1.16.0");
        let exe = fbi_test_support::write_replay_flatpak(dir.path(), &fixtures, &log).unwrap();
        let app = FbiApp::build(&egui::Context::default(), paths, Some(exe));
        assert!(
            app.active_ops.values().any(|op| op.kind == OpKind::Refresh),
            "startup must register the catalog refresh"
        );
        assert!(app.status_message.contains("Refreshing catalog"));
        assert!(app.catalog.is_empty());
    }

    #[test]
    fn huge_screenshot_is_downscaled_or_refused() {
        let wide = image::RgbaImage::from_pixel(1200, 4, image::Rgba([10, 20, 30, 255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(wide)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let decoded = decode_image_limited(&bytes, 64).unwrap();
        assert!(decoded.width <= 64 && decoded.height <= 64);
        assert_eq!(decoded.rgba.len(), decoded.width * decoded.height * 4);

        // 20,000 px wide: the explicit width limit refuses it without a panic.
        let giant = image::RgbaImage::from_pixel(20_000, 1, image::Rgba([1, 2, 3, 255]));
        let mut giant_bytes = Vec::new();
        image::DynamicImage::ImageRgba8(giant)
            .write_to(
                &mut std::io::Cursor::new(&mut giant_bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        assert!(decode_image_limited(&giant_bytes, 4096).is_err());
    }

    #[test]
    fn url_host_extracts_host_and_ignores_userinfo() {
        assert_eq!(
            url_host("https://dl.flathub.org/repo/a.png"),
            Some("dl.flathub.org".to_owned())
        );
        assert_eq!(
            url_host("https://user:pass@Example.org:8443/a"),
            Some("example.org".to_owned())
        );
        assert_eq!(
            url_host("https://[2001:db8::1]:443/a"),
            Some("[2001:db8::1]".to_owned())
        );
        assert_eq!(url_host("not a url"), None);
    }
}
