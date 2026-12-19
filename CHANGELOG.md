# Changelog

## Unreleased

## 1.1.0 - 2026-12-19

### Added

- Catalog categories read from local AppStream metadata, with an `Other`
  fallback and a Category column in the catalog list.
- Cached AppStream icons in the catalog list.
- Version and download size in the app detail panel.
- Category filter supports `Other` when uncategorised apps exist.
- Clear feedback and auth notes for Add Flathub remote and Refresh AppStream
  actions, including an AppStream refresh error after adding a remote.

### Changed

- Catalog cache schema bumped to 2 to store version, download size and icon.
- Help and scope text explains that User scope needs no admin password.

## 1.0.0 - 2026-12-19

### Added

- App update check: queries the GitHub releases API for a newer release, shows
  an in-app banner with release link, adds "Check now" and a startup-check
  setting in Options.
- `fbi-core` version parsing/comparison with prerelease support.
- Packaging scripts for `.deb`, AppImage and `.tar.xz` plus install script.
- Release workflow for x86_64 and aarch64 artifacts with checksums.
- `SECURITY.md` threat model notes.
- Desktop entry, AppStream metainfo, icon and GUI-only man page.

### Fixed

- GUI text rendered as empty boxes on Linux: egui 0.38 no longer bundles its
  fonts by default and `eframe` is built here with `default-features = false`,
  so `FontDefinitions::default()` came up empty. Enable `default_fonts` (plus
  `monochrome_emoji_fonts` for the warning glyph used by permission-risk
  chips) and refresh `Cargo.lock` so `--locked` builds pass.

## 0.1.0

- Initial Rust rewrite scaffold: `fbi-core`, `fbi-flatpak`, `fbi-gui`,
  `fbi-test-support`.
- egui/eframe single-binary GUI with catalog and installed-app tabs,
  scope-aware uninstall, preflight review, streaming log, cancel and
  selection save/load.
- Typed Flatpak argv builders, supervised process runner, catalog cache,
  rotated logs and panic crash reports.
