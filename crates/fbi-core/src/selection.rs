//! Selection file import/export (.txt and .json), compatible with Python 0.7.
//!
//! JSON files are written as schema 2: `{"schema": 2, "apps": [{"remote": "flathub", "id": "org.a.App"}]}`.
//! Reading accepts the legacy JSON array of strings, schema 1 string arrays and
//! schema 2 objects (REVIEW-ROADMAP R6; invariant 4 amended).

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::Path;

use crate::app_id::AppId;
use crate::remote::RemoteName;

pub const MAX_SELECTION_BYTES: usize = 1024 * 1024;
pub const MAX_SELECTION_ENTRIES: usize = 10_000;

/// One selected app together with the remote it comes from (R5).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SelectedApp {
    pub remote: RemoteName,
    pub app_id: AppId,
}

impl SelectedApp {
    pub fn new(remote: RemoteName, app_id: AppId) -> Self {
        Self { remote, app_id }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoadedSelection {
    pub apps: Vec<SelectedApp>,
    /// Number of rejected/invalid entries (including non-string JSON items).
    pub skipped: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum SelectionError {
    #[error("selection file error: {0}")]
    Io(String),
    #[error("selection file is too large ({size} bytes; limit {limit})")]
    TooLarge { size: usize, limit: usize },
    #[error("selection file has more than {0} entries")]
    TooManyEntries(usize),
    #[error("invalid JSON selection file: {message} (line {line}, column {column})")]
    InvalidJson {
        message: String,
        line: usize,
        column: usize,
    },
    #[error(
        "JSON selection file must contain an array of app IDs or an object with schema 1 or 2 and an apps array"
    )]
    WrongShape,
}

impl From<std::io::Error> for SelectionError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

fn is_json_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
}

/// Load a selection file. `default_remote` is used for plain app-ID entries
/// and text lines without an explicit `remote:id` prefix.
pub fn load_selection(
    path: &Path,
    default_remote: &RemoteName,
) -> Result<LoadedSelection, SelectionError> {
    let size = fs::metadata(path)?.len() as usize;
    if size > MAX_SELECTION_BYTES {
        return Err(SelectionError::TooLarge {
            size,
            limit: MAX_SELECTION_BYTES,
        });
    }
    let content = fs::read_to_string(path)?;
    parse_selection(&content, is_json_path(path), default_remote)
}

fn parse_json_item(
    item: serde_json::Value,
    default_remote: &RemoteName,
) -> Result<SelectedApp, serde_json::Value> {
    match item {
        serde_json::Value::String(s) => match AppId::parse(s.trim()) {
            Ok(app_id) => Ok(SelectedApp::new(default_remote.clone(), app_id)),
            Err(_) => Err(serde_json::Value::Null),
        },
        serde_json::Value::Object(map) => {
            let Some(serde_json::Value::String(raw_id)) = map.get("id") else {
                return Err(serde_json::Value::Null);
            };
            let Ok(app_id) = AppId::parse(raw_id.trim()) else {
                return Err(serde_json::Value::Null);
            };
            let remote = match map.get("remote") {
                Some(serde_json::Value::String(raw_remote)) => {
                    match RemoteName::parse(raw_remote.trim()) {
                        Ok(remote) => remote,
                        Err(_) => return Err(serde_json::Value::Null),
                    }
                }
                None => default_remote.clone(),
                _ => return Err(serde_json::Value::Null),
            };
            Ok(SelectedApp::new(remote, app_id))
        }
        other => Err(other),
    }
}

fn parse_text_entry(candidate: &str, default_remote: &RemoteName) -> Option<SelectedApp> {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((raw_remote, raw_id)) = trimmed.split_once(':') {
        if let (Ok(remote), Ok(app_id)) = (
            RemoteName::parse(raw_remote.trim()),
            AppId::parse(raw_id.trim()),
        ) {
            return Some(SelectedApp::new(remote, app_id));
        }
        return None;
    }
    AppId::parse(trimmed)
        .ok()
        .map(|app_id| SelectedApp::new(default_remote.clone(), app_id))
}

