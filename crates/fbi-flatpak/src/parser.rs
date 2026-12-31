//! Parsers for Flatpak column output.

use fbi_core::{
    AppEntry, AppId, FullRef, Installation, InstalledRef, RefKind, RemoteName, RemoteSummary,
    UpdateCandidate,
};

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
            developer: None,
            license: None,
            homepage: None,
            screenshots: Vec::new(),
            remote: None,
        });
    }
    rows
}

/// Parse `flatpak list --app --columns=application,name,version,origin,arch,branch`.
pub fn parse_installed(output: &str, installation: &Installation) -> Vec<InstalledRef> {
    parse_installed_kind(output, installation, RefKind::App)
}

/// Parse `flatpak list --runtime --columns=application,name,version,origin,arch,branch`.
pub fn parse_runtimes(output: &str, installation: &Installation) -> Vec<InstalledRef> {
    parse_installed_kind(output, installation, RefKind::Runtime)
}

fn parse_installed_kind(
    output: &str,
    installation: &Installation,
    kind: RefKind,
) -> Vec<InstalledRef> {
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
            kind,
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

/// Parse `flatpak remote-ls <remote> --updates --app|--runtime
/// --columns=application,version,origin,arch,branch`. Rows with invalid IDs,
/// architectures or branches are skipped.
pub fn parse_updates(
    output: &str,
    installation: &Installation,
    kind: RefKind,
) -> Vec<UpdateCandidate> {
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
        let version = field(1);
        let origin = field(2);
        let Ok(reference) = FullRef::new(kind, app_id, field(3), field(4)) else {
            continue;
        };
        rows.push(UpdateCandidate {
            installation: installation.clone(),
            reference,
            version: (!version.is_empty()).then(|| version.to_owned()),
            origin: (!origin.is_empty()).then(|| origin.to_owned()),
        });
    }
    rows
}

/// Parse `flatpak remotes --show-disabled --columns=name,title,url,priority,subset,filter,options,homepage`.
/// Missing trailing columns are accepted; rows with invalid remote names are skipped.
pub fn parse_remotes(output: &str) -> Vec<RemoteSummary> {
    let mut rows = Vec::new();
    for line in output.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        let Some(raw_name) = parts.first() else {
            continue;
        };
        let Ok(name) = RemoteName::parse(raw_name.trim()) else {
            continue;
        };
        let field = |index: usize| parts.get(index).map(|s| s.trim()).unwrap_or("");
        let non_empty = |value: &str| (!value.is_empty()).then(|| value.to_owned());
        let title = field(1);
        let url = field(2);
        let options = non_empty(field(6));
        let disabled = options
            .as_deref()
            .is_some_and(|value| value.split([';', ',', ' ']).any(|part| part == "disabled"));
        rows.push(RemoteSummary {
            name,
            title: non_empty(title),
            url: non_empty(url),
            disabled,
            priority: non_empty(field(3)),
            subset: non_empty(field(4)),
            filter: non_empty(field(5)),
            options,
            homepage: non_empty(field(7)),
        });
    }
    rows
}

/// One remote app row with sizes from `remote-ls --columns=application,download-size,installed-size,runtime`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteAppSize {
    pub app_id: AppId,
    pub download_size: Option<u64>,
    pub installed_size: Option<u64>,
    pub runtime: Option<String>,
}

/// One remote runtime row with sizes from `remote-ls --runtime --columns=application,download-size,installed-size,arch,branch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRuntimeSize {
    pub app_id: AppId,
    pub arch: String,
    pub branch: String,
    pub installed_size: Option<u64>,
}

/// Parse `flatpak remote-ls <remote> --app --columns=application,download-size,installed-size,runtime`.
pub fn parse_remote_app_sizes(output: &str) -> Vec<RemoteAppSize> {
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
        let runtime = field(3);
        rows.push(RemoteAppSize {
            app_id,
            download_size: parse_size(field(1)),
            installed_size: parse_size(field(2)),
            runtime: (!runtime.is_empty()).then(|| runtime.to_owned()),
        });
    }
    rows
}

