# Review roadmap: flatpak-batch-installer-rs

- **Reviewed commit:** `adc1d2b` (version 1.2.0)
- **Review date:** 2026-12-31
- **Focus:** network, security, safety, Flatpak remote usability, GUI
- **Audience:** a coding agent working in this repository

The repository already has `ROADMAP.md`. Save this file under another name (for example `REVIEW-ROADMAP.md`) so the two are not confused, and so they do not collide on case-insensitive filesystems.

---

## 0. Instructions for the agent

1. Read `AGENT.md` first. Its invariants stay in force except where a task below says to amend one. Amend it in the same PR and say why.
2. One task per PR, in the order of section 1. Do not mix refactors with fixes.
3. Write the failing test first, then the fix.
4. Never run real transactions against the developer's installations. Use `fbi-test-support` fakes, or the isolated lab in Appendix A.
5. Before finishing each task:
   ```bash
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```
6. Refer to code by function name. Line numbers will drift.
7. New dependencies need a written justification (invariant 9).

### Evidence tags

| Tag | Meaning |
|---|---|
| `REPRO` | Reproduced by running real Flatpak 1.14.6 or the project's own code |
| `UPSTREAM` | Read in Flatpak or library source; not run end to end |
| `CODE` | Read in this repository; not run |

Treat `UPSTREAM` and `CODE` items as strong hypotheses. Confirm each with a test before changing behaviour.

### Review environment

Ubuntu 24.04, Flatpak 1.14.6, distro Rust 1.97 (the repo pins 1.100.1; `rust-toolchain.toml` was removed in a scratch copy). All existing tests passed. Not exercised: system-scope operations, polkit, a live desktop session, Flathub network access, aarch64, packaging scripts.

### Why CI did not catch the worst bugs

The fake `flatpak` fixtures (for example `gui_flow_select_preflight_install`, `parses_rich_and_sparse_remote_info`) print `Download Size:` and a `Permissions:` block. No released Flatpak was found to print that for `remote-info`. Fixtures must be captured from real Flatpak output (task T0).

---

## 1. Priority order

| ID | Task | Pri | Evidence | Size | Depends |
|---|---|---|---|---|---|
| T0 | Real-output fixtures | P0 | REPRO | S | - |
| T1 | Permission review is dead | P0 | REPRO | M | T0 |
| T2 | Sizes always unknown, disk check void | P0 | REPRO | S | T0 |
| T3 | Repair destroys remotes | P0 | REPRO | M | - |
| T4 | Reviewed plan differs from executed plan | P0 | REPRO | S | - |
| T5 | System scope cannot prompt for auth | P0 | UPSTREAM | M | - |
| T6 | Three RustSec vulnerabilities | P0 | REPRO | XS | - |
| T7 | Process supervision and cancel | P1 | REPRO + CODE | M | - |
| T8 | Closing the window mid-transaction | P1 | CODE | S | T7 |
| T9 | Uninstall/update ignore branch and arch | P1 | REPRO | M | - |
| T10 | First-run state, repaint, status messages | P1 | REPRO + CODE | S | - |
| T11 | Stale catalog across remote/scope | P1 | CODE | M | T4 |
| T12 | "Update All" scope mismatch | P1 | CODE | S | - |
| T13 | AppStream parser and icon paths | P1 | REPRO | S | - |
| T14 | Image decode can crash the app | P1 | UPSTREAM | S | - |
| T15 | Preflight accuracy, progress, cancel | P1 | CODE | M | T1, T2 |
| T16 | Smaller correctness fixes | P2 | mixed | S | - |
| N1-N5 | Network hardening | P1/P2 | mixed | M | - |
| R1-R7 | Remote usability | P2 | - | L | T3, T11 |
| G1-G9 | GUI improvements | P2 | mixed | L | T10 |
| S1-S6 | Release, supply chain, docs | P2 | CODE | S | - |

**Suggested releases:** 1.2.1 = T0-T6. 1.3.0 = T7-T16 and N. 1.4.0 = R and G.

---

## 2. P0 tasks

### T0. Real-output fixtures