/// Parse selection content without touching the filesystem.
pub fn parse_selection(
    content: &str,
    json: bool,
    default_remote: &RemoteName,
) -> Result<LoadedSelection, SelectionError> {
    let mut skipped = 0usize;
    let mut apps: Vec<SelectedApp> = Vec::new();
    let mut total_entries = 0usize;
    if json {
        let value: serde_json::Value =
            serde_json::from_str(content).map_err(|err| SelectionError::InvalidJson {
                message: err.to_string(),
                line: err.line(),
                column: err.column(),
            })?;
        let items = match value {
            serde_json::Value::Array(items) => items,
            serde_json::Value::Object(mut map) => {
                let schema = map.get("schema").and_then(|v| v.as_u64());
                if schema != Some(1) && schema != Some(2) {
                    return Err(SelectionError::WrongShape);
                }
                match map.remove("apps") {
                    Some(serde_json::Value::Array(items)) => items,
                    _ => return Err(SelectionError::WrongShape),
                }
            }
            _ => return Err(SelectionError::WrongShape),
        };
        total_entries = items.len();
        if total_entries > MAX_SELECTION_ENTRIES {
            return Err(SelectionError::TooManyEntries(MAX_SELECTION_ENTRIES));
        }
        for item in items {
            match parse_json_item(item, default_remote) {
                Ok(app) => apps.push(app),
                Err(_) => skipped += 1,
            }
        }
    } else {
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            total_entries += 1;
            if total_entries > MAX_SELECTION_ENTRIES {
                return Err(SelectionError::TooManyEntries(MAX_SELECTION_ENTRIES));
            }
            match parse_text_entry(trimmed, default_remote) {
                Some(app) => apps.push(app),
                None => skipped += 1,
            }
        }
    }

    let mut seen: HashSet<SelectedApp> = HashSet::new();
    let mut unique: Vec<SelectedApp> = Vec::new();
    for app in apps {
        if seen.insert(app.clone()) {
            unique.push(app);
        }
    }
    Ok(LoadedSelection {
        apps: unique,
        skipped,
    })
}

