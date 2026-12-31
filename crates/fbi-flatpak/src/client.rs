//! Flatpak CLI client. Commands are built only from typed values.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fbi_core::{
    AppEntry, AppId, FlatpakError, FullRef, Installation, InstalledRef, PermissionState, RefKind,
    RemoteInfo, RemoteName, RemoteSummary, Scope, UpdateCandidate, validate_remote_url,
};
use tokio::sync::mpsc;

use crate::errors::classify_flatpak_error;
use crate::errors::{is_missing_ref, is_unknown_option};
use crate::parser::{
    RemoteAppSize, RemoteRuntimeSize, parse_catalog, parse_installed, parse_remote_app_sizes,
    parse_remote_runtime_sizes, parse_remotes, parse_runtimes, parse_updates,
};
use crate::process::{
    CancelToken, CommandSpec, EngineEvent, StreamOutcome, run_capture, run_streaming,
};
use crate::remote_info::{merge_metadata, parse_remote_info};

pub const MAX_BATCH: usize = 1000;
const CATALOG_TIMEOUT: Duration = Duration::from_secs(180);
const LIST_TIMEOUT: Duration = Duration::from_secs(60);
const APPSTREAM_TIMEOUT: Duration = Duration::from_secs(300);
const VERSION_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_GRACE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct FlatpakClient {
    exe: PathBuf,
    remote: RemoteName,
    enrich_appstream: bool,
}

