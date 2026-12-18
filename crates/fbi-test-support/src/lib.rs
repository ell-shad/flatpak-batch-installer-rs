//! Test-only helpers: fake `flatpak` executable builder.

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