/// Save selection atomically (temp file in the same directory + rename).
/// `.json` files are written as schema 2 objects with `{remote, id}`; other
/// extensions are written as one entry per line (`id`, or `remote:id` when the
/// remote differs from `default_remote`). Duplicates are removed.
pub fn save_selection(
    path: &Path,
    apps: &[SelectedApp],
    default_remote: &RemoteName,
) -> Result<(), SelectionError> {
    let mut seen: HashSet<&SelectedApp> = HashSet::new();
    let mut unique: Vec<&SelectedApp> = Vec::new();
    for app in apps {
        if seen.insert(app) {
            unique.push(app);
        }
    }

    let text = if is_json_path(path) {
        let entries: Vec<serde_json::Value> = unique
            .iter()
            .map(|app| {
                serde_json::json!({
                    "remote": app.remote.as_str(),
                    "id": app.app_id.as_str(),
                })
            })
            .collect();
        let value = serde_json::json!({ "schema": 2, "apps": entries });
        let mut text = serde_json::to_string_pretty(&value)
            .map_err(|err| SelectionError::Io(err.to_string()))?;
        text.push('\n');
        text
    } else {
        let mut text = String::new();
        for app in &unique {
            if app.remote == *default_remote {
                text.push_str(app.app_id.as_str());
            } else {
                text.push_str(app.remote.as_str());
                text.push(':');
                text.push_str(app.app_id.as_str());
            }
            text.push('\n');
        }
        text
    };

    let directory = path.parent().filter(|p| !p.as_os_str().is_empty());
    let mut temp = tempfile::Builder::new()
        .prefix(".fbi-")
        .suffix(".tmp")
        .tempfile_in(directory.map(Path::new).unwrap_or_else(|| Path::new(".")))?;
    temp.write_all(text.as_bytes())?;
    temp.persist(path)
        .map_err(|err| SelectionError::Io(err.error.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn default_remote() -> RemoteName {
        RemoteName::flathub()
    }

    fn entry(remote: &str, id: &str) -> SelectedApp {
        SelectedApp::new(
            RemoteName::parse(remote).unwrap(),
            AppId::parse(id).unwrap(),
        )
    }

    #[test]
    fn text_round_trip_dedupes_and_ignores_comments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sel.txt");
        let apps = vec![
            entry("flathub", "org.b.App"),
            entry("beta", "org.a.App"),
            entry("flathub", "org.b.App"),
        ];
        save_selection(&path, &apps, &default_remote()).unwrap();
        let content = fs::read_to_string(&path).unwrap();
        assert_eq!(content, "org.b.App\nbeta:org.a.App\n");
        let loaded = load_selection(&path, &default_remote()).unwrap();
        assert_eq!(loaded.apps, vec![apps[0].clone(), apps[1].clone()]);
        assert_eq!(loaded.skipped, 0);

        fs::write(&path, "# comment\norg.a.App\n\norg.c.D\n").unwrap();
        let loaded = load_selection(&path, &default_remote()).unwrap();
        assert_eq!(loaded.apps.len(), 2);
        assert_eq!(loaded.apps[0].remote, default_remote());
        assert_eq!(loaded.skipped, 0);
    }

    #[test]
    fn drops_invalid_text_ids_and_counts_them() {
        let content = "--assumeyes\n; rm -rf ~\n\norg.valid.App\n";
        let loaded = parse_selection(content, false, &default_remote()).unwrap();
        assert_eq!(
            loaded
                .apps
                .iter()
                .map(|a| a.app_id.as_str())
                .collect::<Vec<_>>(),
            vec!["org.valid.App"]
        );
        assert_eq!(loaded.skipped, 2);
    }

    #[test]
    fn json_legacy_array_and_versioned_object() {
        let legacy = parse_selection(
            "[\"org.a.B\", \"org.c.D\", \"--bad\", 5, null]",
            true,
            &default_remote(),
        )
        .unwrap();
        assert_eq!(legacy.apps.len(), 2);
        assert_eq!(legacy.skipped, 3);

        let versioned = parse_selection(
            "{\"schema\": 1, \"apps\": [\"org.a.B\", \"org.c.D\"]}",
            true,
            &default_remote(),
        )
        .unwrap();
        assert_eq!(versioned.apps.len(), 2);
        assert_eq!(versioned.skipped, 0);

        let schema2 = parse_selection(
            "{\"schema\": 2, \"apps\": [{\"remote\": \"flathub\", \"id\": \"org.a.B\"}, {\"remote\": \"beta\", \"id\": \"org.c.D\"}, {\"remote\": \"--bad\", \"id\": \"org.x.Y\"}, {\"id\": \"org.missing.Remote\"}]}",
            true,
            &default_remote(),
        )
        .unwrap();
        assert_eq!(schema2.apps.len(), 3);
        assert_eq!(schema2.apps[1].remote.as_str(), "beta");
        assert_eq!(schema2.apps[2].remote, default_remote());
        assert_eq!(schema2.skipped, 1);
    }

    #[test]
    fn malformed_and_wrong_shape_json_errors() {
        match parse_selection("[\"org.a.B\"", true, &default_remote()) {
            Err(SelectionError::InvalidJson { line, column, .. }) => {
                assert!(line >= 1);
                assert!(column >= 1);
            }
            other => panic!("unexpected: {other:?}"),
        }
        assert!(matches!(
            parse_selection("{\"not\": \"a list\"}", true, &default_remote()),
            Err(SelectionError::WrongShape)
        ));
    }

    #[test]
    fn json_save_is_schema2_and_atomic() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sel.json");
        let apps = vec![entry("flathub", "org.a.B"), entry("flathub", "org.a.B")];
        save_selection(&path, &apps, &default_remote()).unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["schema"], 2);
        assert_eq!(value["apps"][0]["remote"], "flathub");
        assert_eq!(value["apps"][0]["id"], "org.a.B");
        assert_eq!(value["apps"].as_array().unwrap().len(), 1);
        let entries: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn oversized_file_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.txt");
        fs::write(&path, "a".repeat(MAX_SELECTION_BYTES + 1)).unwrap();
        assert!(matches!(
            load_selection(&path, &default_remote()),
            Err(SelectionError::TooLarge { .. })
        ));
    }
}