impl FlatpakClient {
    /// Discover the host `flatpak` executable (override with `FBI_FLATPAK_BIN`).
    pub fn discover() -> Self {
        let exe = std::env::var_os("FBI_FLATPAK_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("flatpak"));
        Self {
            exe,
            remote: RemoteName::flathub(),
            enrich_appstream: true,
        }
    }

    pub fn with_exe(exe: impl Into<PathBuf>) -> Self {
        Self {
            exe: exe.into(),
            remote: RemoteName::flathub(),
            enrich_appstream: true,
        }
    }

    pub fn with_remote(mut self, remote: RemoteName) -> Self {
        self.remote = remote;
        self
    }

    /// Skip local AppStream enrichment in `catalog`. Used by tests so that
    /// host metadata cannot change fixture output.
    pub fn without_appstream(mut self) -> Self {
        self.enrich_appstream = false;
        self
    }

    pub fn exe(&self) -> &Path {
        &self.exe
    }

    pub fn remote(&self) -> &RemoteName {
        &self.remote
    }

    fn spec(&self, args: Vec<OsString>) -> CommandSpec {
        CommandSpec::new(&self.exe)
            .args(args)
            .env("LC_ALL", "C.UTF-8")
            .env("LANGUAGE", "C")
    }

    /// `flatpak --version`; returns the version token (for example `1.16.0`).
    pub async fn version(&self) -> Result<String, FlatpakError> {
        let captured = run_capture(
            self.spec(vec![OsString::from("--version")]),
            VERSION_TIMEOUT,
        )
        .await?;
        if captured.exit_code != 0 {
            return Err(classify_flatpak_error(
                &captured.stderr,
                &Installation::System,
                &self.remote,
            ));
        }
        let line = captured.stdout.lines().next().unwrap_or("").trim();
        let token = line
            .split_whitespace()
            .find(|part| part.chars().next().is_some_and(|c| c.is_ascii_digit()))
            .unwrap_or(line);
        if token.is_empty() {
            return Err(FlatpakError::Parse(
                "empty flatpak version output".to_owned(),
            ));
        }
        Ok(token.to_owned())
    }

    /// Configured remote names for one installation.
    pub async fn remotes(&self, installation: &Installation) -> Result<Vec<String>, FlatpakError> {
        let args = remotes_args(installation)?;
        let captured = run_capture(self.spec(args), LIST_TIMEOUT).await?;
        if captured.exit_code != 0 {
            return Err(classify_flatpak_error(
                &captured.stderr,
                installation,
                &self.remote,
            ));
        }
        Ok(captured
            .stdout
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect())
    }

    /// Configured remotes with title and URL for one installation.
    pub async fn remote_summaries(
        &self,
        installation: &Installation,
    ) -> Result<Vec<RemoteSummary>, FlatpakError> {
        let args = remotes_detailed_args(installation)?;
        let captured = run_capture(self.spec(args), LIST_TIMEOUT).await?;
        if captured.exit_code != 0 {
            return Err(classify_flatpak_error(
                &captured.stderr,
                installation,
                &self.remote,
            ));
        }
        Ok(parse_remotes(&captured.stdout))
    }

    /// `flatpak remote-info` for one app; `Ok(None)` when the app/ref is not
    /// present in the remote. Permissions come from a separate
    /// `remote-info --show-metadata` call; a failure there becomes
    /// `PermissionState::Unknown` and never an empty permission list.
    pub async fn remote_info(
        &self,
        installation: &Installation,
        app_id: &AppId,
    ) -> Result<Option<RemoteInfo>, FlatpakError> {
        self.remote_info_with(installation, app_id, false).await
    }

    /// Like `remote_info`, but passes `--cached` so Flatpak does not refresh
    /// AppStream metadata again for every app.
    pub async fn remote_info_cached(
        &self,
        installation: &Installation,
        app_id: &AppId,
    ) -> Result<Option<RemoteInfo>, FlatpakError> {
        self.remote_info_with(installation, app_id, true).await
    }

    async fn remote_info_with(
        &self,
        installation: &Installation,
        app_id: &AppId,
        cached: bool,
    ) -> Result<Option<RemoteInfo>, FlatpakError> {
        let args = remote_info_args(installation, &self.remote, app_id, false, cached)?;
        let captured = run_capture(self.spec(args), LIST_TIMEOUT).await?;
        if captured.exit_code != 0 {
            if is_missing_ref(&captured.stderr) {
                return Ok(None);
            }
            if is_unknown_option(&captured.stderr) {
                return Err(FlatpakError::Other(captured.stderr.trim().to_owned()));
            }
            return Err(classify_flatpak_error(
                &captured.stderr,
                installation,
                &self.remote,
            ));
        }
        let listing = parse_remote_info(&captured.stdout, app_id);
        let meta_args = remote_info_args(installation, &self.remote, app_id, true, cached)?;
        let info = match run_capture(self.spec(meta_args), LIST_TIMEOUT).await {
            Ok(meta) if meta.exit_code == 0 => merge_metadata(listing, &meta.stdout),
            Ok(meta) => {
                let reason = meta.stderr.trim();
                let reason = if reason.is_empty() {
                    "flatpak remote-info --show-metadata failed".to_owned()
                } else {
                    reason.to_owned()
                };
                RemoteInfo {
                    permission_state: PermissionState::Unknown { reason },
                    ..listing
                }
            }
            Err(error) => RemoteInfo {
                permission_state: PermissionState::Unknown {
                    reason: error.to_string(),
                },
                ..listing
            },
        };
        Ok(Some(info))
    }

    /// Download and installed sizes for all apps in the remote, in one call.
    pub async fn app_sizes(
        &self,
        installation: &Installation,
    ) -> Result<Vec<RemoteAppSize>, FlatpakError> {
        let args = app_sizes_args(installation, &self.remote)?;
        let captured = run_capture(self.spec(args), LIST_TIMEOUT).await?;
        if captured.exit_code != 0 {
            return Err(classify_flatpak_error(
                &captured.stderr,
                installation,
                &self.remote,
            ));
        }
        Ok(parse_remote_app_sizes(&captured.stdout))
    }

    /// Installed sizes for all runtimes in the remote, in one call.
    pub async fn runtime_sizes(
        &self,
        installation: &Installation,
    ) -> Result<Vec<RemoteRuntimeSize>, FlatpakError> {
        let args = runtime_sizes_args(installation, &self.remote)?;
        let captured = run_capture(self.spec(args), LIST_TIMEOUT).await?;
        if captured.exit_code != 0 {
            return Err(classify_flatpak_error(
                &captured.stderr,
                installation,
                &self.remote,
            ));
        }
        Ok(parse_remote_runtime_sizes(&captured.stdout))
    }

    pub async fn catalog(
        &self,
        installation: &Installation,
    ) -> Result<Vec<AppEntry>, FlatpakError> {
        let args = catalog_args(installation, &self.remote)?;
        let captured = run_capture(self.spec(args), CATALOG_TIMEOUT).await?;
        if captured.exit_code != 0 {
            return Err(classify_flatpak_error(
                &captured.stderr,
                installation,
                &self.remote,
            ));
        }
        let mut rows = parse_catalog(&captured.stdout);
        if rows.is_empty() {
            let detail = captured.stderr.trim();
            let message = if detail.is_empty() {
                "Catalog is empty. AppStream metadata may be missing.".to_owned()
            } else {
                detail.to_owned()
            };
            return Err(FlatpakError::Other(message));
        }
        if self.enrich_appstream {
            let mut enriched = rows.clone();
            let installation = installation.clone();
            let remote = self.remote.clone();
            if let Ok(result) = tokio::task::spawn_blocking(move || {
                crate::appstream::enrich_catalog(&mut enriched, &installation, &remote);
                enriched
            })
            .await
            {
                rows = result;
            }
        }
        Ok(rows)
    }

    pub async fn installed(
        &self,
        installation: &Installation,
    ) -> Result<Vec<InstalledRef>, FlatpakError> {
        let args = installed_args(installation)?;
        let captured = run_capture(self.spec(args), LIST_TIMEOUT).await?;
        if captured.exit_code != 0 {
            return Err(classify_flatpak_error(
                &captured.stderr,
                installation,
                &self.remote,
            ));
        }
        Ok(parse_installed(&captured.stdout, installation))
    }

    /// Installed runtimes for one installation.
    pub async fn installed_runtimes(
        &self,
        installation: &Installation,
    ) -> Result<Vec<InstalledRef>, FlatpakError> {
        let args = runtimes_args(installation)?;
        let captured = run_capture(self.spec(args), LIST_TIMEOUT).await?;
        if captured.exit_code != 0 {
            return Err(classify_flatpak_error(
                &captured.stderr,
                installation,
                &self.remote,
            ));
        }
        Ok(parse_runtimes(&captured.stdout, installation))
    }

    /// Installed apps and runtimes in `self.remote` that have a pending update.
    pub async fn available_updates(
        &self,
        installation: &Installation,
    ) -> Result<Vec<UpdateCandidate>, FlatpakError> {
        self.available_updates_for(installation, &self.remote).await
    }

    /// Installed apps and runtimes with a pending update in one remote.
    pub async fn available_updates_for(
        &self,
        installation: &Installation,
        remote: &RemoteName,
    ) -> Result<Vec<UpdateCandidate>, FlatpakError> {
        let mut rows = Vec::new();
        for kind in [RefKind::App, RefKind::Runtime] {
            let args = updates_args(installation, remote, kind)?;
            let captured = run_capture(self.spec(args), LIST_TIMEOUT).await?;
            if captured.exit_code != 0 {
                return Err(classify_flatpak_error(
                    &captured.stderr,
                    installation,
                    remote,
                ));
            }
            rows.extend(parse_updates(&captured.stdout, installation, kind));
        }
        rows.sort_by(|a, b| a.reference.cmp(&b.reference));
        rows.dedup_by(|a, b| a.reference == b.reference);
        Ok(rows)
    }

    /// Add a remote with `--if-not-exists` (explicit user action only).
    pub async fn add_remote(
        &self,
        installation: &Installation,
        remote: &RemoteName,
        url: &str,
    ) -> Result<(), FlatpakError> {
        let args = add_remote_args(installation, remote, url)?;
        let captured = run_capture(self.spec(args), APPSTREAM_TIMEOUT).await?;
        if captured.exit_code != 0 {
            return Err(classify_flatpak_error(
                &captured.stderr,
                installation,
                remote,
            ));
        }
        Ok(())
    }

    /// Add a remote from a local `.flatpakrepo` file (R1).
    pub async fn add_remote_from_file(
        &self,
        installation: &Installation,
        remote: &RemoteName,
        repo_file: &Path,
    ) -> Result<(), FlatpakError> {
        let args = add_remote_file_args(installation, remote, repo_file)?;
        let captured = run_capture(self.spec(args), APPSTREAM_TIMEOUT).await?;
        if captured.exit_code != 0 {
            return Err(classify_flatpak_error(
                &captured.stderr,
                installation,
                remote,
            ));
        }
        Ok(())
    }

    /// Add a raw repository URL with a GPG key file (R1).
    pub async fn add_remote_with_key(
        &self,
        installation: &Installation,
        remote: &RemoteName,
        url: &str,
        gpg_key: &Path,
    ) -> Result<(), FlatpakError> {
        let args = add_remote_with_key_args(installation, remote, url, gpg_key)?;
        let captured = run_capture(self.spec(args), APPSTREAM_TIMEOUT).await?;
        if captured.exit_code != 0 {
            return Err(classify_flatpak_error(
                &captured.stderr,
                installation,
                remote,
            ));
        }
        Ok(())
    }

    /// Run `remote-ls <remote> --app --columns=application` and count valid app IDs.
    pub async fn verify_remote(
        &self,
        installation: &Installation,
        remote: &RemoteName,
    ) -> Result<usize, FlatpakError> {
        let args = verify_remote_args(installation, remote)?;
        let captured = run_capture(self.spec(args), LIST_TIMEOUT).await?;
        if captured.exit_code != 0 {
            return Err(classify_flatpak_error(
                &captured.stderr,
                installation,
                remote,
            ));
        }
        Ok(captured
            .stdout
            .lines()
            .map(str::trim)
            .filter(|line| AppId::parse(line).is_ok())
            .count())
    }

    /// Enable or disable a configured remote (R4).
    pub async fn set_remote_enabled(
        &self,
        installation: &Installation,
        remote: &RemoteName,
        enabled: bool,
    ) -> Result<(), FlatpakError> {
        let args = remote_enabled_args(installation, remote, enabled)?;
        let captured = run_capture(self.spec(args), APPSTREAM_TIMEOUT).await?;
        if captured.exit_code != 0 {
            return Err(classify_flatpak_error(
                &captured.stderr,
                installation,
                remote,
            ));
        }
        Ok(())
    }

    /// Change the URL of a configured remote (R4).
    pub async fn set_remote_url(
        &self,
        installation: &Installation,
        remote: &RemoteName,
        url: &str,
    ) -> Result<(), FlatpakError> {
        let args = remote_modify_args(installation, remote, url, None)?;
        let captured = run_capture(self.spec(args), APPSTREAM_TIMEOUT).await?;
        if captured.exit_code != 0 {
            return Err(classify_flatpak_error(
                &captured.stderr,
                installation,
                remote,
            ));
        }
        Ok(())
    }

    /// Add the default Flathub remote with `--if-not-exists`.
    pub async fn add_flathub(&self, installation: &Installation) -> Result<(), FlatpakError> {
        let remote = RemoteName::flathub();
        self.add_remote(
            installation,
            &remote,
            "https://dl.flathub.org/repo/flathub.flatpakrepo",
        )
        .await
    }

    /// Remove a remote. Use `force` only for repair.
    pub async fn remove_remote(
        &self,
        installation: &Installation,
        remote: &RemoteName,
        force: bool,
    ) -> Result<(), FlatpakError> {
        let args = remove_remote_args(installation, remote, force)?;
        let captured = run_capture(self.spec(args), APPSTREAM_TIMEOUT).await?;
        if captured.exit_code != 0 {
            return Err(classify_flatpak_error(
                &captured.stderr,
                installation,
                remote,
            ));
        }
        Ok(())
    }

    /// Repair the configured remote without deleting it. First retry the
    /// AppStream refresh. For a built-in remote whose URL matches a built-in
    /// entry, download its `.flatpakrepo` over HTTPS and update the remote in
    /// place with `remote-modify --url --gpg-import`. Any other remote is left
    /// unchanged and reported with manual steps. Explicit user action only.
    pub async fn repair_remote(&self, installation: &Installation) -> Result<(), FlatpakError> {
        if self.update_appstream(installation).await.is_ok() {
            return Ok(());
        }
        let summaries = self.remote_summaries(installation).await?;
        let Some(summary) = summaries.iter().find(|s| s.name == self.remote) else {
            return Err(FlatpakError::RemoteMissing {
                scope: installation.scope().unwrap_or(Scope::User),
                remote: self.remote.to_string(),
            });
        };
        let url = summary.url.clone().unwrap_or_default();
        let Some(builtin) = builtin_remote(self.remote.as_str(), &url) else {
            return Err(FlatpakError::RepairManual {
                remote: self.remote.to_string(),
                url,
                detail: "this remote is not a built-in remote, so it was not changed".to_owned(),
            });
        };
        let repo_text =
            crate::http::get_text(builtin.flatpakrepo_url, 64 * 1024, Duration::from_secs(15))
                .map_err(|error| {
                    FlatpakError::Network(format!(
                        "could not download {}.flatpakrepo: {error}",
                        builtin.name
                    ))
                })?;
        let Some(key) = extract_gpg_key(&repo_text) else {
            return Err(FlatpakError::Parse(format!(
                "{} has no valid GPGKey",
                builtin.flatpakrepo_url
            )));
        };
        let key_path = write_temp_key(&key)?;
        let result = self
            .modify_remote(installation, builtin.repo_url, &key_path)
            .await;
        let _ = std::fs::remove_file(&key_path);
        result?;
        self.update_appstream(installation).await
    }

    async fn modify_remote(
        &self,
        installation: &Installation,
        url: &str,
        key_path: &Path,
    ) -> Result<(), FlatpakError> {
        let args = remote_modify_args(installation, &self.remote, url, Some(key_path))?;
        let captured = run_capture(self.spec(args), APPSTREAM_TIMEOUT).await?;
        if captured.exit_code != 0 {
            return Err(classify_flatpak_error(
                &captured.stderr,
                installation,
                &self.remote,
            ));
        }
        Ok(())
    }

    pub async fn update_appstream(&self, installation: &Installation) -> Result<(), FlatpakError> {
        let args = update_appstream_args(installation, &self.remote)?;
        let captured = run_capture(self.spec(args), APPSTREAM_TIMEOUT).await?;
        if captured.exit_code != 0 {
            return Err(classify_flatpak_error(
                &captured.stderr,
                installation,
                &self.remote,
            ));
        }
        Ok(())
    }

    /// Batch install: one `flatpak install` command. No hard timeout; cancel
    /// with the token.
    pub async fn install(
        &self,
        installation: &Installation,
        ids: &[AppId],
        events: Option<mpsc::Sender<EngineEvent>>,
        cancel: CancelToken,
    ) -> Result<StreamOutcome, FlatpakError> {
        let args = install_args(installation, &self.remote, ids)?;
        run_streaming(self.spec(args), events, cancel, None, DEFAULT_GRACE).await
    }

    /// Batch uninstall for one installation using full refs. App data is
    /// preserved.
    pub async fn uninstall(
        &self,
        installation: &Installation,
        refs: &[FullRef],
        events: Option<mpsc::Sender<EngineEvent>>,
        cancel: CancelToken,
    ) -> Result<StreamOutcome, FlatpakError> {
        let args = uninstall_args(installation, refs)?;
        run_streaming(self.spec(args), events, cancel, None, DEFAULT_GRACE).await
    }

    /// Update all installed refs, or only `refs` when given, for one
    /// installation. Cancel with the token.
    pub async fn update(
        &self,
        installation: &Installation,
        refs: &[FullRef],
        events: Option<mpsc::Sender<EngineEvent>>,
        cancel: CancelToken,
    ) -> Result<StreamOutcome, FlatpakError> {
        let args = update_args(installation, refs)?;
        run_streaming(self.spec(args), events, cancel, None, DEFAULT_GRACE).await
    }
}

/// Build a copyable command line from typed argv (R7). No shell is used
/// when running; this is only text for the review dialog.
pub fn command_preview(args: &[OsString]) -> String {
    let mut out = String::from("flatpak");
    for arg in args {
        out.push(' ');
        let text = arg.to_string_lossy();
        let safe = !text.is_empty()
            && text.chars().all(|c| {
                c.is_ascii_alphanumeric()
                    || matches!(c, '-' | '_' | '.' | '/' | ':' | '=' | ',' | '+' | '@' | '%')
            });
        if safe {
            out.push_str(&text);
        } else {
            out.push('\'');
            out.push_str(&text.replace('\'', "'\\''"));
            out.push('\'');
        }
    }
    out
}

/// Equivalent `flatpak install` command for a reviewed plan (R7).
pub fn install_command_preview(
    installation: &Installation,
    remote: &RemoteName,
    ids: &[AppId],
) -> Result<String, FlatpakError> {
    Ok(command_preview(&install_args(installation, remote, ids)?))
}

pub fn remotes_args(installation: &Installation) -> Result<Vec<OsString>, FlatpakError> {
    let mut args = installation_args(installation)?;
    for arg in ["remotes", "--columns=name"] {
        args.push(OsString::from(arg));
    }
    Ok(args)
}

fn remotes_detailed_args(installation: &Installation) -> Result<Vec<OsString>, FlatpakError> {
    let mut args = installation_args(installation)?;
    for arg in [
        "remotes",
        "--show-disabled",
        "--columns=name,title,url,priority,subset,filter,options,homepage",
    ] {
        args.push(OsString::from(arg));
    }
    Ok(args)
}

/// Arguments for `remote-ls <remote> --app --columns=application` used to
/// verify a newly added remote (R2).
pub fn verify_remote_args(
    installation: &Installation,
    remote: &RemoteName,
) -> Result<Vec<OsString>, FlatpakError> {
    let mut args = installation_args(installation)?;
    for arg in [
        "remote-ls",
        remote.as_str(),
        "--app",
        "--columns=application",
    ] {
        args.push(OsString::from(arg));
    }
    Ok(args)
}

/// Add a remote from a local `.flatpakrepo` file (R1).
pub fn add_remote_file_args(
    installation: &Installation,
    remote: &RemoteName,
    repo_file: &Path,
) -> Result<Vec<OsString>, FlatpakError> {
    if repo_file.as_os_str().is_empty() || !repo_file.is_file() {
        return Err(FlatpakError::InvalidRef(
            "the .flatpakrepo file does not exist".to_owned(),
        ));
    }
    let mut args = installation_args(installation)?;
    args.push(OsString::from("remote-add"));
    args.push(OsString::from("--if-not-exists"));
    args.push(OsString::from(remote.as_str()));
    args.push(repo_file.as_os_str().to_os_string());
    Ok(args)
}

/// Add a raw repository URL with a GPG key file. `--no-gpg-verify` is never
/// generated (R1).
pub fn add_remote_with_key_args(
    installation: &Installation,
    remote: &RemoteName,
    url: &str,
    gpg_key: &Path,
) -> Result<Vec<OsString>, FlatpakError> {
    validate_remote_url(url).map_err(FlatpakError::InvalidRef)?;
    if gpg_key.as_os_str().is_empty() || !gpg_key.is_file() {
        return Err(FlatpakError::InvalidRef(
            "the GPG key file does not exist".to_owned(),
        ));
    }
    let mut args = installation_args(installation)?;
    args.push(OsString::from("remote-add"));
    args.push(OsString::from("--if-not-exists"));
    let mut import_arg = OsString::from("--gpg-import=");
    import_arg.push(gpg_key.as_os_str());
    args.push(import_arg);
    args.push(OsString::from(remote.as_str()));
    args.push(OsString::from(url.trim()));
    Ok(args)
}

/// Enable or disable a remote.
pub fn remote_enabled_args(
    installation: &Installation,
    remote: &RemoteName,
    enabled: bool,
) -> Result<Vec<OsString>, FlatpakError> {
    let mut args = installation_args(installation)?;
    args.push(OsString::from("remote-modify"));
    args.push(OsString::from(if enabled {
        "--enable"
    } else {
        "--disable"
    }));
    args.push(OsString::from(remote.as_str()));
    Ok(args)
}

pub fn remote_info_args(
    installation: &Installation,
    remote: &RemoteName,
    app_id: &AppId,
    show_metadata: bool,
    cached: bool,
) -> Result<Vec<OsString>, FlatpakError> {
    let mut args = installation_args(installation)?;
    args.push(OsString::from("remote-info"));
    if show_metadata {
        args.push(OsString::from("--show-metadata"));
    }
    if cached {
        args.push(OsString::from("--cached"));
    }
    args.push(OsString::from("--"));
    args.push(OsString::from(remote.as_str()));
    args.push(OsString::from(app_id.as_str()));
    Ok(args)
}

fn installation_args(installation: &Installation) -> Result<Vec<OsString>, FlatpakError> {
    Ok(installation
        .cli_args()?
        .into_iter()
        .map(OsString::from)
        .collect())
}

fn dedupe(ids: &[AppId]) -> Vec<&AppId> {
    let mut seen: HashSet<&AppId> = HashSet::new();
    let mut unique = Vec::new();
    for id in ids {
        if seen.insert(id) {
            unique.push(id);
        }
    }
    unique
}

fn validate_batch(ids: &[AppId]) -> Result<(), FlatpakError> {
    if ids.is_empty() || ids.len() > MAX_BATCH {
        return Err(FlatpakError::InvalidRef(format!(
            "expected between 1 and {MAX_BATCH} app IDs, got {}",
            ids.len()
        )));
    }
    Ok(())
}

pub fn catalog_args(
    installation: &Installation,
    remote: &RemoteName,
) -> Result<Vec<OsString>, FlatpakError> {
    let mut args = installation_args(installation)?;
    args.push(OsString::from("remote-ls"));
    args.push(OsString::from(remote.as_str()));
    args.push(OsString::from("--app"));
    args.push(OsString::from(
        "--columns=application,name,description,version,download-size",
    ));
    Ok(args)
}

pub fn app_sizes_args(
    installation: &Installation,
    remote: &RemoteName,
) -> Result<Vec<OsString>, FlatpakError> {
    let mut args = installation_args(installation)?;
    args.push(OsString::from("remote-ls"));
    args.push(OsString::from(remote.as_str()));
    args.push(OsString::from("--app"));
    args.push(OsString::from(
        "--columns=application,download-size,installed-size,runtime",
    ));
    Ok(args)
}

pub fn runtime_sizes_args(
    installation: &Installation,
    remote: &RemoteName,
) -> Result<Vec<OsString>, FlatpakError> {
    let mut args = installation_args(installation)?;
    args.push(OsString::from("remote-ls"));
    args.push(OsString::from(remote.as_str()));
    args.push(OsString::from("--runtime"));
    args.push(OsString::from(
        "--columns=application,download-size,installed-size,arch,branch",
    ));
    Ok(args)
}

pub fn installed_args(installation: &Installation) -> Result<Vec<OsString>, FlatpakError> {
    let mut args = installation_args(installation)?;
    for arg in [
        "list",
        "--app",
        "--columns=application,name,version,origin,arch,branch",
    ] {
        args.push(OsString::from(arg));
    }
    Ok(args)
}

pub fn runtimes_args(installation: &Installation) -> Result<Vec<OsString>, FlatpakError> {
    let mut args = installation_args(installation)?;
    for arg in [
        "list",
        "--runtime",
        "--columns=application,name,version,origin,arch,branch",
    ] {
        args.push(OsString::from(arg));
    }
    Ok(args)
}

pub fn updates_args(
    installation: &Installation,
    remote: &RemoteName,
    kind: RefKind,
) -> Result<Vec<OsString>, FlatpakError> {
    let mut args = installation_args(installation)?;
    args.push(OsString::from("remote-ls"));
    args.push(OsString::from(remote.as_str()));
    args.push(OsString::from("--updates"));
    args.push(OsString::from(match kind {
        RefKind::App => "--app",
        RefKind::Runtime => "--runtime",
    }));
    args.push(OsString::from(
        "--columns=application,version,origin,arch,branch",
    ));
    Ok(args)
}

pub fn add_remote_args(
    installation: &Installation,
    remote: &RemoteName,
    url: &str,
) -> Result<Vec<OsString>, FlatpakError> {
    validate_remote_url(url)
        .map(|_| ())
        .map_err(FlatpakError::InvalidRef)?;
    let mut args = installation_args(installation)?;
    for arg in ["remote-add", "--if-not-exists", remote.as_str(), url.trim()] {
        args.push(OsString::from(arg));
    }
    Ok(args)
}

pub fn remove_remote_args(
    installation: &Installation,
    remote: &RemoteName,
    force: bool,
) -> Result<Vec<OsString>, FlatpakError> {
    let mut args = installation_args(installation)?;
    args.push(OsString::from("remote-delete"));
    if force {
        args.push(OsString::from("--force"));
    }
    args.push(OsString::from(remote.as_str()));
    Ok(args)
}

pub fn remote_modify_args(
    installation: &Installation,
    remote: &RemoteName,
    url: &str,
    gpg_import: Option<&Path>,
) -> Result<Vec<OsString>, FlatpakError> {
    validate_remote_url(url)
        .map(|_| ())
        .map_err(FlatpakError::InvalidRef)?;
    let mut args = installation_args(installation)?;
    args.push(OsString::from("remote-modify"));
    let mut url_arg = OsString::from("--url=");
    url_arg.push(url.trim());
    args.push(url_arg);
    if let Some(path) = gpg_import {
        let mut import_arg = OsString::from("--gpg-import=");
        import_arg.push(path.as_os_str());
        args.push(import_arg);
    }
    args.push(OsString::from(remote.as_str()));
    Ok(args)
}

/// Safety flags for a transaction. User scope needs no authentication, so
/// `--noninteractive` is safe. System and named installations may need polkit:
/// `--noninteractive` would stop Flatpak from showing the password dialog, so
/// those scopes pass `--assumeyes` only. Child stdin stays null.
fn safety_flags(installation: &Installation) -> Vec<&'static str> {
    match installation {
        Installation::User => vec!["--assumeyes", "--noninteractive"],
        Installation::System | Installation::Named(_) => vec!["--assumeyes"],
    }
}

