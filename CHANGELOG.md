# Changelog

## 1.3.0 - 2026-12-31

### Security

- Real Flatpak 1.14.6 and 1.16.0 fixtures replace hand-written output.
- Outbound HTTP checks reject private and link-local addresses, cap
  redirects and file sizes, and allow HTTPS by default.
- Remote URLs, `.flatpakrepo` and `.flatpakref` files are parsed and checked
  with size caps and SHA-256 key fingerprints. Raw repository URLs need a GPG
  key file; GPG verification is never turned off.
- Child processes run in their own process group with a TERM then KILL cancel
  ladder and process-group cleanup. Read calls have timeouts.

### Fixed

- Permission review and download sizes work again with the current Flatpak
  labels; unknown permissions show a warning, never "none".
- Repair no longer deletes remotes; built-in remotes update in place.
- The reviewed plan matches the run plan; changing scope during preflight
  keeps the reviewed plan.
- System scope can prompt for an administrator password (polkit).
- Uninstall and update use full refs (kind, arch, branch).
- First run, repainting and status messages work.
- Stale catalog across remote or scope; "Update All" scope now matches.
- AppStream parsing and icon paths refuse traversal; large images are
  downscaled or refused.
- Preflight is accurate, shows progress and can be cancelled.
- App names use the untranslated AppStream name, not a random translated one.
- The catalog list no longer shows stale empty results after a load.

### Added

- Network hardening: typed HTTP client, proxy from the environment, and
  no shell execution.
- Remote manager: presets, add from file or URL, enable/disable, change URL,
  refresh metadata, verify a new remote and roll back on failure.
- All-remotes catalog and selection schema 2 with per-app remote; old
  selection files still load.
- `.flatpakref` review modal and selection drawer with missing apps.
- GUI: cached visible list, Ctrl+A select visible, Ctrl+D undo, large
  selection confirmation, preflight summary with required tick for Critical
  permissions, log row virtualization and Save, elapsed time, theme-aware
  colors and system theme polling, resizable panels, sort arrows, cached
  thumbnails, accessible names.
- Release workflow: tag/version check, fmt/clippy/test/audit/deny checks,
  build provenance attestations, cargo-auditable builds, SBOM without
  dev-only dependencies, Debian glibc 2.39 requirement and packaging docs.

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
