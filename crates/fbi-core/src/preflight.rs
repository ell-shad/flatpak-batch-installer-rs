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
    pub permissions: Vec<String>,
}

/// One risky permission pattern from `--show-permissions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRisk {
    pub token: String,
    pub explanation: String,
}

const BROAD_PERMISSIONS: &[(&str, &str)] = &[
    ("--filesystem=host", "Can access files on the whole system"),
    (
        "--filesystem=home",
        "Can access all files in your home folder",
    ),
    ("--device=all", "Can access all hardware devices"),
    (
        "--talk-name=org.freedesktop.Flatpak",
        "Can talk to the host Flatpak service (host integration)",
    ),
    ("--socket=session-bus", "Can access the session bus"),
    ("--socket=system-bus", "Can access the system bus"),
    ("--allow=devel", "Can use developer/system-call features"),
    ("--share=network", "Can access the network"),
];

/// Permission risk flags for a parsed permission list. Warnings only, never blockers.
pub fn permission_risks(permissions: &[String]) -> Vec<PermissionRisk> {
    let joined = permissions.join("\n");
    let mut risks = Vec::new();
    for (token, explanation) in BROAD_PERMISSIONS {
        if joined.contains(token) {
            risks.push(PermissionRisk {
                token: (*token).to_owned(),
                explanation: (*explanation).to_owned(),
            });
        }
    }
    risks
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Totals {
    pub download_bytes: u64,
    pub installed_bytes: u64,
    pub runtimes: Vec<String>,
    pub app_count: usize,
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
}

/// Inputs for the pure preflight evaluation.
#[derive(Debug, Clone, Default)]
pub struct PreflightInput {
    pub flatpak_present: bool,
    pub flatpak_version: Option<String>,
    pub remote_present: bool,
    pub appstream_age_days: Option<u64>,
    pub network_ok: Option<bool>,
    pub disk_free_bytes: Option<u64>,
    pub system_scope: bool,
    pub installed: Vec<InstalledRef>,
    pub infos: Vec<(AppId, Option<RemoteInfo>)>,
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
        global.push(Finding::blocker(
            "Flathub remote is not configured for this installation. Add it in Options.",
        ));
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
            "System scope needs administrator authentication; Flatpak will show a polkit prompt.",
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
        ..Totals::default()
    };
    let mut runtime_seen: HashSet<String> = HashSet::new();
    let mut apps = Vec::new();
    for (app_id, maybe_info) in &input.infos {
        let mut findings = Vec::new();
        let mut action = Action::Install;
        let info = maybe_info.clone();
        match &info {
            None => findings.push(Finding::blocker(format!(
                "App {app_id} was not found in the remote for this installation."
            ))),
            Some(info) => {
                if let Some(size) = info.download_size {
                    totals.download_bytes = totals.download_bytes.saturating_add(size);
                }
                if let Some(size) = info.installed_size {
                    totals.installed_bytes = totals.installed_bytes.saturating_add(size);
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
            .map(|i| permission_risks(&i.permissions))
            .unwrap_or_default();
        if let Some(broad) = risks.iter().find(|r| r.token == "--filesystem=host") {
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
        let needed = totals.installed_bytes;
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

    fn info(app_id: &str) -> RemoteInfo {
        RemoteInfo {
            app_id: Some(id(app_id)),
            download_size: Some(100_000_000),
            installed_size: Some(300_000_000),
            runtime: Some("org.freedesktop.Platform/x86_64/24.08".to_owned()),
            permissions: vec!["--socket=wayland".to_owned()],
            ..RemoteInfo::default()
        }
    }

    #[test]
    fn blockers_and_warnings_evaluated() {
        let input = PreflightInput {
            flatpak_present: true,
            flatpak_version: Some("1.16.0".to_owned()),
            remote_present: false,
            disk_free_bytes: Some(100_000_000),
            infos: vec![
                (id("org.a.App"), Some(info("org.a.App"))),
                (id("org.missing.App"), None),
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
        assert_eq!(report.totals.app_count, 2);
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
                (id("org.a.App"), Some(eol)),
                (id("org.b.App"), Some(info("org.b.App"))),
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
    fn permission_risks_flag_broad_permissions_only() {
        let risks = permission_risks(&[
            "--filesystem=host".to_owned(),
            "--socket=wayland".to_owned(),
        ]);
        assert_eq!(risks.len(), 1);
        assert_eq!(risks[0].token, "--filesystem=host");
        assert!(permission_risks(&["--socket=wayland".to_owned()]).is_empty());
    }

    #[test]
    fn report_serializes_to_json() {
        let report = evaluate_preflight(&PreflightInput::default(), Installation::User);
        let json = serde_json::to_string(&report).unwrap();
        let back: PreflightReport = serde_json::from_str(&json).unwrap();
        assert_eq!(report, back);
    }

    #[test]
    fn disk_space_check_warns_then_blocks() {
        let mut base = PreflightInput {
            flatpak_present: true,
            remote_present: true,
            infos: vec![(id("org.a.App"), Some(info("org.a.App")))],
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
    }
}