pub fn install_args(
    installation: &Installation,
    remote: &RemoteName,
    ids: &[AppId],
) -> Result<Vec<OsString>, FlatpakError> {
    validate_batch(ids)?;
    let mut args = installation_args(installation)?;
    args.push(OsString::from("install"));
    for flag in safety_flags(installation) {
        args.push(OsString::from(flag));
    }
    args.push(OsString::from("--"));
    args.push(OsString::from(remote.as_str()));
    for id in dedupe(ids) {
        args.push(OsString::from(id.as_str()));
    }
    Ok(args)
}

fn dedupe_refs(refs: &[FullRef]) -> Vec<&FullRef> {
    let mut seen: HashSet<&FullRef> = HashSet::new();
    let mut unique = Vec::new();
    for reference in refs {
        if seen.insert(reference) {
            unique.push(reference);
        }
    }
    unique
}

pub fn uninstall_args(
    installation: &Installation,
    refs: &[FullRef],
) -> Result<Vec<OsString>, FlatpakError> {
    if refs.is_empty() || refs.len() > MAX_BATCH {
        return Err(FlatpakError::InvalidRef(format!(
            "expected between 1 and {MAX_BATCH} refs, got {}",
            refs.len()
        )));
    }
    let mut args = installation_args(installation)?;
    args.push(OsString::from("uninstall"));
    for flag in safety_flags(installation) {
        args.push(OsString::from(flag));
    }
    args.push(OsString::from("--"));
    for reference in dedupe_refs(refs) {
        args.push(OsString::from(reference.to_ref_string()));
    }
    Ok(args)
}

