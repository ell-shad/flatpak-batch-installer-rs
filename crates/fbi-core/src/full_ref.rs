//! Validated full Flatpak references: kind, app ID, architecture and branch.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::app_id::AppId;
use crate::error::FlatpakError;
use crate::model::{InstalledRef, RefKind};

const MAX_ARCH_LEN: usize = 32;
const MAX_BRANCH_LEN: usize = 128;

/// A validated full ref such as `runtime/org.example.Platform/x86_64/2`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FullRef {
    pub kind: RefKind,
    pub app_id: AppId,
    pub arch: String,
    pub branch: String,
}

fn valid_component(value: &str, max_len: usize) -> bool {
    if value.is_empty() || value.len() > max_len {
        return false;
    }
    let mut chars = value.chars();
    let first = chars.next().unwrap_or(' ');
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Validate an architecture string (for example `x86_64` or `aarch64`).
pub fn valid_arch(arch: &str) -> bool {
    valid_component(arch, MAX_ARCH_LEN)
}

/// Validate a branch string (for example `stable`, `beta` or `24.08`).
pub fn valid_branch(branch: &str) -> bool {
    valid_component(branch, MAX_BRANCH_LEN)
}

impl FullRef {
    pub fn new(
        kind: RefKind,
        app_id: AppId,
        arch: &str,
        branch: &str,
    ) -> Result<Self, FlatpakError> {
        if !valid_arch(arch) {
            return Err(FlatpakError::InvalidRef(format!(
                "invalid architecture: {arch:?}"
            )));
        }
        if !valid_branch(branch) {
            return Err(FlatpakError::InvalidRef(format!(
                "invalid branch: {branch:?}"
            )));
        }
        Ok(Self {
            kind,
            app_id,
            arch: arch.to_owned(),
            branch: branch.to_owned(),
        })
    }

    /// Build a full ref from an installed row. Fails when arch or branch is
    /// missing or invalid.
    pub fn from_installed(row: &InstalledRef) -> Result<Self, FlatpakError> {
        Self::new(row.kind, row.app_id.clone(), &row.arch, &row.branch)
    }

    /// Canonical Flatpak ref string: `kind/id/arch/branch`.
    pub fn to_ref_string(&self) -> String {
        let kind = match self.kind {
            RefKind::App => "app",
            RefKind::Runtime => "runtime",
        };
        format!("{}/{}/{}/{}", kind, self.app_id, self.arch, self.branch)
    }
}

impl fmt::Display for FullRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_ref_string())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn builds_and_formats_valid_refs() {
        let id = AppId::parse("org.example.Platform").unwrap();
        let runtime = FullRef::new(RefKind::Runtime, id.clone(), "x86_64", "2").unwrap();
        assert_eq!(
            runtime.to_ref_string(),
            "runtime/org.example.Platform/x86_64/2"
        );
        let app = FullRef::new(RefKind::App, id, "aarch64", "stable").unwrap();
        assert_eq!(
            app.to_ref_string(),
            "app/org.example.Platform/aarch64/stable"
        );
    }

    #[test]
    fn rejects_invalid_arch_and_branch() {
        let id = AppId::parse("org.example.App").unwrap();
        for bad in [
            "",
            "x86 64",
            "../evil",
            "--flag",
            "x/y",
            "a".repeat(200).as_str(),
        ] {
            assert!(FullRef::new(RefKind::App, id.clone(), bad, "stable").is_err());
            assert!(FullRef::new(RefKind::App, id.clone(), "x86_64", bad).is_err());
        }
        assert!(valid_arch("aarch64"));
        assert!(valid_branch("24.08"));
    }
}
