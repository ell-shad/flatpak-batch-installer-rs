//! Catalog and installed-reference models.

use serde::{Deserialize, Serialize};

use crate::app_id::AppId;
use crate::scope::Installation;

/// One application entry from the catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppEntry {
    pub app_id: AppId,
    pub name: String,
    pub summary: String,
    /// Authoritative AppStream category when available.
    pub category: Option<String>,
    /// Catalog version reported by Flatpak when available.
    pub version: Option<String>,
    /// Download size in bytes when available.
    pub download_size: Option<u64>,
    /// Icon path relative to the active AppStream directory when available.
    pub icon: Option<String>,
}

impl AppEntry {
    /// Case-insensitive match against app ID, name and summary.
    /// Query is capped at 200 characters.
    pub fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        let q: String = q.chars().take(200).collect();
        if q.is_empty() {
            return true;
        }
        let haystack = format!("{} {} {}", self.app_id, self.name, self.summary).to_lowercase();
        haystack.contains(&q)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RefKind {
    App,
    Runtime,
}

/// Typed reference used by operations and events.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Ref {
    pub app_id: AppId,
    pub arch: Option<String>,
    pub branch: Option<String>,
}

/// One installed application in a specific installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledRef {
    pub installation: Installation,
    pub kind: RefKind,
    pub app_id: AppId,
    pub name: String,
    pub version: String,
    pub arch: String,
    pub branch: String,
    pub origin: Option<String>,
}
