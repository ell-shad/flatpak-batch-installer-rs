//! Parser and inspection helpers for `.flatpakrepo` files (REVIEW-ROADMAP R1).
//!
//! `.flatpakrepo` files are INI-like keyfiles. Only the fields shown before
//! adding a remote are extracted; the file is untrusted input and is size and
//! length capped.

use fbi_core::AppId;
use sha2::{Digest, Sha256};

pub const MAX_FLATPAKREPO_BYTES: usize = 256 * 1024;
pub const MAX_FLATPAKREF_BYTES: usize = 256 * 1024;
const MAX_FIELD_CHARS: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatpakrepoInfo {
    pub title: Option<String>,
    pub url: Option<String>,
    pub runtime: Option<String>,
    pub comment: Option<String>,
    pub gpg_key_present: bool,
    /// SHA-256 of the decoded GPG key bytes, lowercase hex.
    pub gpg_key_sha256: Option<String>,
    /// The raw file text (bounded), used to add the remote from a local file.
    pub raw: String,
}

fn unescape_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('s') => out.push(' '),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn clean_field(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(MAX_FIELD_CHARS).collect())
}

/// Parse a `.flatpakrepo` file. Rejects input larger than 256 KiB and files
/// without any recognized field.
pub fn parse_flatpakrepo(input: &str) -> Result<FlatpakrepoInfo, String> {
    if input.len() > MAX_FLATPAKREPO_BYTES {
        return Err(format!(
            "the .flatpakrepo file is too large (limit {MAX_FLATPAKREPO_BYTES} bytes)"
        ));
    }
    if input.contains('\0') {
        return Err("the .flatpakrepo file contains invalid data".to_owned());
    }
    let mut section = String::new();
    let mut title = None;
    let mut url = None;
    let mut runtime = None;
    let mut comment = None;
    let mut gpg_key: Option<String> = None;
    let mut recognized = false;
    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed[1..trimmed.len() - 1].trim().to_lowercase();
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim().to_lowercase();
        let value = unescape_value(value.trim());
        if section != "flatpak repo" && section != "flatpakrepo" {
            continue;
        }
        recognized = true;
        match key.as_str() {
            "title" => title = clean_field(&value),
            "url" => url = clean_field(&value),
            "runtime" => runtime = clean_field(&value),
            "comment" => comment = clean_field(&value),
            "gpgkey" => {
                let cleaned = value.trim();
                if !cleaned.is_empty() {
                    gpg_key = Some(cleaned.to_owned());
                }
            }
            _ => {}
        }
    }
    if !recognized {
        return Err("the file has no [Flatpak Repo] fields".to_owned());
    }
    let gpg_key_present = gpg_key.is_some();
    let gpg_key_sha256 = gpg_key.map(|key| {
        let digest = Sha256::digest(key.as_bytes());
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    });
    Ok(FlatpakrepoInfo {
        title,
        url,
        runtime,
        comment,
        gpg_key_present,
        gpg_key_sha256,
        raw: input.to_owned(),
    })
}

/// Preview of a `.flatpakref` file (R6). The app reviews the URL, remote and
/// key before it adds the app to the selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatpakrefInfo {
    pub app_id: Option<AppId>,
    pub name: Option<String>,
    pub title: Option<String>,
    pub url: Option<String>,
    pub runtime_repo: Option<String>,
    pub gpg_key_present: bool,
    pub gpg_key_sha256: Option<String>,
    pub is_runtime: bool,
}