- Add `crates/fbi-flatpak/tests/fixtures/<flatpak-version>/` with captured stdout/stderr for: `--version`, `remote-ls` (all column sets used), `list --app`, `list --runtime`, `remotes`, `remote-info`, `remote-info --show-metadata`, and the errors for unknown option, missing ref, missing remote, GPG failure.
- Capture at least 1.14.x (Ubuntu 24.04) and 1.16.x, using Appendix A, with `LC_ALL=C.UTF-8`.
- Make the GUI and client fakes replay these files. Unknown argv must make the fake exit non-zero (today it exits 0, which hides bad arguments).

### T1. Permission review never shows anything `REPRO`

**Where:** `fbi-flatpak/src/client.rs` (`remote_info`, `remote_info_args`), `remote_info.rs` (`parse_remote_info`), `fbi-core/src/preflight.rs` (`permission_risks`, `BROAD_PERMISSIONS`).

**Problem**
- `flatpak remote-info --show-permissions` does not exist: `error: Unknown option --show-permissions`. (`flatpak info` has it; `remote-info` does not.)
- The client treats this as an "old Flatpak" case and retries without the flag. Normal output has no permissions section.
- Result: every app looks as if it requests nothing. This is a silent failure of the main safety feature.

**Fix**
1. Use `flatpak <scope> remote-info --show-metadata -- <remote> <ref>`. It prints the app's keyfile. Real output:
   ```ini
   [Application]
   name=org.example.App
   runtime=org.example.Platform/x86_64/1

   [Context]
   shared=network;
   sockets=x11;session-bus;
   filesystems=host;
   devices=all;
   ```
2. Note that any `--show-*` flag switches off the normal listing, so metadata and the normal listing are separate calls. Keep the normal call only if end-of-life text is still needed.
3. Add a small keyfile parser in `fbi-flatpak` (size cap 256 KiB, semicolon lists, ignore unknown groups). Parse `[Context]` (`shared`, `sockets`, `devices`, `features`, `filesystems`, `persistent`), `[Session Bus Policy]`, `[System Bus Policy]`, `[Environment]`.
4. Replace the token list with a typed model:
   ```rust
   pub enum PermissionState { Known(Permissions), Unknown { reason: String } }
   ```
   `Unknown` must be shown as "Permissions could not be read", never as "none".
5. Classify by exact field and value, not substring on a joined string. Ignore negated values (`!x`). Proposed tiers:

   | Tier | Rules |
   |---|---|
   | Critical (can leave the sandbox) | session/system bus `org.freedesktop.Flatpak=talk\|own`; `sockets=session-bus` or `system-bus`; `filesystems=host` or `home` without `:ro`; write access to `xdg-data/flatpak` or `~/.local/share/flatpak` |
   | High | `devices=all`; `sockets=x11` (not `fallback-x11`); `ssh-auth`; `gpg-agent`; read-only `host`/`home`; `features=devel` |
   | Medium | `shared=network`; `sockets=pulseaudio`; other explicit paths and `xdg-*` directories |

**Accept when:** lab app above yields Critical for `session-bus` and `host`, High for `devices=all` and `x11`, Medium for `network`; a failing metadata call yields `Unknown` and a visible warning.

### T2. Download and installed sizes are always unknown `REPRO`

**Where:** `parse_remote_info`, `evaluate_preflight`.

**Problem:** the parser matches `download size` / `installed size`. Flatpak 1.14.10, 1.15.12, 1.16.0, 1.16.1 and 1.17.0 print `Download:` and `Installed:` (checked in source; 1.14.6 checked at run time). Only the unreleased `main` branch uses the longer labels. So totals are 0, and the "not enough disk space" blocker can never fire.

**Fix**
1. Preferred: get sizes for all refs in one call, without parsing labels:
   ```
   flatpak <scope> remote-ls <remote> --app --columns=application,download-size,installed-size,runtime
   ```
   Verified on 1.14.6.
2. Also accept both label spellings in `parse_remote_info`.
3. `parse_size`: accept singular `byte`; keep the non-breaking-space case covered by a test.
4. Add the size of runtimes that are not yet installed to the required space.
5. If any size is unknown, show "disk space could not be verified" instead of treating it as 0.
6. Hardening: also set `LANGUAGE=C` next to `LC_ALL` in `FlatpakClient::spec`.