pub fn update_args(
    installation: &Installation,
    refs: &[FullRef],
) -> Result<Vec<OsString>, FlatpakError> {
    if refs.len() > MAX_BATCH {
        return Err(FlatpakError::InvalidRef(format!(
            "expected at most {MAX_BATCH} refs, got {}",
            refs.len()
        )));
    }
    let mut args = installation_args(installation)?;
    args.push(OsString::from("update"));
    for flag in safety_flags(installation) {
        args.push(OsString::from(flag));
    }
    if !refs.is_empty() {
        args.push(OsString::from("--"));
        for reference in dedupe_refs(refs) {
            args.push(OsString::from(reference.to_ref_string()));
        }
    }
    Ok(args)
}

pub fn update_appstream_args(
    installation: &Installation,
    remote: &RemoteName,
) -> Result<Vec<OsString>, FlatpakError> {
    let mut args = installation_args(installation)?;
    for arg in ["update", "--appstream"] {
        args.push(OsString::from(arg));
    }
    args.push(OsString::from(remote.as_str()));
    Ok(args)
}

/// Built-in remote definition. Matching is always by `(name, url)` so a
/// remote with the name `flathub` and another URL is never touched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinRemote {
    pub name: &'static str,
    pub repo_url: &'static str,
    pub flatpakrepo_url: &'static str,
}

