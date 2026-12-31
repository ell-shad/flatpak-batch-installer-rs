# Agent notes for flatpak-batch-installer-rs

This repository is the Rust + egui rewrite of Flatpak Batch Installer. The
Python repository (`ell-shad/flatpak-batch-installer`) is the parity reference
and will be archived after Rust 1.0. Read `ROADMAP.md` for decisions, parity
matrix and phases.

## Non-negotiable invariants

1. **GUI only.** One binary (`flatpak-batch-installer`). Do not add a CLI.
2. **Typed argv only.** `fbi-flatpak` is the only crate that spawns processes.
   Never use `sh -c`, never interpolate strings into commands. Application
   IDs must pass through `AppId`; every command carries an explicit scope flag.
3. **Explicit safety flags.** Install/uninstall/update use `--assumeyes`;
   user scope also uses `--noninteractive`. System and named installations omit
   `--noninteractive` so Flatpak can show a polkit password dialog; child stdin
   stays null. Positional arguments follow `--`. Never pass `--delete-data`.
   (Amended by REVIEW-ROADMAP T5: `--noninteractive` makes the system helper
   check polkit without user interaction, so no password dialog can appear.)
4. **Validation at every boundary.** Catalog text, Flatpak output, selection
   files and cache are untrusted. Validate with the same constructors.
   Selection files read the legacy JSON array and schema 1 and 2 objects and
   write schema 2 (`{"schema": 2, "apps": [{"remote", "id"}]}`) for JSON;
   text files stay one entry per line. Size, entry and query caps apply.
   (Amended by REVIEW-ROADMAP R6: selections carry the remote for all-remotes
   catalogs.)
5. **Supervised processes.** Child stdin is null; machine-readable calls pin
   `LC_ALL=C.UTF-8`. Streaming output uses a bounded channel. Cancel sends
   SIGTERM to the child process group, waits 5 seconds, then sends SIGKILL.
   Read operations have hard timeouts; installs are cancellation-driven.
6. **Truthful progress.** Never report per-app success without authoritative
   output. Batch summary and raw streaming log are authoritative.
7. **UI thread rule.** Only the UI thread mutates UI state. The engine runs in
   a background thread and communicates with events.
8. **No panics on user input.** `unwrap` and `expect` are denied in
   non-test code. `fbi-core` and `fbi-flatpak` contain no GUI dependencies.
   Every first-party crate uses `#![forbid(unsafe_code)]`.
9. **Minimal dependencies.** A new crate needs a written justification tied to
   a roadmap section. Prefer existing crates in the workspace.
10. **Data locations.** Cache, logs, crash reports and settings live under
    XDG paths through the `directories` crate. All file writes are atomic.

## Checks before finishing

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Do not run real Flatpak transactions in tests. Use `fbi-test-support` fake
scripts and temporary XDG directories.
