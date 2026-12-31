//! Pre-install preflight report model and pure checks.

use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::app_id::AppId;
use crate::model::InstalledRef;
use crate::scope::Installation;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warning,
    Blocker,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Info => "Info",
            Self::Warning => "Warning",
            Self::Blocker => "Blocker",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum Action {
    Install,
    Skip(String),
    Reinstall,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub severity: Severity,
    pub message: String,
}

impl Finding {
    pub fn info(message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Info,
            message: message.into(),
        }
    }
    pub fn warning(message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            message: message.into(),
        }
    }
    pub fn blocker(message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Blocker,
            message: message.into(),
        }
    }
}

/// Permissions parsed from an app's metadata keyfile (`flatpak remote-info
/// --show-metadata`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Permissions {
    #[serde(default)]
    pub shared: Vec<String>,
    #[serde(default)]
    pub sockets: Vec<String>,
    #[serde(default)]
    pub devices: Vec<String>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub filesystems: Vec<String>,
    #[serde(default)]
    pub persistent: Vec<String>,
    /// Bus policy entries as `name=policy` (session bus).
    #[serde(default)]
    pub session_bus: Vec<String>,
    /// Bus policy entries as `name=policy` (system bus).
    #[serde(default)]
    pub system_bus: Vec<String>,
    /// Environment entries as `KEY=value`.
    #[serde(default)]
    pub environment: Vec<String>,
}

/// Permissions are either known (parsed from metadata) or unknown. Unknown
/// must never be displayed as "no permissions".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PermissionState {
    Known(Permissions),
    Unknown { reason: String },
}

impl Default for PermissionState {
    fn default() -> Self {
        Self::Unknown {
            reason: "permissions were not read".to_owned(),
        }
    }
}

/// Data parsed from `flatpak remote-info`; all fields optional because older
/// Flatpak versions may omit them ("unknown" is handled explicitly).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RemoteInfo {
    pub app_id: Option<AppId>,
    pub version: Option<String>,
    pub branch: Option<String>,
    pub arch: Option<String>,
    pub download_size: Option<u64>,
    pub installed_size: Option<u64>,
    pub runtime: Option<String>,
    pub end_of_life: Option<String>,
    #[serde(default)]
    pub permission_state: PermissionState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RiskTier {
    Critical,
    High,
    Medium,
}

impl RiskTier {
    pub fn label(self) -> &'static str {
        match self {
            Self::Critical => "Critical",
            Self::High => "High",
            Self::Medium => "Medium",
        }
    }
}

/// One risky permission, classified by exact field and value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRisk {
    pub tier: RiskTier,
    pub token: String,
    pub explanation: String,
}

fn bus_risk(bus: &str, entries: &[String], risks: &mut Vec<PermissionRisk>) {
    for entry in entries {
        let Some((name, policy)) = entry.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let policy = policy.trim().to_lowercase();
        if name.starts_with('!') || !matches!(policy.as_str(), "talk" | "own") {
            continue;
        }
        let token = format!("{bus}:{name}={policy}");
        if name == "org.freedesktop.Flatpak" {
            risks.push(PermissionRisk {
                tier: RiskTier::Critical,
                token,
                explanation: "Can control host Flatpak installations (host integration)".to_owned(),
            });
        } else {
            risks.push(PermissionRisk {
                tier: RiskTier::Medium,
                token,
                explanation: format!("Can {policy} the service {name} on the {bus} bus"),
            });
        }
    }
}