pub const BUILTIN_REMOTES: &[BuiltinRemote] = &[BuiltinRemote {
    name: "flathub",
    repo_url: "https://dl.flathub.org/repo/",
    flatpakrepo_url: "https://dl.flathub.org/repo/flathub.flatpakrepo",
}];

fn normalize_url(url: &str) -> &str {
    url.trim().trim_end_matches('/')
}

/// Find a built-in remote by exact name and URL.
pub fn builtin_remote(name: &str, url: &str) -> Option<&'static BuiltinRemote> {
    let url = normalize_url(url);
    BUILTIN_REMOTES
        .iter()
        .find(|entry| entry.name == name && normalize_url(entry.repo_url) == url)
}

/// Extract and validate the `GPGKey` value from a `.flatpakrepo` keyfile.
pub fn extract_gpg_key(flatpakrepo: &str) -> Option<String> {
    if flatpakrepo.len() > 64 * 1024 {
        return None;
    }
    let mut in_repo = false;
    let mut key: Option<String> = None;
    for raw_line in flatpakrepo.lines() {
        let line = raw_line.trim();
        if let Some(group) = line.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            in_repo = group.trim() == "Flatpak Repo";
            continue;
        }
        if !in_repo {
            continue;
        }
        if let Some((name, value)) = line.split_once('=')
            && name.trim() == "GPGKey"
        {
            key = Some(value.trim().to_owned());
        }
    }
    let key = key?;
    if key.is_empty() || key.len() > 64 * 1024 {
        return None;
    }
    if !key
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))
    {
        return None;
    }
    Some(key)
}

