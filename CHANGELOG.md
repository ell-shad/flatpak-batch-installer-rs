# Changelog

## 1.2.0 - 2026-12-19

### Added

- Readable category labels (`Audio & Video`, `Games`, ...) in the catalog,
  filter, detail panel and search; cache schema 3.
- Developer, license, website and screenshots from local AppStream metadata in
  the app detail panel. Screenshots open in an in-app viewer with Previous,
  Next and Open in browser.
- Sortable catalog and installed tables: click a column header to sort, click
  again to reverse. The catalog table has a Size column with the download
  size.
- Compact sidebar: scope and remote selectors, inline filter rows, and
  maintenance actions moved to Options.
- About window with version, author credit and GitHub links
  (https://github.com/ell-shad).
- Total download size of the selected apps in the sidebar; free disk space in
  the preflight report.
- Broken remote detection and guided `Repair remote...` action (remove with
  force, add again, refresh AppStream). Installed apps stay.
- Per-app updates: Installed Apps tab shows pending versions and has
  `Update Selected (N)`.
- Installed Apps search, icons, runtime rows with a `Show runtimes` option
  and a `Kind` column.
- Remote selector in the sidebar, remote list with add/remove in Options, and
  validated custom remote URLs.
- `.rpm` and Arch `.pkg.tar.zst` package scripts; CycloneDX SBOM generated
  from `Cargo.lock` and published with the release.
- Headless egui GUI flow test (select -> preflight -> install) with a fake
  `flatpak`.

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
