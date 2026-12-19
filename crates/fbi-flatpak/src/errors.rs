//! Isolated Flatpak stderr classification (all substring matching lives here).

use fbi_core::{FlatpakError, Installation, RemoteName, Scope};

/// True when stderr says an option is unsupported (older Flatpak versions).
pub fn is_unknown_option(stderr: &str) -> bool {
    let low = stderr.to_lowercase();
    low.contains("unknown option")
        || low.contains("unrecognized option")
        || (low.contains("show-permissions") && low.contains("unknown"))
}

/// True when stderr says the requested ref/app does not exist in the remote.
pub fn is_missing_ref(stderr: &str) -> bool {
    let low = stderr.to_lowercase();
    (low.contains("not found") && !low.contains("remote"))
        || low.contains("no such ref")
        || low.contains("could not find ref")
        || low.contains("nothing matches")
}

pub fn classify_flatpak_error(
    stderr: &str,
    installation: &Installation,
    remote: &RemoteName,
) -> FlatpakError {
    let trimmed = stderr.trim();
    let low = trimmed.to_lowercase();
    let scope = installation.scope().unwrap_or(Scope::User);
    if (low.contains("not found") && low.contains("remote")) || low.contains("no remote named") {
        return FlatpakError::RemoteMissing {
            scope,
            remote: remote.as_str().to_owned(),
        };
    }
    if low.contains("public key not found")
        || low.contains("check signature")
        || low.contains("signature")
        || (low.contains("gpg") && (low.contains("error") || low.contains("fail")))
    {
        return FlatpakError::RemoteBroken {
            remote: remote.as_str().to_owned(),
            detail: trimmed.to_owned(),
        };
    }
    if low.contains("multiple installations") || low.contains("found in multiple") {
        return FlatpakError::AmbiguousInstallation {
            remote: remote.as_str().to_owned(),
        };
    }
    if low.contains("permission") || low.contains("denied") {
        return FlatpakError::PermissionDenied(trimmed.to_owned());
    }
    if low.contains("network")
        || low.contains("couldn't resolve")
        || low.contains("connection")
        || low.contains("failed to download")
    {
        return FlatpakError::Network(trimmed.to_owned());
    }
    if low.contains("no space") || low.contains("disk full") {
        return FlatpakError::DiskFull(trimmed.to_owned());
    }
    if trimmed.is_empty() {
        return FlatpakError::Other("flatpak command failed with no error message.".to_owned());
    }
    FlatpakError::Other(trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use fbi_core::Scope;

    #[test]
    fn classifies_common_failures() {
        let remote = RemoteName::flathub();
        let missing = classify_flatpak_error(
            "error: remote flathub not found",
            &Installation::User,
            &remote,
        );
        assert!(matches!(
            missing,
            FlatpakError::RemoteMissing {
                scope: Scope::User,
                ..
            }
        ));
        assert!(missing.hint().unwrap().contains("remote-add"));

        assert!(matches!(
            classify_flatpak_error(
                "Remote 'flathub' found in multiple installations:",
                &Installation::User,
                &remote
            ),
            FlatpakError::AmbiguousInstallation { .. }
        ));
        assert!(matches!(
            classify_flatpak_error("Permission denied", &Installation::System, &remote),
            FlatpakError::PermissionDenied(_)
        ));
        assert!(matches!(
            classify_flatpak_error("Error: couldn't resolve host", &Installation::User, &remote),
            FlatpakError::Network(_)
        ));
        assert!(matches!(
            classify_flatpak_error(
                "error: no remote named flathub",
                &Installation::User,
                &remote
            ),
            FlatpakError::RemoteMissing { .. }
        ));
        let empty = classify_flatpak_error("  ", &Installation::User, &remote);
        assert!(empty.to_string().contains("no error message"));

        let broken = classify_flatpak_error(
            "error: Can't check signature: public key not found",
            &Installation::User,
            &remote,
        );
        assert!(matches!(broken, FlatpakError::RemoteBroken { .. }));
        assert!(broken.hint().unwrap().contains("Repair remote"));
    }
}
