//! Catalog cache: schema-versioned, TTL, atomic writes, corrupt-cache safe.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::model::AppEntry;

pub const CACHE_SCHEMA: u32 = 3;
pub const CACHE_TTL_SECS: u64 = 12 * 60 * 60;
pub const MAX_CACHE_BYTES: usize = 8 * 1024 * 1024;
const MAX_CACHED_APPS: usize = 50_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedApp {
    app_id: crate::AppId,
    name: String,
    summary: String,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    download_size: Option<u64>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    developer: Option<String>,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    homepage: Option<String>,
    #[serde(default)]
    screenshots: Vec<String>,
    #[serde(default)]
    remote: Option<crate::remote::RemoteName>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CatalogCacheFile {
    schema: u32,
    fetched_at: u64,
    ttl: u64,
    apps: Vec<CachedApp>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedCatalog {
    pub apps: Vec<AppEntry>,
    pub fetched_at: u64,
    pub stale: bool,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Load the catalog cache. Any problem (missing, oversized, corrupt, wrong
/// schema, bad entries) returns `None`: a corrupt cache is ignored, never trusted.
pub fn load_cache(path: &Path, now: Option<u64>) -> Option<CachedCatalog> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() as usize > MAX_CACHE_BYTES {
        return None;
    }
    let raw = std::fs::read_to_string(path).ok()?;
    let file: CatalogCacheFile = serde_json::from_str(&raw).ok()?;
    if file.schema != CACHE_SCHEMA || file.apps.len() > MAX_CACHED_APPS {
        return None;
    }
    let now = now.unwrap_or_else(now_secs);
    let ttl = if file.ttl == 0 {
        CACHE_TTL_SECS
    } else {
        file.ttl.min(CACHE_TTL_SECS)
    };
    let stale = now.saturating_sub(file.fetched_at) > ttl;
    let apps = file
        .apps
        .into_iter()
        .map(|app| AppEntry {
            app_id: app.app_id,
            name: app.name,
            summary: app.summary,
            category: app.category,
            version: app.version,
            download_size: app.download_size,
            icon: app
                .icon
                .filter(|icon| crate::model::valid_cached_icon_path(icon)),
            developer: app.developer,
            license: app.license,
            homepage: app.homepage,
            screenshots: app.screenshots,
            remote: app.remote,
        })
        .collect();
    Some(CachedCatalog {
        apps,
        fetched_at: file.fetched_at,
        stale,
    })
}

/// Save the catalog cache atomically (temp file + rename).
pub fn save_cache(path: &Path, apps: &[AppEntry], fetched_at: u64) -> Result<(), std::io::Error> {
    let file = CatalogCacheFile {
        schema: CACHE_SCHEMA,
        fetched_at,
        ttl: CACHE_TTL_SECS,
        apps: apps
            .iter()
            .take(MAX_CACHED_APPS)
            .map(|app| CachedApp {
                app_id: app.app_id.clone(),
                name: app.name.clone(),
                summary: app.summary.clone(),
                category: app.category.clone(),
                version: app.version.clone(),
                download_size: app.download_size,
                icon: app.icon.clone(),
                developer: app.developer.clone(),
                license: app.license.clone(),
                homepage: app.homepage.clone(),
                screenshots: app.screenshots.clone(),
                remote: app.remote.clone(),
            })
            .collect(),
    };
    let text = serde_json::to_string(&file).map_err(std::io::Error::other)?;
    if text.len() > MAX_CACHE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "catalog cache is too large ({} bytes; limit {MAX_CACHE_BYTES})",
                text.len()
            ),
        ));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let directory = path.parent().filter(|p| !p.as_os_str().is_empty());
    let mut temp = tempfile::Builder::new()
        .prefix(".fbi-cache-")
        .suffix(".tmp")
        .tempfile_in(directory.unwrap_or_else(|| Path::new(".")))?;
    temp.write_all(text.as_bytes())?;
    temp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

pub fn now_unix_secs() -> u64 {
    now_secs()
}

/// Cache file keyed by installation scope and remote (REVIEW-ROADMAP T11).
pub fn cache_path_for(
    cache_dir: &Path,
    installation: &crate::scope::Installation,
    remote: Option<&crate::remote::RemoteName>,
) -> PathBuf {
    let scope = match installation {
        crate::scope::Installation::User => "user".to_owned(),
        crate::scope::Installation::System => "system".to_owned(),
        crate::scope::Installation::Named(name) => format!("named-{name}"),
    };
    let remote = remote.map(|remote| remote.as_str()).unwrap_or("all");
    cache_dir.join(format!("catalog-{scope}-{remote}.json"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn entry(id: &str) -> AppEntry {
        AppEntry {
            app_id: crate::AppId::parse(id).unwrap(),
            name: "Name".to_owned(),
            summary: "Summary".to_owned(),
            category: Some("Utility".to_owned()),
            version: Some("1.0".to_owned()),
            download_size: Some(1024),
            icon: Some("icons/64x64/org.a.App.png".to_owned()),
            developer: Some("Example Developer".to_owned()),
            license: Some("MIT".to_owned()),
            homepage: Some("https://example.org".to_owned()),
            screenshots: vec!["https://example.org/shot1.png".to_owned()],
            remote: Some(crate::RemoteName::flathub()),
        }
    }

    #[test]
    fn round_trip_and_ttl() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cache").join("catalog.json");
        let apps = vec![entry("org.a.App")];
        save_cache(&path, &apps, 1_000).unwrap();
        let fresh = load_cache(&path, Some(1_000 + CACHE_TTL_SECS)).unwrap();
        assert_eq!(fresh.apps, apps);
        assert!(!fresh.stale);
        let stale = load_cache(&path, Some(1_000 + CACHE_TTL_SECS + 1)).unwrap();
        assert!(stale.stale);
    }

    #[test]
    fn corrupt_wrong_schema_and_oversized_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.json");
        std::fs::write(&path, "{not json").unwrap();
        assert!(load_cache(&path, None).is_none());
        std::fs::write(
            &path,
            serde_json::json!({"schema": 4, "fetched_at": 1, "ttl": 10, "apps": []}).to_string(),
        )
        .unwrap();
        assert!(load_cache(&path, None).is_none());
        std::fs::write(&path, vec![b'x'; MAX_CACHE_BYTES + 1]).unwrap();
        assert!(load_cache(&path, None).is_none());
        std::fs::write(
            &path,
            serde_json::json!({"schema": 3, "fetched_at": 1, "ttl": 10,
                "apps": [{"app_id": "--bad", "name": "x", "summary": "", "category": null}]})
            .to_string(),
        )
        .unwrap();
        assert!(load_cache(&path, None).is_none());
        assert!(load_cache(&dir.path().join("missing.json"), None).is_none());
    }

    #[test]
    fn rejects_traversal_icons_from_cache_and_oversized_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.json");
        let mut bad = entry("org.a.App");
        bad.icon = Some("icons/64x64/../../../../../etc/x.png".to_owned());
        save_cache(&path, &[bad.clone()], 1).unwrap();
        let loaded = load_cache(&path, None).unwrap();
        assert!(loaded.apps[0].icon.is_none());
        assert!(crate::model::valid_cached_icon_path(
            "icons/64x64/org.a.App.png"
        ));

        // Oversized catalogs are refused on save, not written then ignored.
        let mut huge = Vec::new();
        for index in 0..40_000 {
            let mut item = entry(&format!("org.example.App{index}"));
            item.summary = "x".repeat(250);
            huge.push(item);
        }
        assert!(save_cache(&path, &huge, 1).is_err());
    }
}