fn write_temp_key(key: &str) -> Result<PathBuf, FlatpakError> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!("fbi-gpg-key-{}-{stamp}.asc", std::process::id()));
    let mut body = String::from("-----BEGIN PGP PUBLIC KEY BLOCK-----\n");
    for chunk in key.as_bytes().chunks(64) {
        body.push_str(&String::from_utf8_lossy(chunk));
        body.push('\n');
    }
    body.push_str("-----END PGP PUBLIC KEY BLOCK-----\n");
    std::fs::write(&path, body).map_err(|error| FlatpakError::Io(error.to_string()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use fbi_core::Scope;

    fn ids(raw: &[&str]) -> Vec<AppId> {
        raw.iter().map(|s| AppId::parse(s).unwrap()).collect()
    }

    fn full_ref(raw: &str) -> FullRef {
        let parts: Vec<&str> = raw.split('/').collect();
        let kind = match parts.first().copied() {
            Some("app") => RefKind::App,
            Some("runtime") => RefKind::Runtime,
            _ => RefKind::App,
        };
        FullRef::new(
            kind,
            AppId::parse(parts.get(1).copied().unwrap_or("")).unwrap(),
            parts.get(2).copied().unwrap_or(""),
            parts.get(3).copied().unwrap_or(""),
        )
        .unwrap()
    }

    fn refs(raw: &[&str]) -> Vec<FullRef> {
        raw.iter().map(|s| full_ref(s)).collect()
    }

    fn app_refs(raw: &[&str]) -> Vec<FullRef> {
        raw.iter()
            .map(|id| full_ref(&format!("app/{id}/x86_64/stable")))
            .collect()
    }

    fn strings(args: Vec<OsString>) -> Vec<String> {
        args.into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn install_args_are_typed_and_guarded() {
        let args = strings(
            install_args(
                &Installation::User,
                &RemoteName::flathub(),
                &ids(&["org.b.App", "org.a.App", "org.b.App"]),
            )
            .unwrap(),
        );
        assert_eq!(
            args,
            vec![
                "--user",
                "install",
                "--assumeyes",
                "--noninteractive",
                "--",
                "flathub",
                "org.b.App",
                "org.a.App"
            ]
        );
        assert_eq!(
            strings(catalog_args(&Installation::System, &RemoteName::flathub()).unwrap())[0],
            "--system"
        );
        assert_eq!(
            strings(update_appstream_args(&Installation::User, &RemoteName::flathub()).unwrap()),
            vec!["--user", "update", "--appstream", "flathub"]
        );
        assert_eq!(
            strings(update_args(&Installation::User, &[]).unwrap()),
            vec!["--user", "update", "--assumeyes", "--noninteractive"]
        );
        assert_eq!(
            strings(
                update_args(&Installation::User, &app_refs(&["org.a.App", "org.a.App"])).unwrap()
            ),
            vec![
                "--user",
                "update",
                "--assumeyes",
                "--noninteractive",
                "--",
                "app/org.a.App/x86_64/stable"
            ]
        );
        assert_eq!(
            strings(
                updates_args(&Installation::User, &RemoteName::flathub(), RefKind::App).unwrap()
            ),
            vec![
                "--user",
                "remote-ls",
                "flathub",
                "--updates",
                "--app",
                "--columns=application,version,origin,arch,branch"
            ]
        );
        assert_eq!(
            strings(
                updates_args(
                    &Installation::User,
                    &RemoteName::flathub(),
                    RefKind::Runtime
                )
                .unwrap()
            ),
            vec![
                "--user",
                "remote-ls",
                "flathub",
                "--updates",
                "--runtime",
                "--columns=application,version,origin,arch,branch"
            ]
        );
        assert_eq!(
            strings(
                add_remote_args(
                    &Installation::User,
                    &RemoteName::flathub(),
                    "https://dl.flathub.org/repo/flathub.flatpakrepo"
                )
                .unwrap()
            ),
            vec![
                "--user",
                "remote-add",
                "--if-not-exists",
                "flathub",
                "https://dl.flathub.org/repo/flathub.flatpakrepo"
            ]
        );
        assert!(
            add_remote_args(&Installation::User, &RemoteName::flathub(), "--assumeyes").is_err()
        );
        assert_eq!(
            strings(
                remove_remote_args(&Installation::User, &RemoteName::flathub(), false).unwrap()
            ),
            vec!["--user", "remote-delete", "flathub"]
        );
        assert_eq!(
            strings(remove_remote_args(&Installation::User, &RemoteName::flathub(), true).unwrap()),
            vec!["--user", "remote-delete", "--force", "flathub"]
        );
        assert_eq!(
            strings(installed_args(&Installation::User).unwrap())[..3],
            ["--user", "list", "--app"][..]
        );
        assert_eq!(
            Installation::Named("laptop".to_owned()).cli_args().unwrap(),
            vec!["--installation=laptop"]
        );
    }

    #[test]
    fn system_scope_can_prompt_for_authentication() {
        // System scope passes --assumeyes without --noninteractive so polkit
        // may show a password dialog. User scope keeps --noninteractive.
        let system_install = strings(
            install_args(
                &Installation::System,
                &RemoteName::flathub(),
                &ids(&["org.a.App"]),
            )
            .unwrap(),
        );
        assert_eq!(
            system_install,
            vec![
                "--system",
                "install",
                "--assumeyes",
                "--",
                "flathub",
                "org.a.App"
            ]
        );
        assert_eq!(
            strings(
                uninstall_args(
                    &Installation::System,
                    &refs(&["app/org.a.App/x86_64/stable"])
                )
                .unwrap()
            ),
            vec![
                "--system",
                "uninstall",
                "--assumeyes",
                "--",
                "app/org.a.App/x86_64/stable"
            ]
        );
        assert_eq!(
            strings(update_args(&Installation::System, &[]).unwrap()),
            vec!["--system", "update", "--assumeyes"]
        );
        let user_install = strings(
            install_args(
                &Installation::User,
                &RemoteName::flathub(),
                &ids(&["org.a.App"]),
            )
            .unwrap(),
        );
        assert!(user_install.iter().any(|arg| arg == "--noninteractive"));
        assert!(!system_install.iter().any(|arg| arg == "--noninteractive"));
    }

    #[test]
    fn remote_modify_and_size_args_are_typed() {
        assert_eq!(
            strings(
                remote_modify_args(
                    &Installation::User,
                    &RemoteName::flathub(),
                    "https://dl.flathub.org/repo/",
                    Some(Path::new("/tmp/key.asc")),
                )
                .unwrap()
            ),
            vec![
                "--user",
                "remote-modify",
                "--url=https://dl.flathub.org/repo/",
                "--gpg-import=/tmp/key.asc",
                "flathub"
            ]
        );
        assert_eq!(
            strings(app_sizes_args(&Installation::User, &RemoteName::flathub()).unwrap()),
            vec![
                "--user",
                "remote-ls",
                "flathub",
                "--app",
                "--columns=application,download-size,installed-size,runtime"
            ]
        );
        assert_eq!(
            strings(runtime_sizes_args(&Installation::User, &RemoteName::flathub()).unwrap()),
            vec![
                "--user",
                "remote-ls",
                "flathub",
                "--runtime",
                "--columns=application,download-size,installed-size,arch,branch"
            ]
        );
    }

    #[test]
    fn builtin_remote_matches_name_and_url() {
        assert!(builtin_remote("flathub", "https://dl.flathub.org/repo/").is_some());
        assert!(builtin_remote("flathub", "https://dl.flathub.org/repo").is_some());
        assert!(builtin_remote("flathub", "https://example.org/repo/").is_none());
        assert!(builtin_remote("fedora", "https://dl.flathub.org/repo/").is_none());
        let repo =
            "[Flatpak Repo]\nTitle=Flathub\nUrl=https://dl.flathub.org/repo/\nGPGKey=QUJD+/==\n";
        assert_eq!(extract_gpg_key(repo).as_deref(), Some("QUJD+/=="));
        assert!(extract_gpg_key("[Flatpak Repo]\nTitle=No key\n").is_none());
        assert!(extract_gpg_key("[Flatpak Repo]\nGPGKey=bad key!\n").is_none());
        assert!(extract_gpg_key("[Other]\nGPGKey=QUJD\n").is_none());
    }

    #[test]
    fn uninstall_never_deletes_data() {
        let args = strings(
            uninstall_args(
                &Installation::System,
                &refs(&["app/org.a.App/x86_64/stable", "app/org.a.App/x86_64/stable"]),
            )
            .unwrap(),
        );
        assert_eq!(
            args,
            vec![
                "--system",
                "uninstall",
                "--assumeyes",
                "--",
                "app/org.a.App/x86_64/stable"
            ]
        );
        assert!(!args.iter().any(|a| a == "--delete-data"));
    }

    #[test]
    fn uninstall_keeps_kind_arch_and_branch() {
        let args = strings(
            uninstall_args(
                &Installation::User,
                &refs(&["runtime/org.example.Platform/x86_64/2"]),
            )
            .unwrap(),
        );
        assert_eq!(
            args,
            vec![
                "--user",
                "uninstall",
                "--assumeyes",
                "--noninteractive",
                "--",
                "runtime/org.example.Platform/x86_64/2"
            ]
        );
    }

    #[test]
    fn batch_validation_rejects_empty_and_oversized() {
        assert!(matches!(
            install_args(&Installation::User, &RemoteName::flathub(), &[]),
            Err(FlatpakError::InvalidRef(_))
        ));
        let too_many: Vec<AppId> = (0..=MAX_BATCH)
            .map(|i| AppId::parse(&format!("org.example.App{i}")).unwrap())
            .collect();
        assert!(matches!(
            install_args(&Installation::User, &RemoteName::flathub(), &too_many),
            Err(FlatpakError::InvalidRef(_))
        ));
    }

    #[test]
    fn scope_type_preserved() {
        assert_eq!(Scope::User.flag(), "--user");
    }
}
