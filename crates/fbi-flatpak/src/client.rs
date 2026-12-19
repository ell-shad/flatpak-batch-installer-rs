//! Flatpak CLI client. Commands are built only from typed values.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fbi_core::{
    AppEntry, AppId, FlatpakError, Installation, InstalledRef, RemoteInfo, RemoteName,
    RemoteSummary, UpdateCandidate, validate_remote_url,
};
use tokio::sync::mpsc;

use crate::errors::classify_flatpak_error;
use crate::errors::{is_missing_ref, is_unknown_option};
use crate::parser::{parse_catalog, parse_installed, parse_remotes, parse_runtimes, parse_updates};
use crate::process::{
    CancelToken, CommandSpec, EngineEvent, StreamOutcome, run_capture, run_streaming,
};
use crate::remote_info::parse_remote_info;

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
        }
    }

    pub fn with_exe(exe: impl Into<PathBuf>) -> Self {
        Self {
            exe: exe.into(),
            remote: RemoteName::flathub(),
        }
    }

    pub fn with_remote(mut self, remote: RemoteName) -> Self {
        self.remote = remote;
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
    /// present in the remote. Retries without `--show-permissions` on old
    /// Flatpak versions.
    pub async fn remote_info(
        &self,
        installation: &Installation,
        app_id: &AppId,
    ) -> Result<Option<RemoteInfo>, FlatpakError> {
        let args = remote_info_args(installation, &self.remote, app_id, true)?;
        let captured = run_capture(self.spec(args), LIST_TIMEOUT).await?;
        if captured.exit_code == 0 {
            return Ok(Some(parse_remote_info(&captured.stdout, app_id)));
        }
        if is_unknown_option(&captured.stderr) {
            let args = remote_info_args(installation, &self.remote, app_id, false)?;
            let captured = run_capture(self.spec(args), LIST_TIMEOUT).await?;
            if captured.exit_code == 0 {
                return Ok(Some(parse_remote_info(&captured.stdout, app_id)));
            }
            if is_missing_ref(&captured.stderr) {
                return Ok(None);
            }
            return Err(classify_flatpak_error(
                &captured.stderr,
                installation,
                &self.remote,
            ));
        }
        if is_missing_ref(&captured.stderr) {
            return Ok(None);
        }
        Err(classify_flatpak_error(
            &captured.stderr,
            installation,
            &self.remote,
        ))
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

    /// Installed apps in `self.remote` that have a pending update.
    pub async fn available_updates(
        &self,
        installation: &Installation,
    ) -> Result<Vec<UpdateCandidate>, FlatpakError> {
        let args = updates_args(installation, &self.remote)?;
        let captured = run_capture(self.spec(args), LIST_TIMEOUT).await?;
        if captured.exit_code != 0 {
            return Err(classify_flatpak_error(
                &captured.stderr,
                installation,
                &self.remote,
            ));
        }
        Ok(parse_updates(&captured.stdout, installation))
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

    /// Remove and re-add the configured remote, then refresh its AppStream
    /// metadata. Installed apps stay. Explicit user action only.
    pub async fn repair_remote(&self, installation: &Installation) -> Result<(), FlatpakError> {
        let names = self.remotes(installation).await?;
        if names.iter().any(|name| name == self.remote.as_str()) {
            self.remove_remote(installation, &self.remote, true).await?;
        }
        let remote = RemoteName::flathub();
        self.add_remote(
            installation,
            &remote,
            "https://dl.flathub.org/repo/flathub.flatpakrepo",
        )
        .await?;
        self.update_appstream(installation).await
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

    /// Batch uninstall for one installation. App data is preserved.
    pub async fn uninstall(
        &self,
        installation: &Installation,
        ids: &[AppId],
        events: Option<mpsc::Sender<EngineEvent>>,
        cancel: CancelToken,
    ) -> Result<StreamOutcome, FlatpakError> {
        let args = uninstall_args(installation, ids)?;
        run_streaming(self.spec(args), events, cancel, None, DEFAULT_GRACE).await
    }

    /// Update all installed apps, or only `ids` when given, for one
    /// installation. Cancel with the token.
    pub async fn update(
        &self,
        installation: &Installation,
        ids: &[AppId],
        events: Option<mpsc::Sender<EngineEvent>>,
        cancel: CancelToken,
    ) -> Result<StreamOutcome, FlatpakError> {
        let args = update_args(installation, ids)?;
        run_streaming(self.spec(args), events, cancel, None, DEFAULT_GRACE).await
    }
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
    for arg in ["remotes", "--columns=name,title,url"] {
        args.push(OsString::from(arg));
    }
    Ok(args)
}

pub fn remote_info_args(
    installation: &Installation,
    remote: &RemoteName,
    app_id: &AppId,
    show_permissions: bool,
) -> Result<Vec<OsString>, FlatpakError> {
    let mut args = installation_args(installation)?;
    args.push(OsString::from("remote-info"));
    if show_permissions {
        args.push(OsString::from("--show-permissions"));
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
) -> Result<Vec<OsString>, FlatpakError> {
    let mut args = installation_args(installation)?;
    for arg in ["remote-ls", remote.as_str(), "--updates", "--app"] {
        args.push(OsString::from(arg));
    }
    args.push(OsString::from("--columns=application,version,origin"));
    Ok(args)
}

pub fn add_remote_args(
    installation: &Installation,
    remote: &RemoteName,
    url: &str,
) -> Result<Vec<OsString>, FlatpakError> {
    validate_remote_url(url).map_err(FlatpakError::InvalidRef)?;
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

pub fn install_args(
    installation: &Installation,
    remote: &RemoteName,
    ids: &[AppId],
) -> Result<Vec<OsString>, FlatpakError> {
    validate_batch(ids)?;
    let mut args = installation_args(installation)?;
    for arg in ["install", "--assumeyes", "--noninteractive", "--"] {
        args.push(OsString::from(arg));
    }
    args.push(OsString::from(remote.as_str()));
    for id in dedupe(ids) {
        args.push(OsString::from(id.as_str()));
    }
    Ok(args)
}

pub fn uninstall_args(
    installation: &Installation,
    ids: &[AppId],
) -> Result<Vec<OsString>, FlatpakError> {
    validate_batch(ids)?;
    let mut args = installation_args(installation)?;
    for arg in ["uninstall", "--assumeyes", "--noninteractive", "--"] {
        args.push(OsString::from(arg));
    }
    for id in dedupe(ids) {
        args.push(OsString::from(id.as_str()));
    }
    Ok(args)
}

pub fn update_args(
    installation: &Installation,
    ids: &[AppId],
) -> Result<Vec<OsString>, FlatpakError> {
    if ids.len() > MAX_BATCH {
        return Err(FlatpakError::InvalidRef(format!(
            "expected at most {MAX_BATCH} app IDs, got {}",
            ids.len()
        )));
    }
    let mut args = installation_args(installation)?;
    for arg in ["update", "--noninteractive", "--assumeyes"] {
        args.push(OsString::from(arg));
    }
    if !ids.is_empty() {
        args.push(OsString::from("--"));
        for id in dedupe(ids) {
            args.push(OsString::from(id.as_str()));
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use fbi_core::Scope;

    fn ids(raw: &[&str]) -> Vec<AppId> {
        raw.iter().map(|s| AppId::parse(s).unwrap()).collect()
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
            vec!["--user", "update", "--noninteractive", "--assumeyes"]
        );
        assert_eq!(
            strings(update_args(&Installation::User, &ids(&["org.a.App", "org.a.App"])).unwrap()),
            vec![
                "--user",
                "update",
                "--noninteractive",
                "--assumeyes",
                "--",
                "org.a.App"
            ]
        );
        assert_eq!(
            strings(updates_args(&Installation::User, &RemoteName::flathub()).unwrap()),
            vec![
                "--user",
                "remote-ls",
                "flathub",
                "--updates",
                "--app",
                "--columns=application,version,origin"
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
            vec!["--installation", "laptop"]
        );
    }

    #[test]
    fn uninstall_never_deletes_data() {
        let args = strings(
            uninstall_args(&Installation::System, &ids(&["org.a.App", "org.a.App"])).unwrap(),
        );
        assert_eq!(
            args,
            vec![
                "--system",
                "uninstall",
                "--assumeyes",
                "--noninteractive",
                "--",
                "org.a.App"
            ]
        );
        assert!(!args.iter().any(|a| a == "--delete-data"));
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