pub fn parse_flatpakref(input: &str) -> Result<FlatpakrefInfo, String> {
    if input.len() > MAX_FLATPAKREF_BYTES {
        return Err(format!(
            "the .flatpakref file is too large (limit {MAX_FLATPAKREF_BYTES} bytes)"
        ));
    }
    if input.contains('\0') {
        return Err("the .flatpakref file contains invalid data".to_owned());
    }
    let mut section = String::new();
    let mut app_id = None;
    let mut name = None;
    let mut title = None;
    let mut url = None;
    let mut runtime_repo = None;
    let mut gpg_key: Option<String> = None;
    let mut is_runtime = false;
    let mut recognized = false;
    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed[1..trimmed.len() - 1].trim().to_lowercase();
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        if section != "flatpak ref" && section != "flatpakref" {
            continue;
        }
        recognized = true;
        let value = unescape_value(value.trim());
        match key.trim().to_lowercase().as_str() {
            "name" => {
                let cleaned = clean_field(&value);
                app_id = cleaned.as_deref().and_then(|raw| AppId::parse(raw).ok());
                name = cleaned;
            }
            "title" => title = clean_field(&value),
            "url" => url = clean_field(&value),
            "runtimerepo" => runtime_repo = clean_field(&value),
            "isruntime" => is_runtime = value.trim().eq_ignore_ascii_case("true"),
            "gpgkey" => {
                let cleaned = value.trim();
                if !cleaned.is_empty() {
                    gpg_key = Some(cleaned.to_owned());
                }
            }
            _ => {}
        }
    }
    if !recognized {
        return Err("the file has no [Flatpak Ref] fields".to_owned());
    }
    let gpg_key_present = gpg_key.is_some();
    let gpg_key_sha256 = gpg_key.map(|key| {
        let digest = Sha256::digest(key.as_bytes());
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    });
    Ok(FlatpakrefInfo {
        app_id,
        name,
        title,
        url,
        runtime_repo,
        gpg_key_present,
        gpg_key_sha256,
        is_runtime,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn parses_repo_fields_and_hashes_the_key() {
        let text = "[Flatpak Repo]\nTitle=Example Repo\nUrl=https://example.org/repo/\nRuntime=org.example.Platform/x86_64/stable\nComment=Test & demo\nGPGKey=mQENBF\\nline2\\n\n";
        let info = parse_flatpakrepo(text).unwrap();
        assert_eq!(info.title.as_deref(), Some("Example Repo"));
        assert_eq!(info.url.as_deref(), Some("https://example.org/repo/"));
        assert_eq!(
            info.runtime.as_deref(),
            Some("org.example.Platform/x86_64/stable")
        );
        assert_eq!(info.comment.as_deref(), Some("Test & demo"));
        assert!(info.gpg_key_present);
        let digest = info.gpg_key_sha256.unwrap();
        assert_eq!(digest.len(), 64);
        assert!(digest.chars().all(|c| c.is_ascii_hexdigit()));

        let no_key =
            parse_flatpakrepo("[Flatpak Repo]\nTitle=No Key\nUrl=https://example.org/repo/\n")
                .unwrap();
        assert!(!no_key.gpg_key_present);
        assert_eq!(no_key.gpg_key_sha256, None);
    }

    #[test]
    fn rejects_oversized_and_unrecognized_files() {
        assert!(parse_flatpakrepo("not a keyfile").is_err());
        let huge = format!(
            "[Flatpak Repo]\nTitle={}\n",
            "a".repeat(MAX_FLATPAKREPO_BYTES)
        );
        assert!(parse_flatpakrepo(&huge).is_err());
        assert!(parse_flatpakrepo("[Flatpak Repo]\nTitle=a\0b\n").is_err());
    }

    #[test]
    fn parses_flatpakref_preview() {
        let text = "[Flatpak Ref]\nName=org.gnome.Calculator\nTitle=Calculator\nUrl=https://dl.flathub.org/repo/\nRuntimeRepo=https://dl.flathub.org/repo/flathub.flatpakrepo\nGPGKey=abc\\ndef\nIsRuntime=false\n";
        let info = parse_flatpakref(text).unwrap();
        assert_eq!(info.app_id.unwrap().as_str(), "org.gnome.Calculator");
        assert_eq!(info.title.as_deref(), Some("Calculator"));
        assert_eq!(info.url.as_deref(), Some("https://dl.flathub.org/repo/"));
        assert_eq!(
            info.runtime_repo.as_deref(),
            Some("https://dl.flathub.org/repo/flathub.flatpakrepo")
        );
        assert!(info.gpg_key_present);
        assert_eq!(info.gpg_key_sha256.unwrap().len(), 64);
        assert!(!info.is_runtime);

        let bad = parse_flatpakref("[Flatpak Ref]\nName=--assumeyes\n");
        assert!(bad.unwrap().app_id.is_none());
        assert!(parse_flatpakref("plain text").is_err());
    }
}
