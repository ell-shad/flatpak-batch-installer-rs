# Roadmap 1.2

Follow-up work after v1.1.0. Localization is excluded.

Order is by value. Each phase ends with the full check set (fmt, clippy,
tests) and a manual GUI smoke test before a release tag.

## Phase 1 - Catalog and details

- [x] **Readable category names and category search**
  - Map AppStream category IDs to short labels (`AudioVideo` ->
    `Audio & Video`).
  - Use the labels in the list, filter, detail panel and help.
  - Let the search box match the category label.
  - Done when: category filter shows readable names and a search for
    `video` finds audio/video apps.

- [x] **Richer detail panel from local AppStream**
  - Parse developer, license, homepage and screenshot links from the local
    AppStream XML.
  - Show developer, license and a website button in the detail panel.
  - Show screenshot buttons that open the image in the browser.
  - Bump the catalog cache schema to 3.
  - Done when: GIMP details show the new fields and the cache round-trips.

- [x] **Selection size and disk space check**
  - Show the total download size of the selected apps in the sidebar.
  - Mark the total when some selected apps have no size data.
  - Show free disk space in the preflight report.
  - Keep the preflight disk blocker and warning; add unit tests for them.
  - Done when: selecting apps shows a total size and the tests cover the
    disk checks.

## Phase 2 - Remote and update management

- [x] **Repair a broken remote**
  - Detect remote metadata and signature errors as a typed error.
  - Show a `Repair remote...` button in the error banner.
  - On confirm: remove the remote with `--force`, add it again and refresh
    AppStream metadata. Installed apps stay.
  - Done when: a fake `flatpak` signature error offers repair and repair
    runs delete, add and update in order.

- [x] **Per-app updates**
  - Load the available updates with `flatpak remote-ls --updates`.
  - Show an `Update` column in the Installed Apps tab.
  - Add `Update Selected (N)` with a confirmation dialog.
  - Refresh update data after install, uninstall and update.
  - Done when: the Installed tab shows pending versions and updates only
    the selected apps.

- [x] **Installed tab improvements**
  - Search box for the Installed Apps tab.
  - App icons from the catalog in the Installed tab.
  - Load app and runtime rows; add a `Show runtimes` option (off by
    default) and a `Kind` column.
  - Done when: the Installed tab filters by text, shows icons and hides
    runtimes unless asked.

- [x] **Remote management**
  - Save the selected remote in settings.
  - Show a remote selector in the sidebar; changing it reloads the catalog
    and AppStream data.
  - List remotes for the current scope in Options.
  - Add a remote (validated name and URL) and remove a remote, each with
    confirmation.
  - Done when: a custom remote can be added, selected and removed, and the
    catalog follows the selected remote.

## Phase 3 - Supply chain and tests

- [x] **Supply-chain pinning and more packages**
  - Keep the pinned linuxdeploy digest check.
  - Generate a CycloneDX SBOM from `Cargo.lock` and publish it with
    the release.
  - Add an `.rpm` build script and include it in the release workflow.
  - Add an Arch package build script and include it in the release
    workflow.
  - Done when: the release workflow builds `.deb`, AppImage, `.tar.xz`,
    `.rpm` and `.pkg.tar.zst`, and publishes the SBOM.

- [x] **Headless GUI flow tests**
  - Add `egui_kittest` as a dev-dependency.
  - Drive the flow select -> preflight review -> confirm install -> log
    against a fake `flatpak`.
  - Done when: the test passes in `cargo test` and in CI.

## Release

- [x] Update packaging metainfo and workspace version (done at release time).
- [ ] Push and check CI on the new commit.
- [x] User test of the local build.
- [ ] Commit, tag and publish the release after the user approves.

## Follow-up UI changes

- [x] In-app screenshot viewer.
- [x] Sortable catalog and installed tables.
- [x] Compact sidebar; maintenance actions in Options.
- [x] About window with author GitHub credit.
- [x] Download size column in the catalog table.
