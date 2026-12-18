//! Selection file import/export (.txt and .json), compatible with Python 0.7.

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::Path;

use crate::app_id::AppId;

pub const MAX_SELECTION_BYTES: usize = 1024 * 1024;
pub const MAX_SELECTION_ENTRIES: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoadedSelection {
    pub ids: Vec<AppId>,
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
        "JSON selection file must contain an array of app IDs or an object {{\"schema\": 1, \"apps\": [...]}}"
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

/// Load a selection file. Accepts the legacy JSON array of strings, a versioned
/// `{"schema": 1, "apps": [...]}` object, and plain text (one ID per line,
/// `#` comments). Invalid entries are skipped and counted.
pub fn load_selection(path: &Path) -> Result<LoadedSelection, SelectionError> {
    let size = fs::metadata(path)?.len() as usize;
    if size > MAX_SELECTION_BYTES {
        return Err(SelectionError::TooLarge {
            size,
            limit: MAX_SELECTION_BYTES,
        });
    }
    let content = fs::read_to_string(path)?;
    parse_selection(&content, is_json_path(path))
}

/// Parse selection content without touching the filesystem.
pub fn parse_selection(content: &str, json: bool) -> Result<LoadedSelection, SelectionError> {
    let mut skipped = 0usize;
    let mut raw: Vec<String> = Vec::new();
    if json {
        let value: serde_json::Value =
            serde_json::from_str(content).map_err(|err| SelectionError::InvalidJson {
                message: err.to_string(),
                line: err.line(),
                column: err.column(),
            })?;
        let items = match value {
            serde_json::Value::Array(items) => items,
            serde_json::Value::Object(mut map)
                if map.get("schema").and_then(|v| v.as_u64()) == Some(1) =>
            {
                match map.remove("apps") {
                    Some(serde_json::Value::Array(items)) => items,
                    _ => return Err(SelectionError::WrongShape),
                }
            }
            _ => return Err(SelectionError::WrongShape),
        };
        for item in items {
            match item {
                serde_json::Value::String(s) => raw.push(s),
                _ => skipped += 1,
            }
        }
    } else {
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            raw.push(trimmed.to_owned());
        }
    }

    if raw.len() > MAX_SELECTION_ENTRIES {
        return Err(SelectionError::TooManyEntries(MAX_SELECTION_ENTRIES));
    }

    let mut seen: HashSet<AppId> = HashSet::new();
    let mut ids: Vec<AppId> = Vec::new();
    for candidate in raw {
        let trimmed = candidate.trim();
        if trimmed.is_empty() {
            skipped += 1;
            continue;
        }
        match AppId::parse(trimmed) {
            Ok(app_id) => {
                if seen.insert(app_id.clone()) {
                    ids.push(app_id);
                }
            }
            Err(_) => skipped += 1,
        }
    }
    Ok(LoadedSelection { ids, skipped })
}

/// Save selection atomically (temp file in the same directory + rename).
/// `.json` files are written as the legacy JSON array of strings; other
/// extensions are written as one ID per line. Duplicates are removed.
pub fn save_selection(path: &Path, app_ids: &[AppId]) -> Result<(), SelectionError> {
    let mut seen: HashSet<&AppId> = HashSet::new();
    let mut unique: Vec<&AppId> = Vec::new();
    for id in app_ids {
        if seen.insert(id) {
            unique.push(id);
        }
    }

    let text = if is_json_path(path) {
        let ids: Vec<&str> = unique.iter().map(|id| id.as_str()).collect();
        let mut text = serde_json::to_string_pretty(&ids)
            .map_err(|err| SelectionError::Io(err.to_string()))?;
        text.push('\n');
        text
    } else {
        let mut text = String::new();
        for id in &unique {
            text.push_str(id.as_str());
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

    #[test]
    fn text_round_trip_dedupes_and_ignores_comments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sel.txt");
        let ids = vec![
            AppId::parse("org.b.App").unwrap(),
            AppId::parse("org.a.App").unwrap(),
            AppId::parse("org.b.App").unwrap(),
        ];
        save_selection(&path, &ids).unwrap();
        let content = fs::read_to_string(&path).unwrap();
        assert_eq!(content, "org.b.App\norg.a.App\n");
        let loaded = load_selection(&path).unwrap();
        assert_eq!(loaded.ids, vec![ids[0].clone(), ids[1].clone()]);
        assert_eq!(loaded.skipped, 0);

        fs::write(&path, "# comment\norg.a.App\n\norg.c.D\n").unwrap();
        let loaded = load_selection(&path).unwrap();
        assert_eq!(loaded.ids.len(), 2);
        assert_eq!(loaded.skipped, 0);
    }

    #[test]
    fn drops_invalid_text_ids_and_counts_them() {
        let content = "--assumeyes\n; rm -rf ~\n\norg.valid.App\n";
        let loaded = parse_selection(content, false).unwrap();
        assert_eq!(
            loaded.ids.iter().map(AppId::as_str).collect::<Vec<_>>(),
            vec!["org.valid.App"]
        );
        assert_eq!(loaded.skipped, 2);
    }

    #[test]
    fn json_legacy_array_and_versioned_object() {
        let legacy =
            parse_selection("[\"org.a.B\", \"org.c.D\", \"--bad\", 5, null]", true).unwrap();
        assert_eq!(legacy.ids.len(), 2);
        assert_eq!(legacy.skipped, 3);

        let versioned = parse_selection(
            "{\"schema\": 1, \"apps\": [\"org.a.B\", \"org.c.D\"]}",
            true,
        )
        .unwrap();
        assert_eq!(versioned.ids.len(), 2);
        assert_eq!(versioned.skipped, 0);
    }

    #[test]
    fn malformed_and_wrong_shape_json_errors() {
        match parse_selection("[\"org.a.B\"", true) {
            Err(SelectionError::InvalidJson { line, column, .. }) => {
                assert!(line >= 1);
                assert!(column >= 1);
            }
            other => panic!("unexpected: {other:?}"),
        }
        assert!(matches!(
            parse_selection("{\"not\": \"a list\"}", true),
            Err(SelectionError::WrongShape)
        ));
    }

    #[test]
    fn json_save_is_legacy_array_and_atomic() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sel.json");
        let ids = vec![
            AppId::parse("org.a.B").unwrap(),
            AppId::parse("org.a.B").unwrap(),
        ];
        save_selection(&path, &ids).unwrap();
        let parsed: Vec<String> =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed, vec!["org.a.B"]);
        let entries: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn oversized_file_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.txt");
        fs::write(&path, "a".repeat(MAX_SELECTION_BYTES + 1)).unwrap();
        assert!(matches!(
            load_selection(&path),
            Err(SelectionError::TooLarge { .. })
        ));
    }
}
