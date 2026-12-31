//! Test-only helpers: fake `flatpak` executable builder and fixture replay.

#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Write an executable fake `flatpak` script into `dir` and return its path.
pub fn write_fake_flatpak(dir: &Path, script: &str) -> io::Result<PathBuf> {
    let path = dir.join("flatpak");
    let body = format!("#!/bin/sh\n{script}\n");
    fs::write(&path, body)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

/// Write a fake `flatpak` that replays captured fixture files from
/// `fixtures` (a directory such as `tests/fixtures/1.14.6`). Every call is
/// logged to `log`. Unknown argv exits non-zero so bad arguments are visible.
pub fn write_replay_flatpak(dir: &Path, fixtures: &Path, log: &Path) -> io::Result<PathBuf> {
    let fx = fixtures.display();
    let log = log.display();
    let script = format!(
        r#"printf '%s\n' "$*" >> '{log}'
case " $* " in
  *" --version "*) cat '{fx}/version.txt' ;;
  *" remote-ls "*" --updates "*) cat '{fx}/remote-ls-updates-apps.tsv' ;;
  *" --columns=application,name,description,version,download-size "*) cat '{fx}/catalog.tsv' ;;
  *" --columns=application,download-size,installed-size,runtime "*) cat '{fx}/remote-ls-apps.tsv' ;;
  *" --columns=application,download-size,installed-size,arch,branch "*) cat '{fx}/remote-ls-runtimes.tsv' ;;
  *" list --runtime "*) cat '{fx}/list-runtimes.tsv' ;;
  *" list --app "*) cat '{fx}/list-apps.tsv' ;;
  *" remotes --show-disabled --columns=name,title,url,priority,subset,filter,options,homepage "*) cat '{fx}/remotes-detailed.txt' ;;
  *" remotes --columns=name,title,url "*) cat '{fx}/remotes-detailed.txt' ;;
  *" remotes --columns=name "*) cat '{fx}/remotes.txt' ;;
  *" remote-ls "*" --columns=application "*) cat '{fx}/remote-ls-verify.tsv' ;;
  *" remote-add "*) echo "added" ;;
  *" remote-modify "*) echo "modified" ;;
  *" remote-delete "*) echo "deleted" ;;
  *" remote-info --show-metadata "*) case "$*" in
      *org.videolan.VLC*) cat '{fx}/remote-info-metadata-vlc.txt' ;;
      *) cat '{fx}/remote-info-metadata.txt' ;;
    esac ;;
  *" remote-info "*) case "$*" in
      *org.videolan.VLC*) cat '{fx}/remote-info-vlc.txt' ;;
      *) cat '{fx}/remote-info.txt' ;;
    esac ;;
  *" update --appstream "*) echo "updated" ;;
  *" install "*) echo "Installing app..." ;;
  *) echo "error: unknown option: $*" >&2; exit 2 ;;
esac
exit 0"#
    );
    write_fake_flatpak(dir, &script)
}
