# Changelog

## Unreleased

### Added

- App update check: queries the GitHub releases API for a newer release, shows
  an in-app banner with release link, adds "Check now" and a startup-check
  setting in Options.
- `fbi-core` version parsing/comparison with prerelease support.
- Packaging scripts for `.deb`, AppImage and `.tar.xz` plus install script.
- Release workflow for x86_64 and aarch64 artifacts with checksums.
- `SECURITY.md` threat model notes.
- Desktop entry, AppStream metainfo, icon and GUI-only man page.

## 0.1.0

- Initial Rust rewrite scaffold: `fbi-core`, `fbi-flatpak`, `fbi-gui`,
  `fbi-test-support`.
- egui/eframe single-binary GUI with catalog and installed-app tabs,
  scope-aware uninstall, preflight review, streaming log, cancel and
  selection save/load.
- Typed Flatpak argv builders, supervised process runner, catalog cache,
  rotated logs and panic crash reports.
