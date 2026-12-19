//! Parsers for Flatpak column output.

use fbi_core::{AppEntry, AppId, Installation, InstalledRef, RefKind};

use crate::remote_info::parse_size;

/// Parse `flatpak remote-ls --columns=application,name,description,version,download-size`.
/// Rows with invalid app IDs are skipped.
pub fn parse_catalog(output: &str) -> Vec<AppEntry> {
    let mut rows = Vec::new();
    for line in output.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.split('\t');
        let Some(raw_id) = parts.next() else {
            continue;
        };
        let Some(raw_name) = parts.next() else {
            continue;
        };
        let raw_summary = parts.next().unwrap_or("");
        let raw_version = parts.next().unwrap_or("");
        let raw_download_size = parts.next().unwrap_or("");
        let Ok(app_id) = AppId::parse(raw_id.trim()) else {
            continue;
        };
        let version = raw_version.trim();
        rows.push(AppEntry {
            app_id,
            name: raw_name.trim().to_owned(),
            summary: raw_summary.trim().to_owned(),
            category: None,
            version: (!version.is_empty()).then(|| version.to_owned()),
            download_size: parse_size(raw_download_size),
            icon: None,
        });
    }
    rows
}

/// Parse `flatpak list --app --columns=application,name,version,origin,arch,branch`.
pub fn parse_installed(output: &str, installation: &Installation) -> Vec<InstalledRef> {
    let mut rows = Vec::new();
    for line in output.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        let Some(raw_id) = parts.first() else {
            continue;
        };
        let Ok(app_id) = AppId::parse(raw_id.trim()) else {
            continue;
        };
        let field = |index: usize| parts.get(index).map(|s| s.trim()).unwrap_or("");
        let origin = field(3);
        rows.push(InstalledRef {
            installation: installation.clone(),
            kind: RefKind::App,
            app_id,
            name: field(1).to_owned(),
            version: field(2).to_owned(),
            origin: if origin.is_empty() {
                None
            } else {
                Some(origin.to_owned())
            },
            arch: field(4).to_owned(),
            branch: field(5).to_owned(),
        });
    }
    rows
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn parses_catalog_and_skips_invalid_rows() {
        let rows = parse_catalog(
            "org.gimp.GIMP\tGIMP\tImage editor\n\
             --assumeyes\tBad\tS\n\
             bad-no-tab\n\
             org.videolan.VLC\tVLC\tPlayer\t3.0.20\t35.4 MB\n",
        );
        let ids: Vec<_> = rows.iter().map(|r| r.app_id.as_str()).collect();
        assert_eq!(ids, vec!["org.gimp.GIMP", "org.videolan.VLC"]);
        assert_eq!(rows[0].name, "GIMP");
        assert_eq!(rows[0].summary, "Image editor");
        assert!(rows[0].category.is_none());
        assert_eq!(rows[0].version, None);
        assert_eq!(rows[0].download_size, None);
        assert_eq!(rows[1].version.as_deref(), Some("3.0.20"));
        assert!(rows[1].download_size.is_some());
    }

    #[test]
    fn parses_installed_rows_with_identity() {
        let installation = Installation::System;
        let rows = parse_installed(
            "org.gimp.GIMP\tGIMP\t2.10\tflathub\tx86_64\tstable\n\
             --evil\tBad\t1\tflathub\tx86_64\tstable\n\
             org.a.B\tApp B\t1.0\n",
            &installation,
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].installation, Installation::System);
        assert_eq!(rows[0].kind, RefKind::App);
        assert_eq!(rows[0].origin.as_deref(), Some("flathub"));
        assert_eq!(rows[0].arch, "x86_64");
        assert_eq!(rows[0].branch, "stable");
        assert_eq!(rows[1].origin, None);
        assert_eq!(rows[1].arch, "");
    }
}
