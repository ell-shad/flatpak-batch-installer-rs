//! Parsers for `flatpak remote-info` and metadata output.

use fbi_core::{AppId, RemoteInfo};

/// Parse human-readable size strings such as `42.3 MB` into bytes.
/// Accepts singular `byte` and non-breaking spaces.
pub fn parse_size(value: &str) -> Option<u64> {
    let normalized = value.replace(['\u{a0}', '\u{202f}'], " ");
    let trimmed = normalized.trim();
    let mut parts = trimmed.split_whitespace();
    let number: f64 = parts.next()?.parse().ok()?;
    let unit = parts.next().unwrap_or("B").to_lowercase();
    let multiplier: f64 = match unit.as_str() {
        "b" | "byte" | "bytes" => 1.0,
        "kb" | "kib" => 1_000.0,
        "mb" | "mib" => 1_000_000.0,
        "gb" | "gib" => 1_000_000_000.0,
        "tb" | "tib" => 1_000_000_000_000.0,
        _ => return None,
    };
    if !number.is_finite() || number < 0.0 {
        return None;
    }
    Some((number * multiplier) as u64)
}

/// Parse `flatpak remote-info <remote> <app>`.
/// Flatpak 1.14 and 1.16 print `Download:` and `Installed:`; newer versions
/// print `Download Size:` and `Installed Size:`. Both spellings are accepted.
/// Unknown or missing fields stay `None` (degrade to "unknown").
pub fn parse_remote_info(output: &str, expected: &AppId) -> RemoteInfo {
    let mut info = RemoteInfo {
        app_id: Some(expected.clone()),
        ..RemoteInfo::default()
    };
    for raw_line in output.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('-') {
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        let key_lower = key.trim().to_lowercase();
        let value = value.trim();
        match key_lower.as_str() {
            "id" | "application" => {
                if let Ok(id) = AppId::parse(value) {
                    info.app_id = Some(id);
                }
            }
            "version" => info.version = non_empty(value),
            "branch" => info.branch = non_empty(value),
            "arch" => info.arch = non_empty(value),
            "download" | "download size" => info.download_size = parse_size(value),
            "installed" | "installed size" => info.installed_size = parse_size(value),
            "runtime" => info.runtime = non_empty(value),
            "end-of-life" | "end of life" => info.end_of_life = non_empty(value),
            _ => {}
        }
    }
    info
}

/// Build a `RemoteInfo` from the normal listing plus the metadata call result.
pub fn merge_metadata(listing: RemoteInfo, metadata: &str) -> RemoteInfo {
    RemoteInfo {
        permission_state: crate::metadata::parse_metadata_state(metadata),
        ..listing
    }
}

fn non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use fbi_core::PermissionState;

    #[test]
    fn parses_sizes() {
        assert_eq!(parse_size("42.3 MB"), Some(42_300_000));
        assert_eq!(parse_size("1.5 kB"), Some(1_500));
        assert_eq!(parse_size("512 B"), Some(512));
        assert_eq!(parse_size("1 byte"), Some(1));
        assert_eq!(parse_size("42.3\u{a0}MB"), Some(42_300_000));
        assert_eq!(parse_size("nonsense"), None);
    }

    #[test]
    fn parses_flatpak_114_and_116_labels() {
        let id = AppId::parse("org.gimp.GIMP").unwrap();
        let output = "Ref: app/org.gimp.GIMP/x86_64/stable\n\
                      ID: org.gimp.GIMP\n\
                      Arch: x86_64\n\
                      Branch: stable\n\
                      Version: 2.10.38\n\
                      Download: 42.3 MB\n\
                      Installed: 150.2 MB\n\
                      Runtime: org.gnome.Platform/x86_64/46\n\
                      End-of-life: replaced\n";
        let info = parse_remote_info(output, &id);
        assert_eq!(info.version.as_deref(), Some("2.10.38"));
        assert_eq!(info.branch.as_deref(), Some("stable"));
        assert_eq!(info.arch.as_deref(), Some("x86_64"));
        assert_eq!(info.download_size, Some(42_300_000));
        assert_eq!(info.installed_size, Some(150_200_000));
        assert_eq!(
            info.runtime.as_deref(),
            Some("org.gnome.Platform/x86_64/46")
        );
        assert_eq!(info.end_of_life.as_deref(), Some("replaced"));

        // Unreleased label spelling stays accepted.
        let long = "ID: org.gimp.GIMP\nDownload Size: 42.3 MB\nInstalled Size: 150.2 MB\n";
        let info = parse_remote_info(long, &id);
        assert_eq!(info.download_size, Some(42_300_000));
        assert_eq!(info.installed_size, Some(150_200_000));

        let sparse = parse_remote_info("ID: org.gimp.GIMP\n", &id);
        assert!(sparse.version.is_none());
        assert!(sparse.download_size.is_none());
    }

    #[test]
    fn metadata_merge_sets_known_or_unknown_permissions() {
        let id = AppId::parse("org.gimp.GIMP").unwrap();
        let listing = parse_remote_info("ID: org.gimp.GIMP\n", &id);
        let known = merge_metadata(listing.clone(), "[Context]\nsockets=x11;\ndevices=all;\n");
        let PermissionState::Known(perms) = &known.permission_state else {
            panic!("expected known permissions");
        };
        assert_eq!(perms.sockets, vec!["x11"]);
        assert_eq!(perms.devices, vec!["all"]);
        let unknown = merge_metadata(listing, "not a keyfile");
        assert!(matches!(
            unknown.permission_state,
            PermissionState::Unknown { .. }
        ));
    }
}