**Accept when:** 1.14 and 1.16 fixtures give non-zero totals; a fixture needing more than the free space produces a blocker.

### T3. "Repair remote" can delete a remote and leave nothing `REPRO`

**Where:** `FlatpakClient::repair_remote`, `ops.rs` (`RepairRemote`), `app.rs` (repair confirm text).

**Problem**
1. It runs `remote-delete --force <selected>` before anything that needs the network. With the network down, the re-add fails and the remote list is empty.
2. It always re-adds **Flathub**, whatever remote was selected. Repairing `fedora` or a company remote deletes it and adds Flathub. The dialog says "Remove and re-add the 'X' remote", which is false.
3. `--force` removes a remote that installed apps still use, so they stop receiving updates if the re-add fails.
4. Custom settings (URL mirror, filter, priority, subset, GPG key) are lost.

**Fix (never delete first)**
1. Retry `update --appstream <remote>`.
2. For a known remote whose configured URL matches the built-in entry (Flathub: `https://dl.flathub.org/repo/`): download the `.flatpakrepo` to a temp file over HTTPS, extract `GPGKey`, then run `remote-modify --gpg-import=<file> --url=<url> <remote>`. `remote-modify` changes the remote in place.
3. For any other remote: do not modify it. Show its URL, options and the manual steps.
4. If a delete-and-re-add fallback is kept: download and validate the replacement first, record the old settings, require a second confirmation, and restore on failure.
5. Map built-in entries by `(name, url)`, never by name alone.

**Accept when:** repair while offline leaves the remote list unchanged; repairing a custom remote never adds Flathub and never calls `remote-delete`.

### T4. The install can differ from what was reviewed `REPRO`

**Where:** `app.rs` (`request_preflight`, `handle_event` for `Preflight`, `preflight_modal`, `start_install`), `ops.rs`.

**Problem:** `start_install` reads `self.installation()` and `self.settings.remote` at click time. The sidebar stays active while preflight runs. Reproduced: report said `user`, the command run was `--system install`.

**Fix**
```rust
struct InstallPlan { installation: Installation, remote: RemoteName, report: PreflightReport }
```
- The `Preflight` event carries `installation` and `remote`.
- `start_install(plan)` uses only the plan.
- Disable the Scope and Remote selectors while preflight runs.
- Show the remote name and URL in the review dialog.
- Apply the same rule to every confirm dialog: capture all parameters when it opens.

**Accept when:** changing scope or remote during preflight cannot change the executed argv.

### T5. System scope cannot ask for a password `UPSTREAM`

**Where:** `install_args`, `uninstall_args`, `update_args`; `AGENT.md` invariant 3; `README.md`; `evaluate_preflight` warning; `FlatpakError::hint`.

**Problem**
- With `--noninteractive`, Flatpak sets no-interaction on the transaction (`app/flatpak-quiet-transaction.c`), passes `*_NO_INTERACTION` to the system helper, and the helper checks polkit without `ALLOW_USER_INTERACTION`.
- So no authentication dialog can appear. A user who needs a password gets `Flatpak system operation ... not allowed for user`.
- Users in the privileged group on a local active session are typically allowed by Flatpak's polkit rules **with no prompt at all**.
- The README, the preflight warning and the hints promise a prompt in both cases.

**Fix**
1. Confirm first on a VM with a non-admin user.
2. For `System` and `Named`, pass `--assumeyes` without `--noninteractive`. Keep stdin null so any unexpected question fails instead of being answered.
3. Check the output: the interactive transaction prints tables and progress. Without a TTY it should be plain text; confirm the log stays readable.
4. Flatpak registers its own text polkit agent as a fallback, so the desktop agent should take precedence. Verify on GNOME and KDE, and define what happens on a session with no agent.
5. Classify `not allowed for user` and `Authorization error` as `PermissionDenied`.
6. Change the wording to "may ask for an administrator password".
7. Amend invariant 3.

**Accept when:** argv tests differ by scope; a manual VM test shows a dialog for a non-admin user and a clean failure when it is dismissed.

