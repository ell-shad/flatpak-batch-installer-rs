//! Keyfile parser for app metadata (`flatpak remote-info --show-metadata`).

use fbi_core::{PermissionState, Permissions};

/// Size cap for metadata text (256 KiB).
pub const MAX_METADATA_BYTES: usize = 256 * 1024;
const MAX_VALUE_LEN: usize = 4096;
const MAX_ENTRIES: usize = 256;
const MAX_ENTRY_LEN: usize = 512;

fn split_list(value: &str, entries: &mut Vec<String>) {
    for entry in value.split(';') {
        let entry = entry.trim();
        if entry.is_empty() || entry.starts_with('!') || entries.len() >= MAX_ENTRIES {
            continue;
        }
        let entry: String = entry.chars().take(MAX_ENTRY_LEN).collect();
        if !entries.contains(&entry) {
            entries.push(entry);
        }
    }
}

fn push_entry(entries: &mut Vec<String>, entry: String) {
    if entries.len() < MAX_ENTRIES && !entries.contains(&entry) {
        entries.push(entry);
    }
}

/// Parse the relevant groups of an app metadata keyfile. Unknown groups are
/// ignored. Returns an error when the input is not keyfile data.
pub fn parse_metadata(input: &str) -> Result<Permissions, String> {
    if input.len() > MAX_METADATA_BYTES {
        return Err(format!(
            "metadata is too large ({} bytes; limit {MAX_METADATA_BYTES})",
            input.len()
        ));
    }
    let mut permissions = Permissions::default();
    let mut group: Option<String> = None;
    let mut saw_group = false;
    for raw_line in input.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            let name = rest.strip_suffix(']').unwrap_or(rest).trim();
            saw_group = true;
            group = Some(name.to_owned());
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() || key.starts_with('!') {
            continue;
        }
        let value: String = value.trim().chars().take(MAX_VALUE_LEN).collect();
        match group.as_deref() {
            Some("Context") => match key {
                "shared" => split_list(&value, &mut permissions.shared),
                "sockets" => split_list(&value, &mut permissions.sockets),
                "devices" => split_list(&value, &mut permissions.devices),
                "features" => split_list(&value, &mut permissions.features),
                "filesystems" => split_list(&value, &mut permissions.filesystems),
                "persistent" => split_list(&value, &mut permissions.persistent),
                _ => {}
            },
            Some("Session Bus Policy") | Some("System Bus Policy") => {
                let policy = value.to_lowercase();
                if policy.is_empty() || key.len() > MAX_ENTRY_LEN {
                    continue;
                }
                let entry = format!("{key}={policy}");
                if group.as_deref() == Some("Session Bus Policy") {
                    push_entry(&mut permissions.session_bus, entry);
                } else {
                    push_entry(&mut permissions.system_bus, entry);
                }
            }
            Some("Environment") => {
                let entry: String = format!("{key}={value}")
                    .chars()
                    .take(MAX_ENTRY_LEN)
                    .collect();
                push_entry(&mut permissions.environment, entry);
            }
            _ => {}
        }
    }
    if !saw_group {
        return Err("metadata has no keyfile groups".to_owned());
    }
    Ok(permissions)
}

/// Parse metadata output into a permission state. A parse failure becomes
/// `Unknown` with the reason, never an empty permission list.
pub fn parse_metadata_state(output: &str) -> PermissionState {
    if output.trim().is_empty() {
        return PermissionState::Unknown {
            reason: "metadata output was empty".to_owned(),
        };
    }
    match parse_metadata(output) {
        Ok(permissions) => PermissionState::Known(permissions),
        Err(reason) => PermissionState::Unknown { reason },
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn parses_lab_app_metadata_groups() {
        let text = "[Application]\nname=org.example.App\nruntime=org.example.Platform/x86_64/1\n\n\
                    [Context]\nshared=network;\nsockets=x11;session-bus;\nfilesystems=host;!home;\n\
                    devices=all;\nfeatures=devel;\npersistent=~/.var/app/org.example.App;\n\n\
                    [Session Bus Policy]\norg.freedesktop.Flatpak=talk\n!org.blocked.Service=talk\n\n\
                    [System Bus Policy]\norg.freedesktop.login1=own\n\n\
                    [Environment]\nFOO=bar\n\n[Unknown Group]\nsockets=bad;";
        let parsed = parse_metadata(text).unwrap();
        assert_eq!(parsed.shared, vec!["network"]);
        assert_eq!(parsed.sockets, vec!["x11", "session-bus"]);
        assert_eq!(parsed.filesystems, vec!["host"]);
        assert_eq!(parsed.devices, vec!["all"]);
        assert_eq!(parsed.features, vec!["devel"]);
        assert_eq!(parsed.persistent, vec!["~/.var/app/org.example.App"]);
        assert_eq!(
            parsed.session_bus,
            vec!["org.freedesktop.Flatpak=talk".to_owned()]
        );
        assert_eq!(parsed.system_bus, vec!["org.freedesktop.login1=own"]);
        assert_eq!(parsed.environment, vec!["FOO=bar"]);
    }

    #[test]
    fn rejects_oversized_and_non_keyfile_input() {
        let big = format!("[Context]\nshared={}\n", "a".repeat(MAX_METADATA_BYTES));
        assert!(parse_metadata(&big).is_err());
        assert!(matches!(
            parse_metadata_state("error: not metadata"),
            PermissionState::Unknown { .. }
        ));
        assert!(matches!(
            parse_metadata_state(""),
            PermissionState::Unknown { .. }
        ));
    }
}
