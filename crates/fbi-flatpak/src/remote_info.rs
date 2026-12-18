//! Parser for `flatpak remote-info [--show-permissions]`.

use fbi_core::{AppId, RemoteInfo};

/// Parse human-readable size strings such as `42.3 MB` into bytes.
pub fn parse_size(value: &str) -> Option<u64> {
    let trimmed = value.trim();
    let mut parts = trimmed.split_whitespace();
    let number: f64 = parts.next()?.parse().ok()?;
    let unit = parts.next().unwrap_or("B").to_lowercase();
    let multiplier: f64 = match unit.as_str() {
        "b" | "bytes" => 1.0,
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

/// Parse `flatpak remote-info --show-permissions <remote> <app>`.
/// Unknown or missing fields stay `None` (degrade to "unknown").
pub fn parse_remote_info(output: &str, expected: &AppId) -> RemoteInfo {
    let mut info = RemoteInfo {
        app_id: Some(expected.clone()),
        ..RemoteInfo::default()
    };
    let mut in_permissions = false;
    for raw_line in output.lines() {
        let line = raw_line.trim_end();
        if line.trim().is_empty() {
            in_permissions = false;
            continue;
        }
        let trimmed = line.trim();
        if in_permissions {
            if trimmed.starts_with("--") || trimmed.starts_with('-') {
                for token in trimmed.split_whitespace() {
                    if token.starts_with('-') {
                        info.permissions.push(token.to_owned());
                    }
                }
                continue;
            }
            let is_new_key =
                line.chars().next().is_some_and(|c| !c.is_whitespace()) && line.contains(':');
            if !is_new_key {
                in_permissions = false;
                continue;
            }
            in_permissions = false;
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        let key_lower = key.trim().to_lowercase();
        let value = value.trim();
        match key_lower.as_str() {
            "permissions" => {
                in_permissions = true;
                for token in value.split_whitespace() {
                    if token.starts_with('-') {
                        info.permissions.push(token.to_owned());
                    }
                }
            }
            "id" | "application" => {
                if let Ok(id) = AppId::parse(value) {
                    info.app_id = Some(id);
                }
            }
            "version" => info.version = non_empty(value),
            "branch" => info.branch = non_empty(value),
            "arch" => info.arch = non_empty(value),
            "download size" => info.download_size = parse_size(value),
            "installed size" => info.installed_size = parse_size(value),
            "runtime" => info.runtime = non_empty(value),
            "end-of-life" | "end of life" => info.end_of_life = non_empty(value),
            _ => {}
        }
    }
    info.permissions.sort();
    info.permissions.dedup();
    info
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

    #[test]
    fn parses_sizes() {
        assert_eq!(parse_size("42.3 MB"), Some(42_300_000));
        assert_eq!(parse_size("1.5 kB"), Some(1_500));
        assert_eq!(parse_size("512 B"), Some(512));
        assert_eq!(parse_size("nonsense"), None);
    }

    #[test]
    fn parses_rich_and_sparse_remote_info() {
        let id = AppId::parse("org.gimp.GIMP").unwrap();
        let rich = "Ref: app/org.gimp.GIMP/x86_64/stable\n\
                    ID: org.gimp.GIMP\n\
                    Arch: x86_64\n\
                    Branch: stable\n\
                    Version: 2.10.38\n\
                    Download Size: 42.3 MB\n\
                    Installed Size: 150.2 MB\n\
                    Runtime: org.gnome.Platform/x86_64/46\n\
                    End-of-life: replaced\n\
                    Permissions:\n\
                        --socket=wayland\n\
                        --filesystem=host\n\
                        --device=dri\n";
        let info = parse_remote_info(rich, &id);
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
        assert_eq!(
            info.permissions,
            vec!["--device=dri", "--filesystem=host", "--socket=wayland"]
        );

        let sparse = parse_remote_info("ID: org.gimp.GIMP\n", &id);
        assert!(sparse.version.is_none());
        assert!(sparse.download_size.is_none());
        assert!(sparse.permissions.is_empty());
    }
}
