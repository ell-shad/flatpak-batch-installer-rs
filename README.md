# Flatpak Batch Installer (Rust)

[![CI](https://github.com/ell-shad/flatpak-batch-installer-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/ell-shad/flatpak-batch-installer-rs/actions/workflows/ci.yml)
[![Release](https://github.com/ell-shad/flatpak-batch-installer-rs/actions/workflows/release.yml/badge.svg)](https://github.com/ell-shad/flatpak-batch-installer-rs/actions/workflows/release.yml)
[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-1.100%2B-orange.svg)](rust-toolchain.toml)

Rust + egui rewrite of
[Flatpak Batch Installer](https://github.com/ell-shad/flatpak-batch-installer).
One GUI binary: browse the Flathub catalog, select apps, review a pre-install
preflight report, install them in one `flatpak install` batch, and manage
installed apps with live output and cancellation.

![Flatpak Batch Installer](screenshot.png)

## Features

- Browse and search the Flathub catalog by name, app ID, summary and category.
- Select multiple apps and install them in one batch command.
- Readable category labels, app icons and a detail panel with developer,
  license, website, screenshots and download size.
- In-app screenshot viewer with previous/next and open-in-browser.
- Sortable catalog and installed tables; a size column in the catalog.
- Preflight report with selected download size, installed size, free disk
  space, permission risks by tier and repair hints. Permissions come from app
  metadata; unreadable permissions show a warning, never "none".
- Installed Apps tab with search, icons, runtime toggle, per-app updates and
  scope-aware uninstall. Uninstall and update use full refs (kind, arch and
  branch), so two branches of a runtime are separate. Removing a runtime or
  extension shows a warning.
- User and system scopes; system scope may ask for an administrator password
  (polkit) when needed.
- Remote selector in the sidebar and remote add/remove in Options. Adding an
  existing remote name reports a conflict; a failed add re-reads the list and
  reports what happened. Plain HTTP remote URLs need an explicit warning
  confirmation.
- Broken remote detection with a repair action that never deletes the remote
  first. Built-in remotes are updated in place; custom remotes get manual
  steps.
- Save and load selections as `.txt` or `.json`.
- Compact sidebar, themes, keyboard shortcuts, help, options and an About
  window.
- Streaming Flatpak output, progress, Cancel, a status bar and crash reports.
  Preflight shows progress and can be cancelled. Closing the window during an
  operation asks whether to keep waiting or cancel and quit.
- Screenshot downloads are off by default (Options -> Images).

## Install

Download a prebuilt package from
[Releases](https://github.com/ell-shad/flatpak-batch-installer-rs/releases):

| Method | File | Notes |
|---|---|---|
| **Debian / Ubuntu** | `flatpak-batch-installer_*_amd64.deb` or `_arm64.deb` | `sudo apt install ./flatpak-batch-installer_*.deb` |
| **AppImage** | `Flatpak_Batch_Installer-*.AppImage` | `chmod +x` and run; universal |
| **Tarball** | `flatpak-batch-installer-*.tar.xz` | Extract and run the binary |
| **RPM** | `flatpak-batch-installer-*.rpm` | `sudo dnf install ./flatpak-batch-installer-*.rpm` |
| **Arch** | `flatpak-batch-installer-*.pkg.tar.zst` | `sudo pacman -U ./flatpak-batch-installer-*.pkg.tar.zst` |
| **From source** | see below | Needs Rust, Flatpak and OpenGL |

## Requirements

- Rust (see `rust-toolchain.toml`)
- Flatpak on the host, with the Flathub remote configured
- A working X11 or Wayland session
- OpenGL (glow)

## Quick start

```bash
cargo build --release --locked
./target/release/flatpak-batch-installer
```

Set `FBI_FLATPAK_BIN` to use a different `flatpak` executable (tests and
development). The override is logged and shown in About.

1. Pick the install **Scope** in the sidebar or Options: `user` (safe default,
   no root needed) or `system`. Pick a **Remote**, or tick **All remotes** to
   show apps from every configured remote (installs run in one batch per
   remote).
2. Click **Refresh** (or press **F5**) to load the catalog.
3. Type in the **Search** box to filter by name, app ID, summary or category.
4. Click rows to select apps; selection is kept while you filter. **Selection...**
   lists the chosen apps and marks any that are missing from the current catalog.
5. Review the preflight report (grouped by risk, with a required tick for
   Critical permissions), then confirm to install.
6. Use the **Installed** tab to uninstall, update and manage remotes.
7. Use **Options -> Remotes** to add a preset remote, add from a local or
   downloaded `.flatpakrepo` file, enable/disable, change URL, refresh metadata
   or repair a remote. **Open .flatpakref** reads a downloaded `.flatpakref`
   and shows its URL and key fingerprint before adding it to the selection.
   A raw repository URL needs a local GPG key file; GPG verification is never
   turned off.

Long operations run in background threads. Flatpak output streams live into the
log area, and the **Cancel** button stops running operations.

## Safety behavior

- Every Flatpak call has an explicit scope: `--user`, `--system` or
  `--installation=<name>`.
- Batch install runs one
  `flatpak install --assumeyes [--noninteractive] -- <remote> <ids>` command.
  User scope passes `--noninteractive`. System scope omits it so Flatpak can
  ask for an administrator password; stdin stays closed. Uninstall never passes
  `--delete-data`; app data is kept.
- Cancel sends SIGTERM to the child process group, waits 5 seconds, then sends
  SIGKILL to the group. After the leader exits, the group is also SIGKILLed so
  grandchildren cannot hold output pipes open. Installs have no hard timeout;
  catalog/list reads do, and kill the whole group on timeout. A cancelled
  queued operation is not started.
- System scope may ask for an administrator password through Flatpak's polkit
  prompt. The app never runs `sudo`.

## Data locations

| Data | Path |
|---|---|
| Selection files | user-chosen `.txt` or `.json`; JSON uses schema 2 (`{"schema":2,"apps":[{"remote","id"}]}`), and old list/schema 1 files still load |
| Catalog cache | `$XDG_CACHE_HOME/fbi/catalog-<scope>-<remote>.json` or `catalog-<scope>-all.json` for all remotes |
| Logs | `$XDG_STATE_HOME/fbi/logs/fbi.log` (daily rotation, 7 days) |
| Crash reports | `$XDG_STATE_HOME/fbi/crashes/` |
| Settings | `$XDG_CONFIG_HOME/fbi/settings.json` (atomic writes) |

## Update checks

On startup (and from **Options -> Check now**) the app asks the GitHub releases
API for the latest release of this repository. If a newer version exists, a
banner shows the version and a button to open the release page or copy its
link. The check is read-only: it never downloads or installs files. Disable it
in Options.

## Packaging

Prebuilt packages are built as `.deb`, AppImage, `.tar.xz`, `.rpm` and Arch
`.pkg.tar.zst` (desktop entry, AppStream metainfo, icon and man page
included). Build scripts:

```bash
cargo build --release --locked
bash packaging/debian/build-deb.sh
bash packaging/appimage/build-appimage.sh
bash packaging/tarball/build-tarball.sh
bash packaging/rpm/build-rpm.sh      # needs rpmbuild
bash packaging/arch/build-arch.sh    # needs tar and zstd
python3 packaging/sbom/generate-sbom.py packaging/build/sbom.cdx.json
```

The release workflow builds x86_64 and aarch64 artifacts on version tags. It
runs fmt, clippy, tests, audit and deny first, checks that the tag matches
`Cargo.toml`, pins the linuxdeploy digest and cargo-auditable version,
publishes SHA-256 checksums and GitHub build provenance attestations, and
uploads a CycloneDX SBOM without dev-only dependencies.

Release binaries are built on Ubuntu 24.04 and need glibc 2.39 or newer. To
verify a download, run `sha256sum -c SHA256SUMS`, verify the git tag, and run
`gh attestation verify <file> --repo ell-shad/flatpak-batch-installer-rs`.

## Keyboard shortcuts

Space (toggle detail app), Ctrl+A (select all visible apps when no text field
has focus), Ctrl+D (deselect all, with Undo in the sidebar), Ctrl+F (search),
F5 (refresh), Ctrl+Enter (preflight review; does nothing while a dialog is
open), F1 (help), Ctrl+K (shortcuts), Esc (close dialog or clear filters).

## Project structure

```text
crates/
  fbi-core/          models, filters, cache, preflight, remote helpers
  fbi-flatpak/       typed Flatpak command builders and parsers
  fbi-gui/           egui/eframe application
  fbi-test-support/  fake flatpak fixture helper
packaging/           desktop file, metainfo, icons, man page, build scripts
ROADMAP.md           plan and parity matrix
ROADMAP-1.2.md       1.2 work and release checklist
```

## Troubleshooting

| Symptom | Fix |
|---|---|
| Remote not found | `flatpak --user remote-add --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo` |
| Empty names/summaries | Click **Update**, or run `flatpak --user update --appstream flathub` |
| Permission denied (system) | Approve the polkit password dialog, or switch Scope to **user** |
| GUI won't start (no display) | Run on an X11/Wayland session with OpenGL |
| Missing Tkinter errors | Not applicable; this is the Rust build. Install Rust and Flatpak instead. |

## License

GNU GPLv3 or later — see [LICENSE](LICENSE). Security reports:
[SECURITY.md](SECURITY.md).