/// Parse `flatpak remote-ls <remote> --runtime --columns=application,download-size,installed-size,arch,branch`.
pub fn parse_remote_runtime_sizes(output: &str) -> Vec<RemoteRuntimeSize> {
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
        rows.push(RemoteRuntimeSize {
            app_id,
            arch: field(3).to_owned(),
            branch: field(4).to_owned(),
            installed_size: parse_size(field(2)),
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

        let runtimes = parse_runtimes(
            "org.freedesktop.Platform\tFreedesktop Platform\t24.08\tflathub\tx86_64\t24.08\n",
            &installation,
        );
        assert_eq!(runtimes.len(), 1);
        assert_eq!(runtimes[0].kind, RefKind::Runtime);
        assert_eq!(runtimes[0].app_id.as_str(), "org.freedesktop.Platform");
    }

    #[test]
    fn parses_updates_and_remotes() {
        let updates = parse_updates(
            "org.gimp.GIMP\t2.10.40\tflathub\tx86_64\tstable\n\
             --evil\t1\tflathub\tx86_64\tstable\n\
             org.videolan.VLC\t\t\tx86_64\tstable\n\
             org.bad.Arch\t1\tflathub\tx86 bad\tstable\n",
            &Installation::User,
            RefKind::App,
        );
        assert_eq!(updates.len(), 2);
        assert_eq!(updates[0].version.as_deref(), Some("2.10.40"));
        assert_eq!(updates[0].origin.as_deref(), Some("flathub"));
        assert_eq!(
            updates[0].reference.to_ref_string(),
            "app/org.gimp.GIMP/x86_64/stable"
        );
        assert_eq!(updates[1].version, None);
        assert_eq!(
            updates[1].reference.to_ref_string(),
            "app/org.videolan.VLC/x86_64/stable"
        );
        let runtimes = parse_updates(
            "org.freedesktop.Platform\t24.08.1\tflathub\tx86_64\t24.08\n",
            &Installation::User,
            RefKind::Runtime,
        );
        assert_eq!(
            runtimes[0].reference.to_ref_string(),
            "runtime/org.freedesktop.Platform/x86_64/24.08"
        );

        let remotes = parse_remotes(
            "flathub\tFlathub\thttps://dl.flathub.org/repo/\n\
             --bad\tBad\thttps://bad.invalid/\n\
             local\t\t\n",
        );
        assert_eq!(remotes.len(), 2);
        assert_eq!(remotes[0].name.as_str(), "flathub");
        assert_eq!(remotes[0].title.as_deref(), Some("Flathub"));
        assert_eq!(
            remotes[0].url.as_deref(),
            Some("https://dl.flathub.org/repo/")
        );
        assert_eq!(remotes[1].name.as_str(), "local");
        assert_eq!(remotes[1].title, None);
        assert_eq!(remotes[0].label(), "flathub (Flathub)");
        assert_eq!(remotes[1].label(), "local");
        assert!(!remotes[0].disabled);

        let detailed = parse_remotes(
            "flathub\tFlathub\thttps://dl.flathub.org/repo/\t1\t\t\tno-gpg-verify;filtered\thttps://flathub.org\n\
             beta\tBeta\thttps://dl.flathub.org/beta-repo/\t2\torg.example.App\t\tdisabled\t\n",
        );
        assert_eq!(detailed.len(), 2);
        assert_eq!(detailed[0].priority.as_deref(), Some("1"));
        assert!(detailed[0].no_gpg_verify());
        assert!(detailed[0].filtered());
        assert!(!detailed[0].disabled);
        assert_eq!(detailed[0].homepage.as_deref(), Some("https://flathub.org"));
        assert!(detailed[1].disabled);
        assert!(detailed[1].has_subset());
        assert!(!detailed[1].filtered());
    }
}
