//! Typed application and Flatpak errors.

use crate::scope::Scope;

/// Typed error for catalog, process and operation failures.
#[derive(Debug, thiserror::Error)]
pub enum FlatpakError {
    #[error("flatpak executable not found. Install Flatpak first.")]
    FlatpakMissing,
    #[error("remote '{remote}' not found for scope '{scope}'")]
    RemoteMissing { scope: Scope, remote: String },
    #[error("remote '{remote}' has broken metadata or signing keys: {detail}")]
    RemoteBroken { remote: String, detail: String },
    #[error("remote '{remote}' found in multiple installations; choose an explicit scope")]
    AmbiguousInstallation { remote: String },
    #[error("remote '{remote}' (url: {url}) needs manual repair: {detail}")]
    RepairManual {
        remote: String,
        url: String,
        detail: String,
    },
    #[error("network error: {0}")]
    Network(String),
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("not enough disk space: {0}")]
    DiskFull(String),
    #[error("invalid ref: {0}")]
    InvalidRef(String),
    #[error("operation cancelled")]
    Cancelled,
    #[error("operation timed out after {seconds} seconds")]
    Timeout { seconds: u64 },
    #[error("parse error: {0}")]
    Parse(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("flatpak failed: {0}")]
    Other(String),
}

impl FlatpakError {
    /// Actionable user hint for this error.
    pub fn hint(&self) -> Option<String> {
        match self {
            Self::RemoteMissing { scope, remote } => {
                let scope_flag = if *scope == Scope::User { "--user " } else { "" };
                Some(format!(
                    "Add the remote with:\n  flatpak {scope_flag}remote-add --if-not-exists \
                     {remote} https://dl.flathub.org/repo/flathub.flatpakrepo\n\
                     Then refresh metadata:\n  flatpak {scope_flag}update --appstream {remote}"
                ))
            }
            Self::AmbiguousInstallation { .. } => {
                Some("Pick an explicit scope (User or System) and try again.".to_owned())
            }
            Self::RemoteBroken { .. } => Some(
                "The remote metadata or signing key is broken. Use Repair remote to \
                 refresh the metadata and signing key again. The remote is not removed."
                    .to_owned(),
            ),
            Self::RepairManual { remote, url, .. } => Some(format!(
                "This remote was not changed automatically. Check its settings and repair it \
                 by hand:\n  flatpak remote-modify --url=<repo-url> {remote}\n  flatpak update \
                 --appstream {remote}\nConfigured URL: {url}"
            )),
            Self::PermissionDenied(_) => Some(
                "System scope may ask for an administrator password (polkit); approve it and \
                 try again. User scope needs no password."
                    .to_owned(),
            ),
            Self::FlatpakMissing => {
                Some("Install the flatpak package from your distribution.".to_owned())
            }
            _ => None,
        }
    }
}
