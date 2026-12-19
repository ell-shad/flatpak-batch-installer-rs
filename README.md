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
- Preflight report with selected download size, free disk space and repair
  hints.
- Installed Apps tab with search, icons, runtime toggle, per-app updates and
  scope-aware uninstall.
- User and system scopes; system scope uses Flatpak's normal polkit prompt.
- Remote selector in the sidebar and remote add/remove in Options.
- Broken remote detection with a guided repair action.
- Save and load selections as `.txt` or `.json`.
- Compact sidebar, themes, keyboard shortcuts, help, options and an About
  window.
- Streaming Flatpak output, progress, Cancel and crash reports.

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
development).

1. Pick the install **Scope** in the sidebar or Options: `user` (safe default,
   no root needed) or `system`.
2. Click **Refresh** (or press **F5**) to load the catalog.
3. Type in the **Search** box to filter by name, app ID, summary or category.
4. Click rows to select apps; selection is kept while you filter.
5. Review the preflight report, then confirm to install.
6. Use the **Installed** tab to uninstall, update and manage remotes.

Long operations run in background threads. Flatpak output streams live into the
log area, and the **Cancel** button stops running operations.

## Safety behavior

- Every Flatpak call has an explicit scope: `--user`, `--system` or
  `--installation <name>`.
- Batch install runs one
  `flatpak install --assumeyes --noninteractive -- <remote> <ids>` command.
  Uninstall never passes `--delete-data`; app data is kept.
- Cancel sends SIGTERM to the child process group, waits 5 seconds, then sends
  SIGKILL. Installs have no hard timeout; catalog/list reads do.
- System scope uses Flatpak's normal polkit prompt. The app never runs `sudo`.

## Data locations

| Data | Path |
|---|---|
| Selection files | user-chosen `.txt` or `.json` |
| Catalog cache | `$XDG_CACHE_HOME/fbi/catalog.json` |
| Logs | `$XDG_STATE_HOME/fbi/logs/fbi.log` (daily rotation, 7 days) |
| Crash reports | `$XDG_STATE_HOME/fbi/crashes/` |
| Settings | `$XDG_CONFIG_HOME/fbi/settings.json` |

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
pins the linuxdeploy digest, publishes SHA-256 checksums and uploads a
CycloneDX SBOM.

## Keyboard shortcuts

Space (toggle detail app), Ctrl+A / Ctrl+D (select visible / deselect all),
Ctrl+F (search), F5 (refresh), Ctrl+Enter (preflight review), F1 (help),
Ctrl+K (shortcuts), Esc (close dialog or clear filters).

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
| Permission denied (system) | Switch Scope to **user** |
| GUI won't start (no display) | Run on an X11/Wayland session with OpenGL |
| Missing Tkinter errors | Not applicable; this is the Rust build. Install Rust and Flatpak instead. |

## License

GNU GPLv3 or later — see [LICENSE](LICENSE). Security reports:
[SECURITY.md](SECURITY.md).