/// Classify each permission by exact field and value. Negated values are
/// already dropped by the metadata parser. Warnings only, never blockers.
pub fn permission_risks(state: &PermissionState) -> Vec<PermissionRisk> {
    let PermissionState::Known(p) = state else {
        return Vec::new();
    };
    let mut risks = Vec::new();
    let push =
        |risks: &mut Vec<PermissionRisk>, tier: RiskTier, token: String, explanation: &str| {
            if !risks.iter().any(|r: &PermissionRisk| r.token == token) {
                risks.push(PermissionRisk {
                    tier,
                    token,
                    explanation: explanation.to_owned(),
                });
            }
        };
    for value in &p.shared {
        match value.as_str() {
            "network" => push(
                &mut risks,
                RiskTier::Medium,
                "shared=network".to_owned(),
                "Can access the network",
            ),
            other => push(
                &mut risks,
                RiskTier::High,
                format!("shared={other}"),
                "Can share a host service",
            ),
        }
    }
    for value in &p.sockets {
        match value.as_str() {
            "session-bus" => push(
                &mut risks,
                RiskTier::Critical,
                "sockets=session-bus".to_owned(),
                "Can access the session bus (can reach other apps and services)",
            ),
            "system-bus" => push(
                &mut risks,
                RiskTier::Critical,
                "sockets=system-bus".to_owned(),
                "Can access the system bus (can reach system services)",
            ),
            "x11" => push(
                &mut risks,
                RiskTier::High,
                "sockets=x11".to_owned(),
                "Can access the X11 display (can read other windows and inputs)",
            ),
            "ssh-auth" => push(
                &mut risks,
                RiskTier::High,
                "sockets=ssh-auth".to_owned(),
                "Can use your SSH agent keys",
            ),
            "gpg-agent" => push(
                &mut risks,
                RiskTier::High,
                "sockets=gpg-agent".to_owned(),
                "Can use your GPG agent (signing and decryption)",
            ),
            "pulseaudio" => push(
                &mut risks,
                RiskTier::Medium,
                "sockets=pulseaudio".to_owned(),
                "Can access audio devices",
            ),
            "fallback-x11" | "wayland" | "!x11" | "!wayland" | "!fallback-x11" | "!pulseaudio"
            | "!session-bus" | "!system-bus" | "!ssh-auth" | "!gpg-agent" | "cups" | "pcsc" => {}
            other => push(
                &mut risks,
                RiskTier::Medium,
                format!("sockets={other}"),
                "Can access an additional socket",
            ),
        }
    }
    for value in &p.devices {
        match value.as_str() {
            "all" => push(
                &mut risks,
                RiskTier::High,
                "devices=all".to_owned(),
                "Can access all hardware devices",
            ),
            "dri" | "kvm" | "shm" | "usb" => {}
            other => push(
                &mut risks,
                RiskTier::Medium,
                format!("devices={other}"),
                "Can access an additional device",
            ),
        }
    }
    for value in &p.features {
        match value.as_str() {
            "devel" => push(
                &mut risks,
                RiskTier::High,
                "features=devel".to_owned(),
                "Can use developer and system-call features",
            ),
            "multiarch" | "bluetooth" | "canbus" => {}
            other => push(
                &mut risks,
                RiskTier::Medium,
                format!("features={other}"),
                "Can use an additional feature",
            ),
        }
    }
    for raw in &p.filesystems {
        let (path, mode) = match raw.split_once(':') {
            Some((path, mode)) => (path, mode),
            None => (raw.as_str(), "rw"),
        };
        let read_only = mode.split(':').any(|part| part == "ro");
        let write_access = !read_only;
        match path {
            "host" if write_access => push(
                &mut risks,
                RiskTier::Critical,
                "filesystems=host".to_owned(),
                "Can read and change files on the whole system",
            ),
            "host" => push(
                &mut risks,
                RiskTier::High,
                "filesystems=host:ro".to_owned(),
                "Can read files on the whole system",
            ),
            "home" if write_access => push(
                &mut risks,
                RiskTier::Critical,
                "filesystems=home".to_owned(),
                "Can read and change all files in your home folder",
            ),
            "home" => push(
                &mut risks,
                RiskTier::High,
                "filesystems=home:ro".to_owned(),
                "Can read all files in your home folder",
            ),
            "xdg-data/flatpak" | "~/.local/share/flatpak" if write_access => push(
                &mut risks,
                RiskTier::Critical,
                format!("filesystems={raw}"),
                "Can change the Flatpak installation data in your home folder",
            ),
            other => push(
                &mut risks,
                RiskTier::Medium,
                format!("filesystems={raw}"),
                if other.starts_with("xdg-") {
                    "Can access one of your user folders"
                } else {
                    "Can access an explicit path"
                },
            ),
        }
    }
    bus_risk("session-bus", &p.session_bus, &mut risks);
    bus_risk("system-bus", &p.system_bus, &mut risks);
    risks.sort_by(|a, b| a.tier.cmp(&b.tier).then_with(|| a.token.cmp(&b.token)));
    risks
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Totals {
    pub download_bytes: u64,
    pub installed_bytes: u64,
    /// Installed size of runtimes that are not installed yet.
    #[serde(default)]
    pub missing_runtime_bytes: u64,
    pub runtimes: Vec<String>,
    pub app_count: usize,
    /// True when at least one app size could not be read.
    #[serde(default)]
    pub sizes_unknown: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppPreflight {
    pub app_id: AppId,
    pub findings: Vec<Finding>,
    pub action: Action,
    pub info: Option<RemoteInfo>,
    pub permission_risks: Vec<PermissionRisk>,
}

impl AppPreflight {
    pub fn is_blocked(&self) -> bool {
        self.findings
            .iter()
            .any(|f| f.severity == Severity::Blocker)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightReport {
    pub installation: Installation,
    pub global: Vec<Finding>,
    pub apps: Vec<AppPreflight>,
    pub totals: Totals,
    pub generated_at: u64,
}

impl PreflightReport {
    pub fn has_blockers(&self) -> bool {
        self.global.iter().any(|f| f.severity == Severity::Blocker)
            || self.apps.iter().any(AppPreflight::is_blocked)
    }

    /// Apps that can be installed now (not blocked and action is Install/Reinstall).
    pub fn actionable_apps(&self) -> Vec<&AppPreflight> {
        self.apps
            .iter()
            .filter(|app| !app.is_blocked() && !matches!(app.action, Action::Skip(_)))
            .collect()
    }

    /// Merge a report from another remote into this one (R5 all-remotes catalog).
    pub fn merge(&mut self, other: PreflightReport) {
        for finding in other.global {
            if !self.global.contains(&finding) {
                self.global.push(finding);
            }
        }
        self.apps.extend(other.apps);
        self.totals.download_bytes = self
            .totals
            .download_bytes
            .saturating_add(other.totals.download_bytes);
        self.totals.installed_bytes = self
            .totals
            .installed_bytes
            .saturating_add(other.totals.installed_bytes);
        self.totals.missing_runtime_bytes = self
            .totals
            .missing_runtime_bytes
            .saturating_add(other.totals.missing_runtime_bytes);
        self.totals.app_count = self.totals.app_count.saturating_add(other.totals.app_count);
        self.totals.sizes_unknown |= other.totals.sizes_unknown;
        for runtime in other.totals.runtimes {
            if !self.totals.runtimes.contains(&runtime) {
                self.totals.runtimes.push(runtime);
            }
        }
        self.generated_at = self.generated_at.max(other.generated_at);
    }
}

/// Result of checking one app in the remote. Keeps three distinct states:
/// found, not in the remote, and could not check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RemoteCheck {
    Found(Box<RemoteInfo>),
    Missing,
    Failed { reason: String },
}

/// Inputs for the pure preflight evaluation.
#[derive(Debug, Clone, Default)]
pub struct PreflightInput {
    pub flatpak_present: bool,
    pub flatpak_version: Option<String>,
    /// Name of the selected remote (for messages).
    pub remote: String,
    pub remote_present: bool,
    pub appstream_age_days: Option<u64>,
    pub network_ok: Option<bool>,
    pub disk_free_bytes: Option<u64>,
    pub system_scope: bool,
    pub installed: Vec<InstalledRef>,
    pub infos: Vec<(AppId, RemoteCheck)>,
    pub missing_runtime_bytes: u64,
    /// True when a runtime that is not installed has an unknown size.
    pub missing_runtime_unknown: bool,
    pub appstream_stale_days: u64,
}

/// Evaluate all checks read-only and build a report.
pub fn evaluate_preflight(input: &PreflightInput, installation: Installation) -> PreflightReport {
    let mut global = Vec::new();
    if !input.flatpak_present {
        global.push(Finding::blocker(
            "flatpak executable was not found. Install Flatpak first.",
        ));
    } else if let Some(version) = &input.flatpak_version {
        global.push(Finding::info(format!("Flatpak {version} detected")));
    }
    if !input.remote_present {
        let remote = if input.remote.trim().is_empty() {
            "The selected remote".to_owned()
        } else {
            format!("Remote '{}'", input.remote.trim())
        };
        global.push(Finding::blocker(format!(
            "{remote} is not configured for this installation. Add it in Options."
        )));
    }
    if let Some(age) = input.appstream_age_days
        && age > input.appstream_stale_days
    {
        global.push(Finding::warning(format!(
            "AppStream metadata is {age} days old; refresh metadata for fresh sizes and categories."
        )));
    }
    if input.network_ok == Some(false) {
        global.push(Finding::warning(
            "Network check failed; installation will fail if the remote is unreachable.",
        ));
    }
    if input.system_scope {
        global.push(Finding::warning(
            "System scope may ask for an administrator password (polkit).",
        ));
    }
    if let Some(free) = input.disk_free_bytes {
        global.push(Finding::info(format!(
            "Free disk space: {}",
            format_bytes(free)
        )));
    }

    let installed_ids: HashSet<&AppId> = input.installed.iter().map(|r| &r.app_id).collect();
    let mut totals = Totals {
        app_count: input.infos.len(),
        missing_runtime_bytes: input.missing_runtime_bytes,
        ..Totals::default()
    };
    let mut runtime_seen: HashSet<String> = HashSet::new();
    let mut apps = Vec::new();
    for (app_id, check) in &input.infos {
        let mut findings = Vec::new();
        let mut action = Action::Install;
        let info = match check {
            RemoteCheck::Found(info) => Some((**info).clone()),
            RemoteCheck::Missing => {
                findings.push(Finding::blocker(format!(
                    "App {app_id} was not found in the remote for this installation."
                )));
                None
            }
            RemoteCheck::Failed { reason } => {
                findings.push(Finding::blocker(format!(
                    "App {app_id} could not be checked in the remote: {reason}"
                )));
                None
            }
        };
        match &info {
            None => {}
            Some(info) => {
                if installed_ids.contains(app_id) {
                    // Sizes of skipped apps do not matter for the disk check.
                } else {
                    match (info.download_size, info.installed_size) {
                        (Some(download), Some(installed)) => {
                            totals.download_bytes = totals.download_bytes.saturating_add(download);
                            totals.installed_bytes =
                                totals.installed_bytes.saturating_add(installed);
                        }
                        _ => totals.sizes_unknown = true,
                    }
                }
                if let Some(runtime) = &info.runtime
                    && !runtime.trim().is_empty()
                    && runtime_seen.insert(runtime.clone())
                {
                    totals.runtimes.push(runtime.clone());
                }
                if let Some(eol) = &info.end_of_life
                    && !eol.trim().is_empty()
                {
                    findings.push(Finding::warning(format!(
                        "End of life: {eol}. The app is no longer maintained."
                    )));
                }
                if let PermissionState::Unknown { reason } = &info.permission_state {
                    findings.push(Finding::warning(format!(
                        "Permissions could not be read: {reason}"
                    )));
                }
            }
        }
        if installed_ids.contains(app_id) {
            findings.push(Finding::info(format!(
                "{app_id} is already installed for this scope."
            )));
            action = Action::Skip("Already installed".to_owned());
        }
        let risks = info
            .as_ref()
            .map(|i| permission_risks(&i.permission_state))
            .unwrap_or_default();
        if let Some(broad) = risks
            .iter()
            .find(|r| r.token == "filesystems=host" || r.token == "filesystems=home")
        {
            findings.push(Finding::warning(format!(
                "Broad filesystem access: {}",
                broad.explanation
            )));
        }
        apps.push(AppPreflight {
            app_id: app_id.clone(),
            findings,
            action,
            info,
            permission_risks: risks,
        });
    }

    if let Some(free) = input.disk_free_bytes {
        let needed = totals
            .installed_bytes
            .saturating_add(totals.missing_runtime_bytes);
        if totals.sizes_unknown || input.missing_runtime_unknown {
            global.push(Finding::warning(
                "Disk space could not be verified: sizes are unknown for some apps.",
            ));
        } else {
            // Keep a 10% margin (at least 256 MiB) free after install.
            let margin = (needed / 10).max(256 * 1024 * 1024);
            if free < needed {
                global.push(Finding::blocker(format!(
                    "Not enough disk space: need about {} but only {} is free.",
                    format_bytes(needed),
                    format_bytes(free)
                )));
            } else if free < needed.saturating_add(margin) {
                global.push(Finding::warning(format!(
                    "Disk space is tight: {} free, about {} needed.",
                    format_bytes(free),
                    format_bytes(needed)
                )));
            }
        }
    }

    let generated_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    PreflightReport {
        installation,
        global,
        apps,
        totals,
        generated_at,
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::model::RefKind;

    fn id(s: &str) -> AppId {
        AppId::parse(s).unwrap()
    }

    fn installed(app_id: &str) -> InstalledRef {
        InstalledRef {
            installation: Installation::User,
            kind: RefKind::App,
            app_id: id(app_id),
            name: String::new(),
            version: String::new(),
            arch: "x86_64".to_owned(),
            branch: "stable".to_owned(),
            origin: Some("flathub".to_owned()),
        }
    }

    fn permissions() -> KnownPermissions {
        PermissionState::Known(Permissions {
            shared: vec!["network".to_owned()],
            sockets: vec!["wayland".to_owned()],
            ..Permissions::default()
        })
    }

    type KnownPermissions = PermissionState;

    fn info(app_id: &str) -> RemoteInfo {
        RemoteInfo {
            app_id: Some(id(app_id)),
            download_size: Some(100_000_000),
            installed_size: Some(300_000_000),
            runtime: Some("org.freedesktop.Platform/x86_64/24.08".to_owned()),
            permission_state: permissions(),
            ..RemoteInfo::default()
        }
    }

    fn labs_app_state() -> PermissionState {
        PermissionState::Known(Permissions {
            shared: vec!["network".to_owned()],
            sockets: vec!["x11".to_owned(), "session-bus".to_owned()],
            devices: vec!["all".to_owned()],
            filesystems: vec!["host".to_owned()],
            ..Permissions::default()
        })
    }

    #[test]
    fn blockers_and_warnings_evaluated() {
        let input = PreflightInput {
            flatpak_present: true,
            flatpak_version: Some("1.16.0".to_owned()),
            remote_present: false,
            disk_free_bytes: Some(100_000_000),
            infos: vec![
                (
                    id("org.a.App"),
                    RemoteCheck::Found(Box::new(info("org.a.App"))),
                ),
                (id("org.missing.App"), RemoteCheck::Missing),
                (
                    id("org.failed.App"),
                    RemoteCheck::Failed {
                        reason: "network error".to_owned(),
                    },
                ),
            ],
            installed: vec![installed("org.b.App")],
            ..PreflightInput::default()
        };
        let report = evaluate_preflight(&input, Installation::User);
        assert!(report.has_blockers());
        assert!(
            report
                .global
                .iter()
                .any(|f| f.severity == Severity::Blocker)
        );
        assert_eq!(report.totals.app_count, 3);
        assert_eq!(report.totals.runtimes.len(), 1);
        assert_eq!(report.totals.installed_bytes, 300_000_000);
        let missing = report
            .apps
            .iter()
            .find(|a| a.app_id == id("org.missing.App"))
            .unwrap();
        assert!(missing.is_blocked());
    }

    #[test]
    fn already_installed_is_skipped_and_eol_is_warning() {
        let mut eol = info("org.a.App");
        eol.end_of_life = Some("2024-01-01".to_owned());
        let input = PreflightInput {
            flatpak_present: true,
            remote_present: true,
            infos: vec![
                (id("org.a.App"), RemoteCheck::Found(Box::new(eol))),
                (
                    id("org.b.App"),
                    RemoteCheck::Found(Box::new(info("org.b.App"))),
                ),
            ],
            installed: vec![installed("org.b.App")],
            ..PreflightInput::default()
        };
        let report = evaluate_preflight(&input, Installation::User);
        let a = report
            .apps
            .iter()
            .find(|a| a.app_id == id("org.a.App"))
            .unwrap();
        assert!(matches!(a.action, Action::Install));
        assert!(a.findings.iter().any(|f| f.severity == Severity::Warning));
        let b = report
            .apps
            .iter()
            .find(|a| a.app_id == id("org.b.App"))
            .unwrap();
        assert!(matches!(b.action, Action::Skip(_)));
        assert_eq!(report.actionable_apps().len(), 1);
    }

    #[test]
    fn permission_risks_are_classified_by_tier_for_lab_app() {
        let risks = permission_risks(&labs_app_state());
        let tier = |token: &str| risks.iter().find(|r| r.token == token).map(|r| r.tier);
        assert_eq!(tier("sockets=session-bus"), Some(RiskTier::Critical));
        assert_eq!(tier("filesystems=host"), Some(RiskTier::Critical));
        assert_eq!(tier("devices=all"), Some(RiskTier::High));
        assert_eq!(tier("sockets=x11"), Some(RiskTier::High));
        assert_eq!(tier("shared=network"), Some(RiskTier::Medium));
        // fallback-x11 and read-only paths are classified differently.
        let state = PermissionState::Known(Permissions {
            sockets: vec!["fallback-x11".to_owned()],
            filesystems: vec!["host:ro".to_owned(), "xdg-download".to_owned()],
            ..Permissions::default()
        });
        let risks = permission_risks(&state);
        assert!(!risks.iter().any(|r| r.token == "sockets=fallback-x11"));
        assert!(
            risks
                .iter()
                .any(|r| r.token == "filesystems=host:ro" && r.tier == RiskTier::High)
        );
        assert!(
            risks
                .iter()
                .any(|r| r.token == "filesystems=xdg-download" && r.tier == RiskTier::Medium)
        );
        let bus = PermissionState::Known(Permissions {
            session_bus: vec!["org.freedesktop.Flatpak=talk".to_owned()],
            ..Permissions::default()
        });
        assert_eq!(permission_risks(&bus)[0].tier, RiskTier::Critical);
    }

    #[test]
    fn unknown_permissions_are_not_shown_as_none() {
        let input = PreflightInput {
            flatpak_present: true,
            remote_present: true,
            infos: vec![(
                id("org.a.App"),
                RemoteCheck::Found(Box::new(RemoteInfo {
                    permission_state: PermissionState::Unknown {
                        reason: "remote-info failed".to_owned(),
                    },
                    ..info("org.a.App")
                })),
            )],
            ..PreflightInput::default()
        };
        let report = evaluate_preflight(&input, Installation::User);
        let app = &report.apps[0];
        assert!(app.permission_risks.is_empty());
        assert!(app.findings.iter().any(|f| f.severity == Severity::Warning
            && f.message.contains("Permissions could not be read")));
    }

    #[test]
    fn report_serializes_to_json() {
        let report = evaluate_preflight(&PreflightInput::default(), Installation::User);
        let json = serde_json::to_string(&report).unwrap();
        let back: PreflightReport = serde_json::from_str(&json).unwrap();
        assert_eq!(report, back);
    }

    #[test]
    fn disk_space_check_warns_then_blocks_and_respects_unknown_sizes() {
        let mut base = PreflightInput {
            flatpak_present: true,
            remote_present: true,
            infos: vec![(
                id("org.a.App"),
                RemoteCheck::Found(Box::new(info("org.a.App"))),
            )],
            ..PreflightInput::default()
        };
        // Exactly enough for the install plus the 256 MiB margin: no warning.
        base.disk_free_bytes = Some(300_000_000 + 256 * 1024 * 1024);
        let ok = evaluate_preflight(&base, Installation::User);
        assert!(!ok.global.iter().any(|f| f.message.contains("Disk space")));
        assert!(
            ok.global
                .iter()
                .any(|f| f.message.contains("Free disk space"))
        );

        // Tight: more than needed, but under the margin.
        base.disk_free_bytes = Some(300_000_000 + 64 * 1024 * 1024);
        let tight = evaluate_preflight(&base, Installation::User);
        assert!(
            tight
                .global
                .iter()
                .any(|f| f.severity == Severity::Warning && f.message.contains("tight"))
        );

        // Not enough at all.
        base.disk_free_bytes = Some(10_000_000);
        let blocked = evaluate_preflight(&base, Installation::User);
        assert!(blocked.has_blockers());
        assert!(
            blocked
                .global
                .iter()
                .any(|f| f.message.contains("Not enough disk space"))
        );

        // Missing runtime size adds to the required space.
        base.disk_free_bytes = Some(300_000_000 + 256 * 1024 * 1024);
        base.missing_runtime_bytes = 400_000_000;
        let with_runtime = evaluate_preflight(&base, Installation::User);
        assert!(with_runtime.has_blockers());

        // Unknown app size: report it, do not treat as zero.
        let mut unknown = info("org.a.App");
        unknown.installed_size = None;
        base.missing_runtime_bytes = 0;
        base.infos = vec![(id("org.a.App"), RemoteCheck::Found(Box::new(unknown)))];
        base.disk_free_bytes = Some(100);
        let report = evaluate_preflight(&base, Installation::User);
        assert!(!report.has_blockers());
        assert!(
            report
                .global
                .iter()
                .any(|f| f.message.contains("could not be verified"))
        );
    }
}