### T6. Vulnerable dependencies `REPRO`

`cargo audit` (0.23.0) on the lockfile:

| Advisory | Crate | Fixed in |
|---|---|---|
| RUSTSEC-2026-0724 | zbus 5.19.0 | 5.19.1 |
| RUSTSEC-2026-0740 | zbus 5.19.0 | 5.19.2 |
| RUSTSEC-2026-0741 | zvariant 5.15.1 | 5.15.2 |

All three are medium (5.5) and come in through `dark-light` 3.0.0.

```bash
cargo update -p zbus -p zvariant
```
Verified in a scratch copy: resolves to zbus 5.19.2 and zvariant 5.15.2, all tests pass, vulnerabilities gone.

Three "unmaintained" warnings remain (`zbus_names`, `zvariant`, `zvariant_derive`). Decide whether to replace `dark-light` or record an ignore with a reason. Also run the audit and `cargo deny` on a weekly schedule, not only on push.

---

## 3. P1 tasks

### T7. Process supervision

**Where:** `fbi-flatpak/src/process.rs`.

| Problem | Evidence | Fix |
|---|---|---|
| Cancel hangs while a grandchild ignores SIGTERM and holds the pipe. With a 0.5 s grace it returned after 6 s (the grandchild's lifetime). | REPRO | After signalling, once the leader exits, `killpg(SIGKILL)` the group. Put a timeout on the reader joins and abort them. |
| `run_capture` timeout relies on `kill_on_drop`, which kills only the direct child. | CODE | Kill the process group on timeout. |
| `run_capture` output and the `read_lines` line buffer are unbounded. | CODE | Cap capture (for example 32 MiB) and line length (8 KiB, then split). |
| A cancelled *queued* operation still spawns `flatpak`, then signals it. | CODE | In `run_streaming` and in dispatch, return `cancelled` before spawning. |
| `spawn_command` uses blocking `thread::sleep` in async code. | CODE | Use `tokio::time::sleep`. |

Killing the client may not stop work already handed to the system helper. After a cancel, refresh installed state and say that some items may have completed.

### T8. Closing the window during a transaction `CODE`

No `close_requested` or `on_exit` handling exists. The child is in its own process group and the engine thread is detached, so `flatpak` is left running with broken pipes.

- On `viewport().input().close_requested()` with an active transaction, send `ViewportCommand::CancelClose` and ask: keep waiting, or cancel and quit.
- "Cancel and quit" signals the group and waits for exit (bounded) before closing.

### T9. Refs need kind, arch and branch

**Where:** `uninstall_args`, `update_args`, `selected_installed`, `installed_view`, `confirm_modal`.

- `REPRO`: with two branches of a runtime installed, `uninstall ... -- org.example.Platform` asks which one, gets no input and exits 1, which aborts the whole batch. `uninstall ... -- runtime/org.example.Platform/x86_64/2` succeeds.
- `CODE`: the selection key is `(installation, app_id)`, so ticking one branch ticks all of them.
- `UPSTREAM`: with `--assumeyes`, removing a runtime **extension** that apps use is confirmed automatically.

**Fix:** add a validated `FullRef { kind, id, arch, branch }` (validate arch and branch like `RemoteName`). Use it for selection keys, uninstall and update. Warn before removing runtimes or extensions. Show app data retention in the dialog as now.

### T10. First run, repainting and status messages

1. `REPRO`: `build()` sends `RefreshCatalog` without adding it to `active_ops`. During the first load the app shows "No catalog data yet" and an "Add Flathub remote" button. Route startup through `refresh_catalog()`.
2. `CODE`: repaint is requested only while `active_ops`, `preflight_running` or `loading_installed` is set, so startup results can sit unseen until the mouse moves. Give the worker an `egui::Context` clone and call `request_repaint()` after every event. Then drop the 100 ms polling.
3. `CODE` (checked by search): `status_message` is written in many places and **never rendered**. "Saved N apps", "Cancelling...", "finished successfully" and "link was copied" are invisible. Add a status bar.
4. Replace the 20 ms `try_recv` loop in `run_worker_with_client` with a `tokio::sync::mpsc` receiver.

### T11. Catalog identity `CODE`

- `Catalog` events carry no remote or installation, and `refresh_catalog` returns early while a refresh is running. Switching remote mid-refresh can show the old remote's apps under the new name.
- The cache is one `catalog.json` for every remote and scope.
- `selection` survives a remote switch.
- `save_cache` does not enforce `MAX_CACHE_BYTES` (8 MiB) but `load_cache` does, so a large catalog would be written and then ignored forever.

**Fix:** tag requests and events with `(installation, remote, generation)` and drop stale ones; key cache files by scope and remote; record the remote in each selected item or clear the selection with a notice; enforce the same size limit on save and load and report it.

### T12. "Update All" does more than the screen shows `CODE`

Update badges come from `remote-ls <selected remote> --updates --app`. "Update All" runs `flatpak update`, which covers every remote and runtimes too. The dialog lists nothing.

**Fix:** query `remote-ls --updates` across all remotes, include runtimes, and list the refs in the confirm dialog.

Related: `LoadAllInstalled` discards every error with `if let Ok`, so a failure looks like "No installed apps". Send `InstalledFailed` and mark partial results.

### T13. AppStream parser `REPRO`

**Where:** `appstream.rs`.

- quick-xml 0.41 reports entities as `Event::GeneralRef`, which is ignored. `Tom &amp; Jerry` becomes `Tom`; `...?a=1&amp;b=2` becomes `...?a=1`. Accumulate text and resolved references until the element ends.
- An icon value of `../../../../../etc/x.png` is kept as `icons/64x64/../../../../../etc/x.png`. Accept only a bare file name (no `/`, no leading `.`). Apply the same check to icon paths loaded from the cache file.
- Gzip input has no size limit. Wrap the decoder in `.take(256 MiB)` and cap component and field lengths.
- Parse errors end the loop silently, giving partial metadata. Log them.

### T14. Image decoding `UPSTREAM`

**Where:** `ensure_screenshot`, `fetch_screenshot_bytes`.

- The app accepts images up to 10,000 px per side. `egui_glow` **asserts** that textures fit the GPU limit, so a large screenshot can panic the app.
- `load_from_memory` runs on the UI thread and may allocate up to 512 MB.
- `screenshot_cache` never evicts.

**Fix:** decode on a worker thread with `ImageReader` and explicit `Limits`; downscale to `min(4096, ctx.input(|i| i.max_texture_side))`; keep an LRU of about 8 textures. Downscale icons too.

### T15. Preflight accuracy and control `CODE`

- Any `remote-info` error is turned into `None` by `unwrap_or_default()` and reported as "App was not found in the remote". Keep three states: found, not in remote, could not check.
- No progress and no cancel, although a large selection means many calls (limit 1000, concurrency 4). Send `n of m` events and accept a `CancelToken`.
- Normal `remote-info` may refresh AppStream on every call. Refresh once, then pass `--cached`.
- `appstream_age_days` is always `None`, so the staleness warning is unreachable. Compute it from the active AppStream directory.
- The missing-remote blocker says "Flathub" for any remote.
- "Save report" uses `fs::write`; make it atomic.

### T16. Smaller fixes

- `Installation::cli_args` produces `--installation NAME`. Flatpak rejects this (`'default' is not a flatpak command`); use `--installation=NAME`. `REPRO` (latent: the GUI only offers user and system today).
- `save_settings` uses `fs::write`, breaking invariant 10. Use temp file and rename. Report a corrupt settings file instead of silently resetting.
- `classify_flatpak_error` matches broad words (`signature`, `permission`, `connection`). Add ordered, fixture-backed cases.
- `appstream_active_dir` ignores `FLATPAK_USER_DIR` and `FLATPAK_SYSTEM_DIR`, and may fall back to another architecture's directory.
- `FBI_FLATPAK_BIN` replaces the executable in release builds too. Log it and show it in About.

---

## 4. Network

Current outbound traffic: the GitHub release check (on startup, on by default), screenshot downloads from URLs in AppStream data, a TCP connect to `dl.flathub.org:443` during preflight, and whatever `flatpak` itself does.

### N1. One hardened HTTP client (P1)

Create one `ureq` agent builder used by every request: `https_only(true)`, low `max_redirects` (3), global timeout, body limit, user agent. Keep environment proxy support and test it. `screenshot` URLs may currently be `http://`, and redirects can downgrade.

### N2. Screenshot privacy (P2)

- Add a setting "Load images from the internet".
- Show the host before the first load from a host other than the remote's own.
- Refuse loopback, link-local and private addresses, including after redirects.
- Homepage and screenshot links come from remote metadata: show the full URL before opening it.

### N3. Connectivity check (P2) `CODE`

`check_network` connects straight to `dl.flathub.org`, ignoring proxies and the selected remote. Behind a proxy it warns falsely; with another remote it is irrelevant. Derive the host from the remote URL and honour the proxy, or drop the probe and report the real `remote-info` failures.

### N4. Remote URL validation (P1)

`validate_remote_url` accepts `http://` and `user:password@host`. Reject user info. Require HTTPS by default, with an explicit warning dialog for HTTP: a `.flatpakrepo` fetched over HTTP lets an attacker on the network supply the signing key. Test IPv6 literals.

### N5. Add-remote outcomes (P1) `REPRO`

- Adding a plain repository URL without a key returns exit 1 (`GPG verification enabled, but no summary signatures found`) **but leaves the remote configured**. The app reports failure and does not refresh the list.
- Adding an existing name with a different URL returns exit 0 and changes nothing. The app reports success.

**Fix:** check for the name first and report a conflict; after a failed add, re-read the list and offer to remove only what this action created; always send `RemotesChanged`.

---

## 5. Flatpak remote usability (P2)

| ID | Feature | Details |
|---|---|---|
| R1 | Add from `.flatpakrepo` | Accept URL or local file. Download it, show title, URL, whether a GPG key is present and its SHA-256, then `remote-add` from the local temp file. For a raw repository URL require a key file (`--gpg-import`). Do not offer `--no-gpg-verify` in the normal flow. |
| R2 | Verify after adding | Run `remote-ls` for the new remote; show app count or a clear error; roll back as in N5. |
| R3 | One-click presets | Flathub, Flathub Beta, GNOME Nightly. Check each official URL at implementation time and hard-code HTTPS only. Label beta and nightly as unstable. |
| R4 | Remote manager page | `remotes --show-disabled --columns=name,title,url,priority,subset,filter,options,homepage`. Actions: enable/disable, set URL (`remote-modify`), refresh metadata, remove. Badge `no-gpg-verify`, filtered and subset remotes. When removal is refused, list the installed refs that use the remote. |
| R5 | All-remotes catalog | Add `remote` to `AppEntry` and selections, plus a Remote column. `flatpak install` takes one remote, so group the plan by remote and preflight each group. Handle one remote name existing in both user and system. |
| R6 | Import and export | Open `.flatpakref` files (review URL, remote and key first). Selection schema 2 with `{remote, id}`; keep reading both current formats. Writing schema 2 needs an amendment to invariant 4. |
| R7 | Show the command | "Copy equivalent command" in the review dialog, built from the same typed argv. |

---

## 6. GUI (P2)

| ID | Problem | Change |
|---|---|---|
| G1 | Every frame: `visible_indices` filters and sorts the whole catalog with string allocations; `categories()` rebuilds; the installed view clones rows and does `catalog.find` per row; `path.is_file()` per visible row. `CODE` | Cache results and recompute on change. Pre-lowercase search keys. Index the catalog by ID. |
| G2 | `Ctrl+A` is documented but not implemented. `CODE` (checked by search) | Implement it when no text field has focus. Do not fire `Ctrl+Enter` while a dialog is open. |
| G3 | "Select visible" with no filter can exceed the 1000 limit, which is reported only at install. `Ctrl+D` clears everything with no undo. Selected IDs absent from the catalog are invisible. | Confirm large selections, add a selection drawer (list, size, remove, missing IDs) and undo. |
| G4 | The review dialog is a long list of raw tokens. | Summary first; group by risk tier; plain-language permissions; explicit "unknown" state; collapse apps with no findings; require a tick for Critical. |
| G5 | Little progress feedback; the log draws up to 5000 labels per frame. | Use `ScrollArea::show_rows`; show elapsed time and "item n of m" from output as information only (invariant 6); offer "Save log"; keep an operation summary. |
| G6 | Severity and banner colours are hard-coded; pale blue and amber are hard to read on light backgrounds. System theme is read once at startup. | Use theme-aware colours with checked contrast; follow theme changes. |
| G7 | At 860 px, the 232 px sidebar and 280 px detail panel leave little table width. | Make panels resizable or collapsible; allow hiding columns; save widths. |
| G8 | Screenshots are "View screenshot N" buttons; sort shows `(asc)`/`(desc)`. | Thumbnails (subject to N2); arrow glyphs. |
| G9 | Keyboard and screen-reader use is untested. | Label icon-only controls and checkboxes with the app name; test tab order; enable the `egui_kittest` accessibility check, currently turned off in the GUI test. |

---

## 7. Release, supply chain and docs (P2)

- **S1** `release.yml`: set `contents: read` at the top and `contents: write` only on `publish`.
- **S2** Run fmt, clippy, tests, audit and deny in the release workflow (or require them), and fail if the tag does not match the version in `Cargo.toml`.
- **S3** `SHA256SUMS` sits beside the files it protects. Add build provenance attestations (`actions/attest-build-provenance`) or signatures, and document verification.
- **S4** Pin the `cargo-auditable` version. Make the SBOM exclude dev-only dependencies or mark them.
- **S5** Binaries are built on Ubuntu 24.04 and the `.deb` depends on unversioned `libc6`. Check the required glibc symbols; either build on an older base or declare the minimum. Test the AppImage on an older distribution before calling it universal.
- **S6** Docs: correct the system-scope prompt claim (T5) and `Ctrl+A` (G2); list screenshot downloads and the connectivity probe in `SECURITY.md`, which currently describes only the update check.

---

## Appendix A: isolated test lab

No root, no network, does not touch your installations.

```bash
export LAB=$(mktemp -d) LC_ALL=C.UTF-8
export FLATPAK_USER_DIR=$LAB/user
cd "$LAB"

for br in 1 2; do
  mkdir -p rt$br/files rt$br/usr && echo hi > rt$br/usr/f
  printf '[Runtime]\nname=org.example.Platform\nruntime=org.example.Platform/x86_64/%s\n' $br > rt$br/metadata
  flatpak build-export --runtime repo rt$br $br
done

mkdir -p app/files/bin app/export
cat > app/metadata <<'EOF'
[Application]
name=org.example.App
runtime=org.example.Platform/x86_64/1
command=true

[Context]
shared=network;
sockets=x11;session-bus;
filesystems=host;
devices=all;
EOF
flatpak build-export repo app stable
flatpak build-update-repo repo
flatpak --user remote-add --no-gpg-verify lab "file://$LAB/repo"
```

`x86_64` is assumed. The repo has no AppStream data; on 1.14.6 plain `remote-info` then prints its fields and ends with an assertion message. That is a lab artifact.

Plain-URL case for N5:

```bash
python3 -m http.server 8765 --bind 127.0.0.1 -d "$LAB/repo" &
flatpak --user remote-add --if-not-exists plain http://127.0.0.1:8765/   # exits 1
flatpak --user remotes                                                   # "plain" is listed
kill %1
```

## Appendix B: regression tests to add

| Test | Expected |
|---|---|
| Metadata of the lab app | Tiers as in T1 |
| `parse_remote_info` on 1.14 output | Sizes are `Some` |
| Repair with the re-add failing | Remote still listed |
| Repair of a non-Flathub remote | No Flathub add, no delete |
| Change scope during preflight, then install | Argv uses the reviewed scope |
| First frame after `build()` | Loading state, not "No catalog data yet" |
| Cancel with `(trap '' TERM; sleep 6) & wait` | Returns within grace plus 1 s |
| AppStream with `&amp;` | Full name and URL |
| Icon value containing `../` | Rejected |
| Uninstall with two branches installed | Argv contains the full ref |
| 20,000 px screenshot | Downscaled or refused, no panic |
