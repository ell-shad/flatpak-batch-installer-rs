//! Catalog, installed-reference and remote models.

use serde::{Deserialize, Serialize};

use crate::app_id::AppId;
use crate::filters::category_display_name;
use crate::remote::RemoteName;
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
    /// Developer name from AppStream when available.
    #[serde(default)]
    pub developer: Option<String>,
    /// Project license from AppStream when available.
    #[serde(default)]
    pub license: Option<String>,
    /// Homepage URL from AppStream when available.
    #[serde(default)]
    pub homepage: Option<String>,
    /// Screenshot image URLs from AppStream when available.
    #[serde(default)]
    pub screenshots: Vec<String>,
}

impl AppEntry {
    /// Case-insensitive match against app ID, name, summary and category.
    /// Query is capped at 200 characters.
    pub fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        let q: String = q.chars().take(200).collect();
        if q.is_empty() {
            return true;
        }
        let category = category_display_name(self.category.as_deref().unwrap_or("Other"));
        let haystack = format!(
            "{} {} {} {} {}",
            self.app_id,
            self.name,
            self.summary,
            self.category.as_deref().unwrap_or(""),
            category
        )
        .to_lowercase();
        haystack.contains(&q)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RefKind {
    App,
    Runtime,
}

impl RefKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::App => "App",
            Self::Runtime => "Runtime",
        }
    }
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

/// One installed ref with a pending update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateCandidate {
    pub installation: Installation,
    pub app_id: AppId,
    pub version: Option<String>,
    pub origin: Option<String>,
}

/// One configured Flatpak remote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSummary {
    pub name: RemoteName,
    pub title: Option<String>,
    pub url: Option<String>,
}

impl RemoteSummary {
    /// Label for lists: title when available, otherwise the remote name.
    pub fn label(&self) -> String {
        match &self.title {
            Some(title) if !title.trim().is_empty() => format!("{} ({})", self.name, title),
            _ => self.name.to_string(),
        }
    }
}
