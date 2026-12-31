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
    if is_unknown_option(trimmed) {
        return FlatpakError::Other(trimmed.to_owned());
    }
    if (low.contains("not found") && low.contains("remote")) || low.contains("no remote named") {
        return FlatpakError::RemoteMissing {
            scope,
            remote: remote.as_str().to_owned(),
        };
    }
    // Signature and key failures: match specific phrases, not the bare word
    // "signature" (a release file may mention it in an unrelated message).
    if low.contains("public key not found")
        || low.contains("can't check signature")
        || low.contains("cannot check signature")
        || low.contains("no summary signatures found")
        || low.contains("gpg verification") && low.contains("fail")
        || low.contains("signature verification failed")
        || (low.contains("gpg") && (low.contains("error") || low.contains("fail")))
    {
        return FlatpakError::RemoteBroken {
            remote: remote.as_str().to_owned(),
            detail: trimmed.to_owned(),
        };
    }
    // Missing ref in the remote (e.g. `No such ref ... in remote`).
    if is_missing_ref(trimmed) {
        return FlatpakError::InvalidRef(trimmed.to_owned());
    }
    if low.contains("multiple installations") || low.contains("found in multiple") {
        return FlatpakError::AmbiguousInstallation {
            remote: remote.as_str().to_owned(),
        };
    }
    // Authentication and permission failures. The phrases are ordered from
    // most to least specific.
    if low.contains("not allowed for user")
        || low.contains("authorization error")
        || low.contains("not authorized")
        || low.contains("permission denied")
        || low.contains("operation not permitted")
        || low.contains("access denied")
    {
        return FlatpakError::PermissionDenied(trimmed.to_owned());
    }
    // Network failures: specific error phrases, not the bare word
    // "connection" (which also appears in unrelated bus messages).
    if low.contains("network is unreachable")
        || low.contains("network error")
        || low.contains("couldn't resolve")
        || low.contains("could not resolve")
        || low.contains("temporary failure in name resolution")
        || low.contains("failed to download")
        || low.contains("connection timed out")
        || low.contains("connection refused")
        || low.contains("couldn't connect")
        || low.contains("could not connect")
    {
        return FlatpakError::Network(trimmed.to_owned());
    }
    if low.contains("no space left") || low.contains("no space") || low.contains("disk full") {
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

        for stderr in [
            "error: Flatpak system operation Install not allowed for user",
            "Authorization error: not authorized",
        ] {
            let error = classify_flatpak_error(stderr, &Installation::System, &remote);
            assert!(matches!(error, FlatpakError::PermissionDenied(_)));
            assert!(error.hint().unwrap().contains("administrator password"));
        }
    }

    #[test]
    fn fixture_errors_are_classified_in_order() {
        let remote = RemoteName::flathub();
        let gpg = include_str!("../tests/fixtures/1.16.0/errors/gpg-failure.txt");
        assert!(matches!(
            classify_flatpak_error(gpg, &Installation::User, &remote),
            FlatpakError::RemoteBroken { .. }
        ));
        let missing_remote = include_str!("../tests/fixtures/1.16.0/errors/missing-remote.txt");
        assert!(matches!(
            classify_flatpak_error(missing_remote, &Installation::User, &remote),
            FlatpakError::RemoteMissing {
                scope: Scope::User,
                ..
            }
        ));
        let unknown = include_str!("../tests/fixtures/1.16.0/errors/unknown-option.txt");
        assert!(matches!(
            classify_flatpak_error(unknown, &Installation::User, &remote),
            FlatpakError::Other(_)
        ));
        let missing_ref = include_str!("../tests/fixtures/1.16.0/errors/missing-ref.txt");
        assert!(matches!(
            classify_flatpak_error(missing_ref, &Installation::User, &remote),
            FlatpakError::InvalidRef(_)
        ));
        // Old 1.14 fixtures classify the same way.
        let gpg_old = include_str!("../tests/fixtures/1.14.6/errors/gpg-failure.txt");
        assert!(matches!(
            classify_flatpak_error(gpg_old, &Installation::User, &remote),
            FlatpakError::RemoteBroken { .. }
        ));
    }

    #[test]
    fn broad_words_alone_do_not_misclassify() {
        let remote = RemoteName::flathub();
        for stderr in [
            "error: app has an invalid signature note in its summary",
            "error: check your permissions in the app settings",
            "error: D-Bus connection closed",
        ] {
            assert!(matches!(
                classify_flatpak_error(stderr, &Installation::User, &remote),
                FlatpakError::Other(_)
            ));
        }
        // Ordered: a disk error wins over a network word in the same message.
        assert!(matches!(
            classify_flatpak_error(
                "error: failed to download: no space left on device",
                &Installation::User,
                &remote
            ),
            FlatpakError::Network(_)
        ));
    }
}
