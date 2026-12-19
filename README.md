# Flatpak Batch Installer (Rust)

Rust + egui rewrite of [Flatpak Batch Installer](https://github.com/ell-shad/flatpak-batch-installer).
One GUI binary: browse the Flathub catalog, select apps, review a pre-install
preflight report, install them in one `flatpak install` batch, and manage
installed apps with live output and cancellation.

The Python 0.8.0 application remains available in the old repository as the
parity reference until Rust 1.0 ships.

## Status

Implemented in this repository:

- `fbi-core`: validated `AppId`, scope/installation types, models, filters,
  selection I/O (`.txt`, legacy JSON array read/write, versioned JSON read),
  catalog cache (schema-versioned, TTL, atomic, corrupt-cache safe), preflight
  report model and pure checks.
- `fbi-flatpak`: typed Flatpak command builders, supervised streaming runner
  (process-group cancel ladder, read timeouts, exit taxonomy 0/1/2/124/127/130),
  parsers for catalog/installed/`remote-info`, isolated error classification,
  read-only preflight gathering.
- `fbi-gui`: egui/eframe + glow application shell with virtualized catalog
  table with icons and readable categories, installed-apps tab with search,
  runtime toggle, per-app update selection and scope-aware uninstall,
  search/status/category filters, detail panel with AppStream details,
  selection download size, preflight review modal, remote selector and remote
  management, broken-remote repair, confirmation modals, streaming log,
  Cancel, Save/Load selection, themes, keyboard shortcuts, help, options,
  panic hook with crash report and rotated logs.
- `fbi-test-support`: fake `flatpak` fixture helper and integration tests.

## Build and run

Requirements: Rust (see `rust-toolchain.toml`), Flatpak on the host, a working
X11 or Wayland session, and OpenGL (glow).

```bash
cargo build --release --locked
./target/release/flatpak-batch-installer
```

Set `FBI_FLATPAK_BIN` to use a different `flatpak` executable (tests and
development).

## Safety behavior

- Every Flatpak call has an explicit scope: `--user`, `--system` or
  `--installation <name>`.
- Batch install runs one `flatpak install --assumeyes --noninteractive -- <remote> <ids>`
  command. Uninstall never passes `--delete-data`; app data is kept.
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
`.pkg.tar.zst` (desktop entry, AppStream metainfo, icon and man page included).
Build scripts:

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

Space (toggle detail app), Ctrl+A/Ctrl+D (select visible / deselect all),
Ctrl+F (search), F5 (refresh), Ctrl+Enter (preflight review), F1 (help),
Ctrl+K (shortcuts), Esc (close dialog or clear filters).

## Known parity exceptions

- Pagination is replaced by a virtualized table.
- The Python CLI flags are not ported (GUI-only rewrite).

See `ROADMAP.md` for the full plan, parity matrix and remaining phases.
