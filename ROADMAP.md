# Flatpak Batch Installer — Rust Rewrite Roadmap

| | |
|---|---|
| **Repository** | <https://github.com/ell-shad/flatpak-batch-installer> |
| **Reviewed revision** | `efc7da5e5ed7e22ceb3a1b823c685cde29ee406e` (2026-12-07), version `0.7.0` |
| **Current stack** | Python 3.10+ / Tkinter + ttkbootstrap (declared dependency, built-in fallback), GPL-3.0-or-later |
| **Target stack** | Rust (stable), **single GUI binary** with egui/eframe (glow renderer), GPL-3.0-or-later. **No CLI in the Rust app.** |
| **Document date** | 2026-12-18 |
| **Status** | Merged from three review/roadmap drafts; owner decisions locked (§0). Remaining defaults noted in §16. |

This document merges three independent drafts:

- **Draft A** — source review and rewrite roadmap (findings `P1`–`P3`, GTK 4 recommendation, single-package layout, phases 0–9).
- **Draft B** — Rust + egui rewrite roadmap (findings `B1`–`B11`, parity matrix, pre-install preflight, phases 0–8).
- **Draft C** — sprint-based rewrite roadmap (findings `F-01`–`F-12`, workspace/sprint plan, crate baseline, risks, cutover).

Where drafts disagreed, the owner's decision is recorded in §0; remaining defaults are in §16.

---

## 0. Locked decisions (owner, 2026-12-18)

- **D-1 — Finish Python first, then start the Rust rewrite in a new repository.** Complete the Python application in this repository first. Do the Rust rewrite in a new repository (to be created) and archive this repository after the Rust release. `ROADMAP.md` moves to the new repository.
- **D-2 — GUI only.** The Rust application is a desktop GUI. It has **no command-line interface**. The Python CLI is not ported. The product is a single GUI binary.
- **D-3 — Toolkit: egui/eframe with the glow renderer.** No GTK/libadwaita rewrite; no toolkit comparison phase.
- **D-4 — Feature scope for 1.0:** parity with v0.7.0 GUI features, plus:
  - real streaming, cancellation, scope-aware uninstall and typed validation (fixes),
  - **pre-install preflight** in 1.0 as a separate phase after the engine,
  - **catalog cache**,
  - **crash reports + rotated logs**.
- **D-5 — Install strategy:** one batch `flatpak install` command per request (parity). Per-ref status is shown only when output gives authoritative events.
- **D-6 — AppId validation:** Python-compatible regex (`^[A-Za-z0-9][A-Za-z0-9._-]*$`, max 255) enforced at every boundary; reverse-DNS shape is reported as an advisory warning, not a rejection.
- **D-7 — Selection JSON format:** accept both the legacy JSON array of strings and a versioned object on read; write the legacy JSON array by default for Python 0.7 compatibility. Keep `.txt` format.
- **D-8 — Packaging for 1.0:** `.deb` + AppImage + tarball. `.rpm` and Arch `PKGBUILD` follow after 1.0 (or in the final phase if time permits).

**Accepted defaults (not asked; change if needed):**

- Timeout policy: hard timeouts on bounded read operations only (catalog 180 s, list 60 s). Installs/updates/uninstalls are cancellation-driven, not timeout-driven.
- Progress reporting: per-ref states (Queued → Running → Done/Failed/Cancelled) only from exact authoritative output; never from substring guessing. Batch summary is authoritative.
- Crate split: workspace with `fbi-core`, `fbi-flatpak`, `fbi-gui`, `fbi-test-support` (no `fbi-cli`). A single package with the same modules is also acceptable if the owner prefers less structure.

---

## 1. Executive recommendation

Rewrite the application in Rust as a GUI application, preserving its current workflows, product identity and feature set (parity baseline). Do not perform a file-by-file translation of the Python code. Use the rewrite to establish strict boundaries between the domain model, Flatpak integration, operation lifecycle and GUI.

The Python program is already a useful Flatpak management application, not only a batch installer: catalog browsing, filtering, multi-selection, batch install, installed-app listing, uninstall, update-all, selection import/export, user/system scope selection and Linux desktop packaging. These form the parity baseline.

The rewrite is justified by verified weaknesses:

1. The Installed Apps view merges user and system rows, but uninstall targets the current global scope selector instead of the selected row's installation.
2. GUI workers still call Tk methods from background threads; closing the window does not cancel or supervise in-flight Flatpak child processes.
3. `stream_command()` buffers all output and invokes its callback only after the process exits — it is not streaming. Hard timeouts (600 s install, 300 s uninstall) can kill healthy large installs; there is no user cancellation.
4. App-ID validation exists only on the selection-file import path; catalog data and command builders accept arbitrary strings.
5. `ui.py` is a 1,570-line class (62 % of production code) mixing widgets, state, orchestration, parsing and worker coordination.

Rust with egui improves type safety, process supervision, structured errors, UI event handling and maintainability. Rust alone does not prevent wrong-scope uninstall, unsafe command construction, UI lifecycle races or compromised build inputs — those need explicit architecture, invariants and tests.

**Delivery strategy:** finish Python in this repository first; create the new Rust repository; build the core and engine (headless-testable), then CLI-free GUI with preflight. The single GUI binary reaches parity, hardening, native packaging and `1.0.0` in about 17 weeks part-time after the new repository starts. This repository is archived after Rust 1.0.0, with the final Python release and its tag kept for rollback.

---

## 2. Current state (Python 0.7.0)

### 2.1 What is already good (carry these over as invariants)

- Separate modules for catalog, configuration, Flatpak helpers, runner, models, resources, theme and GUI.
- Subprocess calls use argument arrays, never `shell=True` or shell-interpolated strings.
- User and system scopes are explicit on main Flatpak operations; user scope is the default.
- GUI install, uninstall and update require confirmation.
- Selection files have an app-ID allow-list (`^[A-Za-z0-9][A-Za-z0-9._-]*$`), duplicate handling and text/JSON support (fixed in 0.7.0).
- Missing `flatpak` executable and operation timeouts have some handling.
- Unit tests, display-backed GUI tests, CI (Python 3.10–3.13, with and without ttkbootstrap), CodeQL, Dependabot, release automation.
- `0.7.0` release ships `.deb`, AppImage, wheel and source archive.
- `catalog.py` / `flatpak.py` stay GUI-free and headless-testable.
- Docs discipline: README, CHANGELOG (Keep a Changelog), CONTRIBUTING, SECURITY, AGENT.md.
- `AGENT.md` rules: freeze-free GUI (workers in background threads), explicit `--user`/`--system` on every call, GUI-free helpers, confirmation for destructive actions.

### 2.2 Module inventory (measured at `efc7da5`)

| Module | LOC | Share | Role |
|---|---:|---:|---|
| `ui.py` | 1,570 | 61.8 % | Entire GUI: one `FlathubBrowser` class |
| `flatpak.py` | 244 | 9.6 % | subprocess wrappers + error diagnosis |
| `catalog.py` | 184 | 7.2 % | parse / filter / paginate / selection files |
| `theme.py` | 172 | 6.8 % | ttkbootstrap integration + fallback theme |
| `helptext.py` | 109 | 4.3 % | usage guide, About, shortcuts |
| `app.py` | 97 | 3.8 % | CLI parsing, GUI entry, dispatch heuristic |
| `installer.py` | 54 | 2.1 % | `stream_command` (batch runner) |
| `resources.py` | 42 | 1.7 % | icon loading |
| `config.py` | 41 | 1.6 % | constants (remote, scope, page size, palette) |
| `models.py` | 26 | 1.0 % | `App` dataclass |
| **Production total** | **2,539** | 100 % | + 31 LOC in two launcher scripts |
| `tests/` (6 files) | 902 | — | unittest suite (catalog, flatpak, installer, help, packaging, ui) |

### 2.3 Current architecture and command surface

```text
flatpak-gui.py (launcher)
   └─ flatpak_batch_installer/
        app.py      dispatch: argv[0] starts with "-" → CLI, else GUI
        ├─ CLI: argparse → flatpak wrappers → stdout
        └─ GUI: ui.py (FlathubBrowser, Tkinter)
                  background threads → installer.stream_command()
                                        └─ subprocess: flatpak <args>
        catalog.py  parse `flatpak remote-ls --columns=...` (tab-separated),
                    filter (query/status/category), paginate,
                    save/load selections (.txt / .json)
        flatpak.py  subprocess wrappers + stderr diagnosis by substring
        models.py   App dataclass (app_id, name, summary, category)
```

| Operation | Command used |
|---|---|
| Catalog | `flatpak [--user\|--system] remote-ls flathub --app --columns=application,name,description` |
| Installed set | `flatpak [...] list --app --columns=application[,name,version,origin]` |
| Batch install | `flatpak [...] install --assumeyes --noninteractive flathub <ids...>` |
| Uninstall | `flatpak [...] uninstall --assumeyes --noninteractive <ids...>` |
| Update all | `flatpak [...] update --noninteractive --assumeyes` |
| Metadata refresh | `flatpak [...] update --appstream flathub` |

Health: CI runs unittest on Python 3.10–3.13 under `xvfb` with and without ttkbootstrap; CodeQL and Dependabot active; release workflow builds sdist/wheel/AppImage/deb. All subprocess calls are mocked in tests; there is no end-to-end test with a fake `flatpak` executable. GUI tests skip without a display.

---

## 3. Findings (merged)

Severity is by user impact and the importance of fixing before a stable Rust release. These are static source-review findings on `efc7da5`; they are not claims of exploitation. Each finding becomes a regression test in the rewrite unless marked dropped.

| ID | Severity | Finding | Evidence | Rewrite requirement | Sources |
|---|---|---|---|---|---|
| R-01 | **P1** | **Uninstall ignores row installation.** Installed tab merges user+system rows, but `_installed_row_by_iid` maps rows to app ID only; `_uninstall_selected()` uses the current shared scope radio. Duplicate IDs across scopes collapse in the selection set. Table does not show scope. | `ui.py`, `flatpak.py` | Model installed items as full installation-specific refs (`InstalledRef`: installation/scope, kind, ID, arch, branch, origin/ref). Show scope in the table. Generate uninstall from selected row identities; never infer scope from a global selector. Group commands by installation. | A P1, B B3 |
| R-02 | **P1** | **Workers touch Tk; no supervised shutdown.** Workers call `self.after(...)` and read widgets from worker threads; `_alive` has a check-then-call race. Window close destroys the window but does not cancel or wait for the child process. | `ui.py`, `installer.py` | UI thread is the only widget/state mutator. Workers send typed events through a channel. Operation coordinator owns cancellation, timeout, process termination and a defined close policy (ask keep/cancel, or terminate process group and report partial state). | A P1, B B8, C F-02 |
| R-03 | **P1** | **Hard timeouts, no cancellation.** 600 s install / 300 s uninstall kill healthy large installs mid-transaction. No user-initiated stop exists. | `installer.py`, `ui.py` | Cancellation-driven operations. Cancel escalates SIGTERM → grace → SIGKILL on the child process group. Timeouts for bounded read operations only. | B B4, C F-01 |
| R-04 | **P1** | **App-ID validation missing at most boundaries.** `load_selection()` validates, but `parse_remote_ls()` accepts any non-empty ID; `build_install_cmd()` / `build_uninstall_cmd()` accept arbitrary strings; Python CLI `--install` passes raw values to argv. Not shell injection (argv lists), but option-like/malformed values can change Flatpak CLI interpretation. | `catalog.py`, `flatpak.py`, `app.py` | Typed `AppId` with single parser; required at catalog ingestion, selection import, GUI state/cache and command construction. Typed allow-listed `RemoteName`/installation IDs. Generic `Vec<String>` command builders are private to the engine. Add `--` before positional app IDs. | A P1, B B2, C F-08 |
| R-05 | **P2** | **Runner does not stream.** `stream_command()` reads into a list on a thread and calls `on_line` only after exit + join. Log is not live; memory grows with output; "live" per-app progress jumps Queued → Done. | `installer.py` | One process supervisor for all Flatpak operations: live bounded output events while running, bounded ring buffer, deadline even with silent child, cancellation, graceful→forced termination, process-group cleanup, exit code and partial-output preservation. Streaming timing test. | A P2, B B1, C F-01 |
| R-06 | **P2** | **Python CLI requires Tkinter.** `import tkinter as tk` at module scope in `app.py`. | `app.py` | **Not ported:** the Rust app is GUI-only (D-2). Fix the Python docs in the final Python release (no headless-CLI claim while Tk is imported) or leave as legacy note. | A P2, C F-03 |
| R-07 | **P2** | **Malformed JSON selection crashes GUI.** `load_selection()` can raise `JSONDecodeError`/`ValueError`; `load_selection_dialog()` catches `OSError` only. Wrong root type raises uncaught. Non-string JSON entries are filtered out without counting them as skipped. | `catalog.py`, `ui.py` | Typed parse errors with line/column or entry index; caught and shown at UI boundary. Count every rejected entry consistently. Fixtures: malformed, truncated, wrong-root-type, mixed-type. | A P2 |
| R-08 | **P2** | **Detail-panel self-referential pack target.** `on_row_focus()` calls `pack(before=self._detail_panel)` on itself before packing normally. | `ui.py` | Remove self-reference; stable insertion target; test focus opens panel, shows correct fields, closes cleanly. | A P2 |
| R-09 | **P2** | **Per-app progress is heuristic.** Output lines searched for each app ID as substring, then words like `installing`/`error`/`failed`; on zero exit, remaining rows marked done. | `ui.py` | Truthful batch-level progress + raw output unless events are authoritative. Exact-ref event parsing or batch state only; never report per-app success from exit code alone. | A P2, B B5, C F-09 |
| R-10 | **P2** | **Inconsistent process execution paths.** `run_flatpak()` uses `subprocess.run()`, `stream_command()` uses `Popen` with a second timeout implementation; CLI install calls `subprocess.run()` directly. | `flatpak.py`, `installer.py`, `app.py` | Every Flatpak operation goes through one backend interface and one process supervisor. Separate argument construction, process execution and result parsing. | A P2 |
| R-11 | **P2** | **All-or-nothing batch result.** One exit code for the whole batch; no per-app result or retry. | `flatpak.py` | Batch command retained (D-5); per-app results shown only when authoritative output gives them; summary lists failed items. | B B6 |
| R-12 | **P2** | **Error diagnosis by English substring matching.** `"not found" in low and "remote" in low`, `.replace("  ", " ")`; locale-sensitive. | `flatpak.py` | Typed `FlatpakError` enum; all string matching isolated in one adapter with fixtures; machine-readable calls pinned to `LC_ALL=C.UTF-8`; per-variant hints. | B B9, C F-04 |
| R-13 | **P3** | **Categories from 10 hard-coded ID prefixes** (`CATEGORY_MAP`); most apps land in "Other". | `catalog.py` | Prefer authoritative AppStream categories; fall back to `Other`/`Unknown` rather than implying ID prefix is authoritative. Keep category filtering separate from metadata retrieval. | A P3, B B7, C F-11 |
| R-14 | **P3** | **GUI monolith.** One class owns widget construction, selection state, filtering, orchestration, worker lifecycle, theme, dialogs, log and installed-app management. | `ui.py` | Separate domain state, use cases, backend interface, UI state and views. Views render state and emit intents; they do not build Flatpak commands. | A P3, C F-02 |
| R-15 | **P3** | **Docs and dependency declarations disagree.** README describes ttkbootstrap as optional, `pyproject.toml` declares it a runtime dependency; CLI described headless though Tk is imported at load; About text calls the app stdlib-only. | `README.md`, `AGENT.md`, `pyproject.toml`, `helptext.py` | One source of truth for Rust dependency policy and requirements; test/document examples where practical. Fix Python docs in the final Python release. | A P3, C F-12 |
| R-16 | **P3** | **Release build inputs not pinned/verified.** AppImage script downloads transient `appimagetool` from `continuous` URL without digest; Debian build downloads `ttkbootstrap>=1.10` unpinned; Actions pinned by tags; no checksums/signature/attestation. | `packaging/`, `.github/workflows/` | Pin tools/deps, verify digests/signatures, pin Actions to commit SHAs, publish checksums, signed/attested artifacts and SBOM. | A P3, B B10 |
| R-17 | **P3** | **No catalog cache.** Every refresh runs a full `remote-ls` (~2,800+ rows) over the network before anything displays. | `catalog.py` | On-disk schema-versioned catalog cache in XDG cache dir with TTL + stale-while-revalidate; corrupt cache ignored. | C F-05 |
| R-18 | **P3** | **Test gaps.** ~70 tests, all subprocess calls mocked; none assert streaming, which is why R-05 survived; GUI tests need a real display and skip otherwise. | `tests/` | `fake-flatpak` fixture executable (canned/slow/error/prompt modes), golden fixtures, event-timing tests, headless GUI tests with `egui_kittest`, property + fuzz tests. | B B11, C F-06 |
| R-19 | **P3** | **Dispatch heuristic.** `argv[0].startswith("-")` — unknown non-dash argument launches GUI; unknown flags go to argparse. | `app.py` | **Dropped:** no CLI in the Rust app. Single GUI binary always opens the window. | C F-07 |
| R-20 | **P3** | **Packaging baggage.** Python + Tk + Pillow host deps; several troubleshooting rows are Python-only; AppImage once shipped an empty bundle (0.6.1). | `README.md`, `packaging/` | Single GUI binary + thin packages; wrappers bundle only the binary and its runtime libs. | C F-10 |
| R-21 | **P3** | **Docs nits.** README structure block lists `flatpak-gui.py` twice (second should be `flathub-gui.py`); deprecated shim lingers. | `README.md` | Fix README before archiving; Rust repo has its own README. | C F-12 |

Also worth carrying over: error-message knowledge in `diagnose_catalog_error` (port as typed errors + fixtures), selection formats (`.txt` one ID per line with `#` comments; `.json` array of strings), and AGENT.md rules. Not worth carrying over: ttkbootstrap/dark-mode palette code, Tk dialog plumbing, pagination (replaced by virtualized table), deprecated `flathub-gui.py` shim, Python CLI.

---

## 4. Goals, non-goals, success criteria

### 4.1 Goals

- **G1 — Feature parity:** every user-visible GUI feature of v0.7.0 works in Rust (parity matrix §6), or has a documented, justified exception (pagination → virtualized scrolling table; Python CLI not ported).
- **G2 — Hardening by construction:** typed inputs at every boundary, strict schemas, no shell, no `sudo`, real streaming, cancellation, typed errors, supply-chain gates (§8).
- **G3 — Distribution simplification:** one GUI binary; native packaging wraps the binary, not a Python runtime.
- **G4 — Clean migration:** finish the Python app in this repository first; rewrite in a new repository; archive this repository after Rust `1.0.0`; keep the final Python release for rollback.
- **G5 — New value in 1.0:** pre-install preflight, catalog cache, crash reports and rotated logs (§0).

### 4.2 Non-goals (for 1.0)

- CLI in the Rust application (decision D-2).
- GTK 4 / libadwaita rewrite (decision D-3).
- Windows/macOS support (Flatpak is Linux-only).
- Replacing GNOME Software / Discover; this is a batch management tool.
- Talking to Flathub REST APIs or reimplementing Flatpak internals — `flatpak` stays the engine; we harden the client.
- Self-updating mechanism.
- i18n framework in 1.0 (centralize strings so it is trivial later).
- Shipping the app itself as a Flatpak (sandbox cannot see host `flatpak`; research only, post-1.0).
- Porting `flathub-gui.py`/`flatpak-gui.py` shims or Tk theme internals.
- Libflatpak/zbus backend in 1.0 (subprocess-first; post-1.0 spike).

### 4.3 Success criteria (measurable)

| ID | Criterion |
|---|---|
| SC-1 | Parity checklist (§6) 100 % ticked or exceptions documented in the release PR. |
| SC-2 | Headless GUI flow tests (egui_kittest) drive select → preflight/confirm → install → summary against `fake-flatpak` and pass in CI. |
| SC-3 | `#![forbid(unsafe_code)]` in all first-party crates; `cargo audit` and `cargo deny` clean in CI. |
| SC-4 | Cancel latency < 2 s from UI click to child process group dead; no zombie processes in tests. |
| SC-5 | Single GUI binary installs, launches and runs on the declared distro matrix with only documented runtime libraries (no Python/Tk/Pillow). |
| SC-6 | Live log latency < 200 ms from child output line to UI event (slow-emitter fixture). |
| SC-7 | Warm catalog start (cache hit) → table visible < 1 s. |

---

## 5. Architecture

### 5.1 Repository and workspace layout

The Rust rewrite lives in a **new repository** (to be created after the Python app is finished in this repository). Proposed layout:

```text
flatpak-batch-installer-rs/   (new repository)
  Cargo.toml            # [workspace] members = ["crates/*"]
  Cargo.lock            # committed
  rust-toolchain.toml   # pinned stable toolchain, MSRV documented
  deny.toml             # cargo-deny policy (advisories, licenses, bans, sources)
  AGENT.md              # adapted Python rules as engine invariants + minimal-dep rule
  crates/
    fbi-core/           # no processes, no GUI: types, models, filters, selection I/O, preflight model
    fbi-flatpak/        # the only code that spawns processes: client, streaming, cancellation, parsing, errors
    fbi-gui/            # egui/eframe application (the single binary)
    fbi-test-support/   # dev-only: fake-flatpak fixture builder, golden files
  fixtures/             # captured flatpak output, AppStream samples
  packaging/            # deb, AppImage, desktop, metainfo, icons
  docs/
```

A single-package layout with the same module boundaries is an acceptable alternative; crate split is an accepted default (§0).

Rules: one lockfile; synchronized versions; `fbi-core` and `fbi-flatpak` compile without any display or graphical library and contain no GUI dependencies; every first-party crate starts with `#![forbid(unsafe_code)]`.

```text
fbi-gui ──► fbi-flatpak ──► fbi-core
   ▲             │
   └── events ───┘     (flatpak binary is NOT a crate dep —
                        external process, argv-array only)
```

- `fbi-core`: pure data and pure functions. Property-testable, cross-platform-compilable.
- `fbi-flatpak`: only module that spawns processes; discovers the executable once, pins env, builds argv from typed values, parses output.
- `fbi-gui`: the only user-facing frontend; consumes engine events and renders state.

### 5.2 Domain and safety types

- `AppId` — validated Flatpak application ID. Constructed only through one parser. Parity with Python regex `^[A-Za-z0-9][A-Za-z0-9._-]*$` (max length 255); stricter reverse-DNS shape is reported as an advisory warning, not a rejection (D-6). Rejects `""`, `--assumeyes`, `; rm -rf ~`, leading `-`, whitespace, control chars, > 255 chars; accepts `org.gimp.GIMP`, `io.github.flatpak-batch-installer`.
- `Scope { User, System }` and `Installation` — user, default system, or a named system installation (model named installations now so future support needs no domain change).
- `RemoteName` — validated remote name, default `flathub`.
- `Arch`, `Branch` — typed.
- `InstalledRef` — installation + kind (app/runtime) + ID + architecture + branch + origin/ref where available. Replaces bare app-ID rows.
- `Ref { id: AppId, arch, branch }`.
- `InstallRequest`, `UninstallRequest`, `UpdateRequest` — immutable validated operation requests.
- `OperationId` — identifies one running operation so late events cannot update a newer operation's UI.
- `FlatpakError` (`thiserror`) — `FlatpakMissing`, `RemoteMissing{scope, remote}`, `AmbiguousInstallation`, `Network`, `PermissionDenied`, `DiskFull`, `InvalidRef`, `Cancelled`, `Timeout{idle_secs}`, `Parse{..}`, `Io(..)`, `Other{stderr}`, plus parity hints from `diagnose_catalog_error`.

All external text is untrusted: catalog data, imported files, cache, Flatpak output. Validate through the same constructors; never rely on UI validation alone.

### 5.3 Backend boundary

```rust
#[async_trait]
pub trait FlatpakBackend: Send + Sync {
    async fn catalog(&self, installation: &Installation, remote: &RemoteName) -> Result<Vec<AppEntry>>;
    async fn installed(&self, installation: &Installation) -> Result<Vec<InstalledRef>>;
    async fn remote_info(&self, installation: &Installation, remote: &RemoteName, r: &Ref) -> Result<RemoteInfo>;
    fn install(&self, plan: InstallPlan) -> OpStream;       // yields events, cancellable
    fn uninstall(&self, plan: UninstallPlan) -> OpStream;
    fn update(&self, installation: &Installation) -> OpStream;
    async fn update_appstream(&self, installation: &Installation, remote: &RemoteName) -> Result<()>;
}

pub enum EngineEvent {
    Line(Stream, String),                                   // raw merged output line/chunk
    RefStateChanged { app: Ref, state: RefState },          // Queued → Running → Done / Failed / Cancelled
    Progress { app: Option<Ref>, detail: Option<String> },  // only when authoritative
    Finished { exit: ExitStatus },
}
```

Implementations:

1. **`CliBackend`** — host `flatpak` executable. Argv only, never a shell. Positional args after `--`. Environment sanitized (`LC_ALL=C.UTF-8`) for parse-critical calls.
2. **`MockBackend`** — scripted events with timing, for unit tests and GUI development.
3. **`LibflatpakBackend` / D-Bus backend** — post-1.0. Typed API and real progress callbacks; same interface, no GUI/domain change.

### 5.4 Process supervisor (only component allowed to spawn `flatpak`)

- `std::process::Command` / `tokio::process` with explicit argument vectors (`Vec<OsString>`); never `sh -c`, never string interpolation.
- Resolve executable once; missing executable → typed `FlatpakMissing`.
- Explicit `--user`/`--system`/installation argument on every call (debug assertion).
- Machine-readable calls pin `LC_ALL=C.UTF-8` and explicit `--columns=...`.
- Child stdin is null; `--noninteractive --assumeyes` retained; if Flatpak attempts a prompt, fail fast with typed error instead of hanging.
- Output: `tokio::process` + reader; emit `EngineEvent::Line` per line/chunk, splitting on `\n` and `\r` (progress redraws); write into a bounded channel/ring buffer — never retain unbounded output in memory; preserve partial output.
- Cancellation: each child runs in its own process group (`Command::process_group(0)`); a cancellation token triggers SIGTERM to the group, 5 s grace, then SIGKILL. TERM first because Flatpak rolls back cleanly on TERM; KILL is last resort. No zombies; `pgrep`-style test.
- Timeouts: bounded read ops only (catalog 180 s, list 60 s). Installs/updates/uninstalls are cancellation-driven, not timeout-driven (accepted default, §0).
- Internal exit status taxonomy: `0` ok, `1`/`2` Flatpak errors, `124` timeout (read ops), `127` executable missing, `130` cancelled.
- Serialization: Flatpak locks installations; install/update/uninstall run on one worker queue per installation. Catalog/installed queries may run concurrently.
- Never run `sudo` or elevate the app; system scope relies on Flatpak's polkit flow.
- Never enable `--delete-data` by default; uninstall removes the selected app ref and preserves app data unless the user explicitly opts in through a separately explained action with its own confirmation.

### 5.5 Operation / event model

State machine per operation:

`Idle → Starting → Running → {Succeeded, Failed, TimedOut, Cancelled}` (with `CancelRequested` transition while running).

- Engine runs on a `tokio` runtime in a background thread; the UI thread never blocks on Flatpak work.
- Each event carries `OperationId`; the UI ignores events for old or completed operations.
- Events: `Started`, `OutputLine`, `ProgressChanged`, `ItemResult` (only when authoritative), `Finished`.
- `fbi-gui` holds an `mpsc` receiver, drains it every frame, calls `ctx.request_repaint()` when events arrive. The UI thread is the only mutator of UI state and widgets (fixes R-02).
- Closing the window during an active transaction follows a defined, tested policy: ask to keep running/cancel, or terminate child process group and report that completed Flatpak transactions remain intact (Phase 0 decision).
- Only one conflicting Flatpak transaction at a time.

### 5.6 Persistence and paths

| Data | Location | Format / policy |
|---|---|---|
| Selection files | user-chosen (native dialog) | `.txt` parity (one ID per line, `#` comments); JSON: **read** legacy array of strings or versioned object, **write** legacy array (D-7); strict typed parse; size cap (1 MiB), entry cap (10,000), field length cap; atomic writes (tempfile + rename); malformed input → typed error with line/column/entry index |
| Catalog cache | `$XDG_CACHE_HOME/fbi/catalog.json` | `{schema: 1, fetched_at, ttl, apps: [...]}`; schema-versioned; corrupt cache ignored, not trusted; TTL + stale-while-revalidate |
| Logs | `$XDG_STATE_HOME/fbi/logs/fbi.log` | `tracing` + `tracing-appender` daily rotation, 7 days kept; `RUST_LOG` honored |
| GUI state | eframe storage | scope/installation, theme, window geometry, optional selection opt-in |
| Crash reports | `$XDG_STATE_HOME/fbi/crashes/` | panic payload + backtrace from custom panic hook |
| Settings | `$XDG_CONFIG_HOME/fbi/` | No invented migration from Python (Python persisted no settings); preserve exported selection files only |

All paths via the `directories` crate (no hand-rolled `$HOME` logic).

### 5.7 GUI design (egui/eframe + glow — locked)

| Concern | Decision | Rationale |
|---|---|---|
| Shell | `eframe` (features: `glow`, `x11`, `wayland`) | Single binary, small dependency tree, no runtime GUI deps |
| Renderer | `glow` (not `wgpu`) | Cuts dependency tree; X11 + Wayland both supported |
| Catalog list | `egui_extras::TableView` (virtualized) | 3k+ rows at full frame rate; **pagination retired** — documented parity exception (G1) |
| Themes | Light/dark toggle + `dark-light` autodetect | Parity with current behavior; manual override persisted |
| Dialogs | `rfd` native dialogs for save/load selection; confirmation modals in-app | Avoids in-GUI file picker complexity |
| Testing | `egui_kittest` headless interaction/snapshot tests | GUI tests run in CI without Xvfb |
| Panics | Custom panic hook → crash report file + error dialog | GUI must not vanish silently |
| Layout | Left sidebar (search, filters, scope/installation, actions) + table + detail panel + collapsible log; header bar (Install N, Update All, Refresh, Options, Help, status bar) | Parity with 0.7.0 sidebar redesign |

- **State:** application state independent of widgets; views render state and send intents to the operation coordinator; no Flatpak commands in view code.
- **Flows:** select → confirm → optional preflight review → install progress (live log, cancel, per-ref states only when authoritative) → summary (failed items, retry); installed rows show scope and full ref identity; uninstall routed by selected installation; update-all per selected installation.
- **Keyboard parity set:** Space (toggle focused rows), Ctrl+A (select page/visible), Ctrl+D (deselect all), Ctrl+F (search), F5 (refresh), Ctrl+Enter (install), F1 (help), Ctrl+K (shortcuts), Esc (clear filter).
- **Icons/resources:** embedded in binary (`include_bytes!`).
- **Empty/loading/offline/permission-error/partial-failure states** everywhere.
- **Log history bounded**; copy/save log actions.
- **Accessibility:** tracked risk (§14); keyboard-complete UI, AccessKit enabled; documented limitation where weaker than GTK/Tk; revisit as egui matures.
- **Text:** catalog/AppStream text rendered as plain text (no markup interpretation), length-capped.

### 5.8 Why subprocess-first

Rust libflatpak bindings exist but are community-maintained and add GObject/GLib surface and low-activity risk. Shelling out is reasonable; the weakness was how the Python app parsed, streamed and validated. Decision: subprocess-first with a hardened client; a time-boxed post-1.0 spike evaluates libflatpak or `zbus` against the Flatpak D-Bus transaction helper only if needed (e.g. real percentage progress).

---

## 6. Parity matrix (v0.7.0 GUI → 1.0)

| # | Feature | Python 0.7.0 | Rust 1.0 | Notes / ref |
|---|---|---|---|---|
| P01 | Catalog load/refresh (F5) | ✅ | ✅ | AppStream first, `remote-ls` fallback; cache |
| P02 | Search by ID/name/summary | ✅ | ✅ | Query capped 200 chars; debounced |
| P03 | Status filter (all/installed/not-installed/selected) | ✅ | ✅ | |
| P04 | Category filter + "select all in category" | ✅ prefix map | ✅ | Authoritative AppStream categories; `Other`/`Unknown` fallback |
| P05 | Multi-select with Install (N) count, Select page, Clear, Ctrl+D | ✅ | ✅ | |
| P06 | Batch install with confirmation | ✅ | ✅ | One `flatpak install` command (D-5); preceded by preflight |
| P07 | Install confirmation dialog | ✅ | ✅ | Shows exact list, installation scope, sizes |
| P08 | Live output log | ✅ (fake, R-05) | ✅ real streaming | < 200 ms latency |
| P09 | Per-app progress panel | ✅ heuristic | ✅ truthful | Per-ref states only when authoritative; never fake success |
| P10 | Installed Apps tab (user+system merged) | ✅ | ✅ | Scope-aware rows; full ref identity |
| P11 | Uninstall selected + confirmation | ✅ scope bug R-01 | ✅ | Routed by row installation; data preserved unless opted in |
| P12 | Update All + confirmation | ✅ | ✅ | Per selected installation |
| P13 | App detail panel | ✅ | ✅ | Plus preflight info when available |
| P14 | Save/Load selection (.txt + .json, validation) | ✅ | ✅ | Strict validation; skipped/rejected entries reported |
| P15 | Scope switch user/system, default user | ✅ | ✅ | Named installations modeled |
| P16 | Dark/light themes + system autodetect | ✅ | ✅ | Manual override persisted |
| P17 | Pagination (100/200/500 rows) | ✅ | ❌ replaced | Exception: virtualized scrolling table |
| P18 | Keyboard shortcuts (F1/F5/Ctrl+F/Ctrl+D/Ctrl+Enter/Ctrl+K/Esc/Space) | ✅ | ✅ | |
| P19 | Tooltips, empty states, search history (5) | ✅ | ✅ | |
| P20 | In-app help guide + About | ✅ | ✅ | Same content as 0.7.0 help guide |
| P21 | Python CLI `--list --search --scope` | ✅ | ❌ not ported | GUI-only rewrite (D-2) |
| P22 | Python CLI `--installed` | ✅ | ❌ not ported | GUI-only rewrite (D-2) |
| P23 | Python CLI `--install <ids>` | ✅ | ❌ not ported | GUI-only rewrite (D-2) |
| P24 | Python CLI `--version`, `--help-guide` | ✅ | ❌ not ported | GUI-only rewrite (D-2) |
| P25 | Error hints (remote missing, multiple installations, network, permission) | ✅ substring | ✅ typed | Parity cases ported 1:1; shown in GUI |
| P26 | No-args → GUI launch | ✅ | ✅ | Single GUI binary always opens the window |
| P27 | Desktop file + AppStream metainfo | ✅ | ✅ | Keep product App ID `io.github.flatpak-batch-installer` |
| P28 | `.deb` + AppImage artifacts | ✅ | ✅ | + tarball; `.rpm` + Arch follow post-1.0 |
| **New** | N01: install/update/uninstall cancellation | ❌ | ✅ | New |
| **New** | N02: catalog cache + warm start | ❌ | ✅ | D-4 |
| **New** | N03: crash reports + rotated logs | ❌ | ✅ | D-4 |
| **New** | N04: pre-install preflight + review modal | ❌ | ✅ | D-4, §7 |

---

## 7. Pre-install phase (preflight) — in 1.0 (GUI only)

Goal: **before any bytes are installed, show what will happen and block or warn on problems.**

### 7.1 Flow

```text
Selection ──► Resolve refs ──► Run checks ──► Preflight report ──► User confirms ──► Re-validate ──► Install
                                   │                 │                                    ▲
                                   └─ cached 60 s ───┘                       (TOCTOU guard: re-run cheap checks)
```

### 7.2 Checks

| Check | Method | Severity |
|---|---|---|
| `flatpak` present, version ≥ minimum | `flatpak --version` | **Blocker** |
| Remote configured for scope | `flatpak remotes --columns=name` | **Blocker** (offer one-click "add Flathub") |
| AppStream data present and age | mtime of appstream dir | Warning if stale (> 7 days); offer refresh |
| Network reachable to remote | HEAD/connect, short timeout | Warning (install will fail offline) |
| App exists in remote for this arch/branch | `flatpak remote-info` | **Blocker** per app |
| Already installed (either scope) | installed set | Skip / offer reinstall (per-app choice) |
| End-of-life / masked / unmaintained | `remote-info` metadata | Warning |
| Download + installed size per app | `remote-info` | Info |
| Missing runtimes/extensions and sizes | `remote-info` runtime + installed runtimes | Info, deduplicated across batch |
| Disk space: free vs. (installed + runtimes) × margin | `statvfs` on install path | **Blocker** if clearly insufficient, Warning if tight |
| Permissions summary | `remote-info --show-permissions` | Info; **Warning** on broad grants |
| System scope needs privilege | polkit availability / not root | Warning (explain prompt will appear) |

Verify flag availability on the oldest supported Flatpak version (`--show-permissions`, metadata fields) during Phase 0; degrade to "unknown" when unavailable.

### 7.3 Permission risk flags (warnings, not blockers)

`--filesystem=host`, `--filesystem=home`, `--device=all`, `--talk-name=org.freedesktop.Flatpak`, `--socket=session-bus`/`system-bus`, `--share=network` combined with broad filesystem, `--allow=devel`. Shown as per-app badges with plain-language tooltips. Configurable allow-list.

### 7.4 Report model

```rust
pub struct PreflightReport {
    pub installation: Installation,
    pub global: Vec<Finding>,            // flatpak, remote, disk, network
    pub apps: Vec<AppPreflight>,         // per-app findings + chosen action
    pub totals: Totals,                  // download bytes, installed bytes, runtimes to fetch
    pub generated_at: SystemTime,
}
pub enum Severity { Info, Warning, Blocker }
pub enum Action  { Install, Skip(Reason), Reinstall }
```

### 7.5 UI and rules

- Modal **Review** window: summary banner (counts, total download/installed size, free space), then table: app · size · runtime to fetch · permission badges · status icon · action dropdown.
- Blockers disable "Install" for affected apps (with *Exclude blocked apps* shortcut); global blockers disable entirely.
- "Copy report" / "Save as JSON".
- Preflight runs automatically before every install from the GUI; the confirmation step shows the report. There is no CLI flag (GUI-only app).
- Preflight is **read-only**; never changes system state except explicit user-approved "add remote" or "refresh appstream".
- Reports cached briefly (60 s); cheap checks (disk, installed set, remote present) re-run immediately before install.
- Parallelize `remote-info` calls with small concurrency limit; show progress per app; allow cancel.

---

## 8. Hardening checklist (enforced from Phase 1)

### A. Language and build
- [ ] `#![forbid(unsafe_code)]` in all first-party crates.
- [ ] `#![deny(clippy::unwrap_used, clippy::expect_used)]` in `fbi-core` / `fbi-flatpak`; `fbi-gui` may `expect` only with `// SAFETY-REVIEW:` comment.
- [ ] `rust-toolchain.toml`, documented MSRV, committed `Cargo.lock`, `--locked` builds in CI and release.
- [ ] `[workspace.lints]` with warnings-as-errors; no panic on user input (all external data → `Result`).
- [ ] Panic hook writes crash log and shows a dialog; no silent thread death.
- [ ] `clippy::indexing_slicing` denied in non-test code where practical.

### B. Input validation (the R-04 rule)
- [ ] `AppId` newtype required by all command builders; raw strings cannot compile through.
- [ ] Validation at every boundary: catalog ingestion, selection files, GUI rows, cache.
- [ ] Selection files: strict serde, size/entry/field caps, dedup, skipped/rejected-entry reporting (count non-string entries too), typed parse errors.
- [ ] Query strings capped (200 chars, parity).
- [ ] Batch cap: ≤ 1,000 AppIds per install command.
- [ ] No `sh -c` anywhere; CI grep/compile check asserts `Command::new` sites receive typed argv only.
- [ ] Remote names and installation identifiers validated/allow-listed.

### C. Process handling (the R-05 / R-03 rule)
- [ ] Explicit scope flag on every invocation (assert in debug builds).
- [ ] `LC_ALL=C.UTF-8` pinned for machine-readable calls; `--columns=...` explicit.
- [ ] Child stdin null; `--noninteractive --assumeyes`; prompt attempt → typed error, never hang.
- [ ] Own process group per child; TERM → grace → KILL ladder on cancel; process-group cleanup; no zombies.
- [ ] Bounded output buffer/ring; partial output preserved; streaming test asserts lines before exit.
- [ ] Timeouts only on bounded read ops; installs/updates cancelled by user.
- [ ] Exit-code taxonomy documented and tested (0/1/2/124/127/130).
- [ ] Never `sudo`; never `--delete-data` by default; no shell interpolation.

### D. File handling
- [ ] All writes atomic (tempfile + rename): selections, cache, logs.
- [ ] Cache schema-versioned and validated; corrupt cache ignored.
- [ ] Read size caps before parse; strict JSON shape/type checks.
- [ ] Paths only via `directories` (XDG-correct).

### E. Supply chain
- [ ] `Cargo.lock` committed; Dependabot for cargo + actions; Actions pinned by commit SHA; least-privilege `permissions:`.
- [ ] `cargo audit` fails CI on advisories; `cargo deny` enforces license allow-list (GPL-3.0-compatible), bans git/path deps, reviews ignored advisories individually.
- [ ] Minimal-dependency rule carried from AGENT.md: every new crate needs an issue with written justification (baseline §10).
- [ ] `cargo-auditable` on release builds; SBOM (CycloneDX) published.
- [ ] Release artifacts: SHA-256 checksums, signed/attested artifacts, build provenance.
- [ ] Reproducible-ish builds: `--locked`, pinned toolchain, `SOURCE_DATE_EPOCH`; verify bundled build tools by digest/signature.

### F. Release hardening
- [ ] `[profile.release]`: `lto = "fat"`, `codegen-units = 1`, `strip = "symbols"`, `panic = "unwind"` (GUI crash dialog).
- [ ] Version string embeds crate version + git hash.
- [ ] Artifacts are thin binary wrappers (no runtime bundles); AppImage built on oldest supported base.
- [ ] `desktop-file-validate`, `appstreamcli validate` in CI.

### G. Runtime observability and resilience
- [ ] `tracing` spans per engine operation; daily-rotated file log (7 days) + `RUST_LOG` env filter.
- [ ] Panic hook: crash file in `$XDG_STATE_HOME/fbi/crashes/` + user-facing dialog.
- [ ] No secrets leak: external data is Flatpak output, logged to user-local files only.
- [ ] Single-instance lock for mutating operations.

### H. Testing as hardening
- [ ] Unit: AppId, filters, error matcher, selection serde — Python cases ported 1:1.
- [ ] Golden files: real `flatpak` output variants per supported Flatpak version.
- [ ] Property: selection round-trip + legacy/versioned JSON read, AppId invariants, filter/paginate invariants.
- [ ] Integration: `fake-flatpak` fixture executable (canned / slow-emitter / error / interactive-prompt / flood modes) driven by integration tests; streaming timing test; cancel test.
- [ ] GUI: `egui_kittest` headless interaction + snapshot tests — main flows: select → preflight/confirm → install → summary; destructive ops gated behind confirmation; cancel from UI; installed tab uninstall routing.
- [ ] Fuzz: catalog parser, AppStream parser, selection loader (`cargo-fuzz`, scheduled smoke run).
- [ ] Manual release checklist: system-scope auth, cancel, duplicate IDs across scopes, missing Flathub remote, no network, close during active transaction, Wayland + X11, HiDPI, keyboard-only, IME/compose input, screen-reader smoke test.

---

## 9. Testing strategy

| Layer | Tooling | Covers |
|---|---|---|
| Unit | `cargo test`, `proptest` | types, parsers, filters, selection I/O, preflight rules, typed errors |
| Event/engine | `MockBackend` with scripted timing | streaming latency, cancel, per-ref outcomes, stale `OperationId` events |
| Fixture/golden | `fake-flatpak` + `insta` snapshots | parsed `flatpak` output, error hints |
| GUI | `egui_kittest` headless interaction + screenshot snapshots | select → preflight/confirm → install → summary; installed uninstall; cancel; selection load errors |
| Integration | CI job with real `flatpak` + local repo (optional/nightly) | real install/uninstall/update in `--user` |
| Fuzz | `cargo-fuzz` (nightly, scheduled) | catalog, AppStream, selection parsers |
| Manual | per-release checklist | Wayland + X11, HiDPI, keyboard-only, IME, accessibility |

Known egui trade-offs to test explicitly: non-native look, IME/compose input, text rendering at fractional scale, screen-reader support (AccessKit is less mature than GTK/Qt). Track accessibility as a risk, not a checkbox.

---

## 10. Dependencies and tooling baseline

### 10.1 Runtime dependencies (baseline — additions need an issue per rule E)

| Crate | Purpose | Why this one |
|---|---|---|
| `eframe` (features: `glow`, `x11`, `wayland`) | GUI shell (the single binary) | Self-contained, small tree, no runtime GUI deps |
| `egui`, `egui_extras` | Widgets + virtualized `TableView` | 3k-row table at full frame rate |
| `rfd` | Native save/open dialogs | Small, pure-Rust, XDG-fitting |
| `dark-light` | System theme autodetect | Parity with current auto-dark behavior |
| `serde`, `serde_json` | Selection/cache files | Strict typed schemas |
| `tokio` (rt-multi-thread, process, io-util, time, sync, macros) | Engine runtime | Streaming + select-based cancellation |
| `tokio-util` | `CancellationToken` | Cooperative cancel with grace ladder |
| `thiserror` / `anyhow` | Lib errors / binary top-level | Typed `FlatpakError` |
| `tracing`, `tracing-subscriber`, `tracing-appender` | Logging | Spans, env-filter, rotation |
| `directories` | XDG paths | Correct cache/config/state dirs |
| `tempfile` | Atomic writes + fixtures | Standard, tiny |
| `nix` (features: `signal`) | TERM→KILL process-group ladder | Safe wrapper over `killpg` |

Deliberate omissions: `regex` (hand-written AppId validator), `wgpu` (glow renderer), `rusqlite` (JSON cache suffices), `clap`/CLI crates (no CLI), `gtk4`/`libadwaita` (egui chosen), `libflatpak` bindings (subprocess-first).

### 10.2 Dev/test dependencies

`proptest` · `egui_kittest` · `insta` · `fbi-test-support` (fake-flatpak fixture, golden files); CI tools: `cargo-audit`, `cargo-deny`, `cargo-machete`, `cargo-fuzz`.

### 10.3 Python → Rust module map

| Python (LOC) | Rust target | Notes |
|---|---|---|
| `models.py` (26) | `fbi-core::models` | `App` → `AppEntry`; + `InstalledRef`; `AppId` newtype |
| `config.py` (41) | `fbi-core::config` | Typed `Config`; palette constants die with Tk |
| `catalog.py` (184) | `fbi-core::filters` + `fbi-flatpak::parser` + `fbi-core::selection` | Pure filtering in core; line parsing next to engine; selection I/O with caps/atomic writes |
| `flatpak.py` (244) | `fbi-flatpak::client` + `errors` | Typed `FlatpakError`; typed command builders |
| `installer.py` (54) | `fbi-flatpak::stream` | Real streaming engine + supervisor |
| `app.py` (97) | `fbi-gui` entry | Single GUI binary; CLI not ported |
| `ui.py` (1,570) | `fbi-gui::views::{catalog, installed, log, dialogs, help}` | Small modules; UI-thread-only state |
| `theme.py` (172) | `fbi-gui::theme` | egui style sets + autodetect; ttkbootstrap gone |
| `helptext.py` (109) | `fbi-gui::views::help` | Same content, in-app only |
| `resources.py` (42) | `include_bytes!` | Icons embedded; no runtime path resolution |
| launcher scripts (31) | not ported | Single GUI binary |

---

## 11. Phased implementation plan

Prerequisite before Phase 0: finish the Python application in this repository and publish its final release with a pointer to the Rust rewrite. Then create the new Rust repository and copy this roadmap into it.

Conventions: each phase ends with `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --locked`, `cargo audit`, `cargo deny check` green on CI. Estimates assume one developer, part-time. No new feature without an issue; no new crate without written justification.

### Phase 0 — Spikes, spec and fixtures (≈ 1 week)
- Freeze the parity matrix (§6) and findings (§3) as issues in the new repository.
- **Spike A — progress output:** `flatpak install` behavior when stdout is a pipe vs pty; decide whether `CliBackend` needs a pty (`portable-pty`/`pty-process`) for incremental progress or relies on batch output. Note: per-app progress is not promised when the stream is not structured.
- **Spike B — AppStream:** locate/parse local AppStream data (`appstream.xml.gz`) for names, summaries, categories, icons; compare with `remote-ls`.
- **Spike C — preflight data:** confirm `remote-info` fields (sizes, runtime, permissions, EOL) on the minimum supported Flatpak version (target oldest on Debian 12 / Ubuntu 22.04).
- **Spike D — egui validation:** virtualized table (~3,000 rows) + live filter + streaming log in egui/eframe (glow) on a low-end machine; check Wayland + X11, HiDPI, IME/compose, keyboard-only, AccessKit smoke. (Toolkit is locked; this validates the choice and finds problems early.)
- Capture fixtures from real systems (user/system scopes, failures, no network, missing remote, prompt mode); commit corpus.
- Define installed-row identity (`Installation` + full ref); decide uninstall data-removal default (preserve data); define cancellation and window-close semantics; preserve product name, GPL-3.0-or-later, desktop App ID `io.github.flatpak-batch-installer`, icon assets, selection compatibility.
- **Exit:** written decisions for spikes A–D; fixture corpus committed; threat model draft; feature checklist per §6.

### Phase 1 — New repository bootstrap and domain core (≈ 2 weeks)
- New repository scaffold: workspace + `fbi-test-support`, `rust-toolchain.toml`, `deny.toml`, CI (fmt/clippy/test/audit/deny), `README.md` + `AGENT.md`, LICENSE (GPL-3.0-or-later).
- `fbi-core`: `AppId`, `Scope`, `Installation`, `RemoteName`, `Arch`, `Branch`, `AppEntry`, `InstalledRef`, query filters, pagination/view helper, `FlatpakError`, selection serde with caps (read both JSON formats, write legacy array per D-7), atomic writes.
- Property tests (AppId invariants, selection round-trip incl. both formats, filter/dedup/pagination invariants); port Python tests 1:1 where applicable.
- **Exit:** AppId rejects `--assumeyes`, `; rm -rf ~`, `""`, 300-char strings, leading `-`, whitespace/control chars; accepts `org.gimp.GIMP`, `io.github.flatpak-batch-installer`; reverse-DNS advisory warnings tested; `forbid(unsafe_code)` compiles; clippy `unwrap_used` denied in lib crates; CI green; domain/selection tests run without GUI or Flatpak.

### Phase 2 — Read paths, error taxonomy, catalog cache, fixtures (≈ 2 weeks)
- `FlatpakClient`: catalog, installed, installed-details; argv builders from typed values; `LC_ALL=C.UTF-8` pinning; `--` before positional args.
- `FlatpakError` enum (exe-missing, remote-not-found, multiple-installations, network, permission, empty-catalog, timeout, parse) with parity hints; all substring matching isolated in one adapter.
- Catalog parsing: AppStream categories or fallback to `Other`; catalog cache (schema-versioned, TTL, stale-while-revalidate, corrupt-cache recovery).
- `fbi-test-support`: `fake-flatpak` executable (canned / slow-emitter / error / interactive-prompt modes); golden files from real `flatpak` output variants (rich/sparse/error).
- **Exit:** Python `DiagnoseTest` cases ported 1:1; parser passes all goldens; fake-flatpak integration tests green; prompt mode fails fast with typed error; backend tests assert exact argv arrays and scope; cache hit avoids `remote-ls` (SC-7 path).

### Phase 3 — Operation engine: streaming, cancellation, scope-aware ops (≈ 2 weeks)
- Streaming runner: `tokio::process` + readers, `\n`/`\r` chunks → `EngineEvent::Line`; bounded channel/ring buffer.
- Process-group spawn (`process_group(0)`) + `CancellationToken` + TERM→KILL ladder (5 s grace); internal exit taxonomy incl. 124/127/130.
- Per-installation serialization queue; operation state machine + `OperationId`; stale-event rejection.
- Install/uninstall/update builders from typed requests; explicit scope on every call; uninstall routed by exact `InstalledRef` (installation + ID + arch + branch); no `--delete-data` default.
- Batch install (single command, D-5); per-ref state model (Queued → Running → Done/Failed/Cancelled) driven only by authoritative stream parsing; batch summary/result model.
- **Exit:** slow-emitter fixture delivers events before exit (SC-6); cancel test: process group dead < 2 s, no zombies/flatpak processes left, exit 130; R-01, R-03, R-05, R-09 regression tests green against `MockBackend` and fake-flatpak; 500-ID batch builds expected command with dedup/order preserved.

### Phase 4 — Pre-install preflight (≈ 2 weeks; in 1.0 per D-4)
- `RemoteInfo` parsing; runtime/extension resolution and dedup; size totals; check suite (§7.2); permission risk flags (§7.3); `PreflightReport`; re-validation before install; 60 s report cache; JSON report save/copy.
- Headless test coverage: each check has a unit test with fixtures; report snapshot tests; works with partial data ("unknown" handled).
- **Exit:** all checks tested against fixtures; preflight is read-only; blocked apps cannot be installed; report model ready for GUI review modal (wired in Phase 6).

### Phase 5 — GUI foundation (egui/eframe) (≈ 2 weeks)
- App shell: layout per §5.7; virtualized catalog table (checkbox, name, summary, status); search; status/category filters; scope/installation selector; selection counter; detail panel (R-08 behavior fixed).
- Application state independent of widgets; event channel from engine; repaint on event; UI thread only mutator (R-02).
- Theme light/dark + autodetect (persisted); keyboard set 1 (Space, Ctrl+D, Ctrl+F, F5); string table; panic hook v1 (crash file + dialog); `egui_kittest` smoke tests.
- **Exit:** 3,000-row fixture scrolls smoothly (≥ 60 fps target); theme toggle persists; kittest interaction tests green headless in CI; all UI strings resolvable through string table.

### Phase 6 — GUI operations and full parity (≈ 2 weeks)
- Install confirmation dialog (reviewable list with installation scope + sizes); preflight review modal wired in (§7.5); batch install wired to engine events; live log panel; progress view with Cancel; summary with failed items/retry.
- Installed tab with scope column and full ref info; uninstall routed by selected rows with confirmation (R-01); Update All with confirmation (explicit installation).
- Save/Load selection via native dialogs (txt/json, validation, skipped-count and malformed-file error reporting — R-07); keyboard set 2 (Ctrl+Enter, F1 help, Ctrl+K shortcuts, Esc); tooltips; empty/offline/permission-error/partial-failure states; search history; help/about.
- **Exit:** `egui_kittest` end-to-end tests drive UI against fake-flatpak and assert engine events + final state; every destructive op proven gated behind confirmation; Cancel from UI meets SC-4; parity checklist rows P01–P28 signed off or exceptions documented.

### Phase 7 — Hardening gate, packaging, release candidate (≈ 2 weeks)
- Complete §8 checklist; run fuzzers for sustained period and fix findings; panic hook final; log rotation final; deny policy finalized; release profile (LTO, codegen-units=1, strip, `--locked`).
- Threat-model note in `SECURITY.md` (untrusted: selection files, catalog text, `flatpak` stderr).
- Packaging: `.deb` (cargo-deb; depends on `flatpak` + GL/Wayland/xkbcommon runtime libs; desktop file, metainfo, man, icons), AppImage (linuxdeploy wraps the binary; build on oldest supported base), `.tar.xz` + install script + checksums. Validate `desktop-file-validate`, `appstreamcli validate` in CI. `.rpm` and Arch `PKGBUILD` start here if time permits, otherwise post-1.0.
- Release workflow: per-target builds (x86_64, aarch64), checksums, signatures, provenance, SBOM, GitHub Release; pin Actions by SHA; build on oldest supported distro base.
- **Exit:** no open high-severity findings; audit + deny clean; 1 h local fuzz clean; packages install/launch/upgrade/uninstall on declared distro matrix (Debian 12, Ubuntu 22.04/24.04, Fedora current if rpm ready, Arch if package ready); **v1.0.0-rc.1**.

### Phase 8 — Parity sign-off, release and migration (≈ 2 weeks)
- Parity checklist full sign-off with documented exceptions (pagination-virtual-scroll; Python CLI not ported).
- Side-by-side QA of Python 0.7 GUI vs Rust 1.0 GUI on same fixtures/VMs; test manual scenarios (scope correctness, process termination, catalog parsing, Wayland/X11, packaging, preflight, selection compatibility).
- Publish Rust beta/rc prereleases earlier if useful; collect bug reports.
- Publish **v1.0.0** with artifacts and rollback notes.
- Archive this Python repository (keep tags, final Python release and source in history); add notice on the old repo pointing to the new one.
- Retro + backlog grooming.
- **Exit:** SC-1..SC-7 met; 1.0.0 published; no unresolved P1; old repo archived with pointer; legacy notice live.

**Rough total:** ~17 weeks part-time after the new repository starts (16 weeks + preflight phase); Phase 0 spikes and GUI phases are the main variance.

### Post-1.0 backlog

- libflatpak / `zbus` D-Bus transaction backend spike (real percentage progress, structured events).
- `.rpm` and Arch packages, openSUSE, arm packages.
- Shareable "profiles" (selection + remotes + scope) and resume of interrupted batches.
- Update notifications, remote management, i18n (Fluent), AccessKit/accessibility improvements.
- Data-driven categories if not done in 1.0; self-Flatpak manifest only after a separate host-integration design/security review.

### Suggested first tickets

1. `CORE-001` New repository workspace skeleton, toolchain pin, baseline CI.
2. `CORE-002` `AppId`, `RemoteName`, `Installation`, selection parser + caps + both JSON read formats.
3. `FLATPAK-001` Typed Flatpak command builders.
4. `FLATPAK-002` Supervised runner: bounded streaming, timeout/cancel, process-group TERM→KILL.
5. `FLATPAK-003` Installed-ref parser + scope-aware list/uninstall.
6. `QA-001` fake-flatpak executable + parity fixtures + failure matrix.
7. `PREFLIGHT-001` `RemoteInfo` parsing, check suite, report model.
8. `UI-001` egui/eframe shell, application state, event channel.
9. `UI-002` Catalog and installed-app views.
10. `UI-003` Operations, confirmation, preflight modal, output, cancellation.
11. `DIST-001` Debian + AppImage packaging + staged install tests.
12. `REL-001` rc/beta, parity sign-off, 1.0.0 and old-repo archive.

---

## 12. Packaging and distribution

Recommended order:

1. **Native packages first:** `.deb` (cargo-deb; Depends: `flatpak`, GL/Wayland/xkbcommon runtime libs), then `.rpm` and Arch `PKGBUILD`/AUR. Arch-specific packages (`amd64`/`arm64`).
2. **AppImage for 1.0:** linuxdeploy wraps the binary; bundle required runtime libs, intentionally use host `flatpak`; build on oldest supported base (Ubuntu 22.04); verify bundle on current systems.
3. **Tarball for 1.0:** `.tar.xz` + `install.sh` + checksums; document runtime libs.
4. **Cargo/source build** for contributors and distro packagers.
5. **Flatpak package:** only after deliberate host-integration design; do not ship a Flatpak build that cannot perform its primary function.

Always ship: desktop entry (identity `io.github.flatpak-batch-installer.desktop`), hicolor icons (16–512 px), man page, AppStream metainfo, CHANGELOG, migration note. Cross-compile `aarch64` via `cross` or native runners. Document that the app manages host Flatpaks and should not itself be installed as a Flatpak.

---

## 13. CI and verification commands

Run on every PR:

```bash
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo test --locked --all-targets
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo audit
cargo deny check
cargo machete
```

Plus:
- Linux build matrix on oldest supported distro base and current distro.
- GUI tests with `egui_kittest` headless (and at least one real Wayland session smoke test before releases).
- Fake-Flatpak process tests; no CI test modifies the runner's Flatpak installation.
- Packaging validation and staged-install smoke tests (deb, AppImage; rpm/Arch when added).
- Release artifact checksums, signature/attestation verification, SBOM publication.
- CodeQL with Rust analysis enabled and least-privilege workflow permissions.
- Dependency update automation with human review for GUI, process and security-sensitive crates.

After Phase 7 gate additions:

```bash
cargo fuzz run parse_catalog -- -max_total_time=60   # CI smoke
cargo install cargo-auditable && cargo auditable build --release
```

A green pipeline is necessary but not sufficient. Before each release run the manual checklist: system-scope authentication, install/uninstall cancellation, duplicate app IDs across scopes, missing Flathub remote, no network, app close during active transaction, preflight with blocked app, Wayland+X11, HiDPI, keyboard-only, IME.

---

## 14. Risk register

| ID | Risk | L | I | Mitigation | Trigger to re-plan |
|---|---|---|---|---|---|
| R-01 | libflatpak/zbus needed for real progress % | Low | Medium | Subprocess-first; percentage progress not promised for 1.0; post-1.0 spike | Per-ref states insufficient for UX |
| R-02 | Flatpak CLI output drift across versions | Medium | High | Golden tests per Flatpak version; tolerant parser (`--columns`, pinned locale); unknown shape → loud typed error + raw fallback | Any golden failure in CI |
| R-03 | egui table UX regression vs Tkinter | Medium | Medium | Phase 0 and Phase 5 spike on `TableView` interaction; kittest interaction tests; parity checklist gate | Table fails smoothness or keyboard parity |
| R-04 | GUI scope creep | High | Medium | Parity checklist frozen; new ideas → post-1.0 issues | Any PR adding non-checklist feature before final |
| R-05 | Single-maintainer schedule slip | Medium | Medium | Engine and core independently testable; phases independently shippable; later phases stretch without rework | Two consecutive phases miss acceptance |
| R-06 | Cancellation correctness: zombies, stale Flatpak locks after KILL | Medium | High | TERM-first ladder (Flatpak rolls back on TERM); KILL after 5 s; tests assert no zombies; document Flatpak stale-lock recovery | Any flaky cancel test |
| R-07 | Static musl GUI impractical (X11/Wayland dlopen) | High | Low | glibc-dynamic GUI + AppImage; do not chase fully static GUI | — |
| R-08 | Dependency tree growth (supply chain) | Medium | Medium | glow renderer, minimal-dep rule, deny bans, machete, auditable | deny/audit failure or dep growth > baseline + 3 |
| R-09 | Accessibility weaker than Tk's basic a11y (egui) | High | Low | Keyboard-first parity set; AccessKit; documented limitation; revisit as egui matures | User reports |
| R-10 | Selection-file corruption / schema drift | Low | Medium | Dual read (array + versioned), strict serde + caps + atomic writes + round-trip property tests | Round-trip failure |
| R-11 | Packaging app as Flatpak itself | Medium | Low | Post-1.0 stretch only; portal constraints documented | — |
| R-12 | CI snapshot flakiness under software rendering | Medium | Low | Pin software-render env; screenshot diff budget; quarantine flaky tests same day | > 2 flaky CI runs per phase |
| R-13 | egui IME/non-Latin input issues | Medium | Medium | Phase 0 spike; test IME/compose; document limitation | User reports / spike failure |
| R-14 | `remote-info` field availability on old Flatpak (preflight) | Medium | Medium | Version-gated checks; "unknown" state; minimum version documented from Spike C | Old target distro lacks fields |
| R-15 | AppImage GL/driver issues on some systems | Medium | Medium | glow with clear error; document CLI-free troubleshooting; test on target distros | User reports |
| R-16 | New repository splits history/issues/CI | Medium | Low | Copy ROADMAP + AGENT.md + fixtures; README links to old repo; archive old repo with notice at 1.0 | — |

---

## 15. Migration, versioning, deprecation, rollback

1. **This repository (Python):** finish the Python app first; fix docs mismatches (R-15) and README nits (R-21) in the final Python release; add a pointer to the new Rust repository. Keep tags and final release available.
2. **New repository (Rust):** `ROADMAP.md` + `AGENT.md` copied at creation; crates start at `0.1.0` (internal), user-facing artifacts `1.0.0-rc.1` then `1.0.0`; single GUI binary.
3. **Cutover/archive:** after Rust `1.0.0` ships, archive this repository with a README notice pointing to the new repository. No parallel maintenance mode is planned; the final Python release remains as rollback.
4. **Rollback:** if the Rust GUI is not ready at RC, delay the release; the Python final release and this archived repository remain installable.
5. **Compatibility:** exported `.txt` and legacy `.json` selection files remain readable by Rust 1.0, and Rust writes legacy-compatible `.json`.

---

## 16. Remaining open defaults (confirm or override)

All owner questions were answered (see §0). These defaults remain and can be changed without re-planning:

| # | Decision | Current value | Alternative |
|---|---|---|---|
| O-1 | Crate split | Workspace: `fbi-core`, `fbi-flatpak`, `fbi-gui`, `fbi-test-support` | Single Rust package with same modules |
| O-2 | Timeout policy | Hard timeouts on read ops only (catalog 180 s, list 60 s); installs cancel-only | Idle timeout with warning/auto-kill |
| O-3 | Per-ref progress | Per-ref states only from authoritative output; otherwise "In progress"; batch summary authoritative | Batch-only progress bar |
| O-4 | Plan format | Phases 0–8 with week estimates | 2-week sprint numbering |
| O-5 | New repository name | e.g. `flatpak-batch-installer-rs` or reuse after archiving | Owner choice |

**First review point:** after Phase 3 (≈ week 7) re-check R-01/R-03/R-05/R-09 against streaming/cancel acceptance tests and re-baseline the risk register. Next review after Phase 6 (GUI parity).

---

## 17. External technical references

- egui/eframe: <https://github.com/emilk/egui/tree/main/crates/eframe>
- egui_kittest: <https://github.com/emilk/egui/tree/main/crates/egui_kittest>
- Flatpak command reference (scope flags, `--delete-data`): <https://docs.flatpak.org/en/latest/flatpak-command-reference.html>
- RustSec tooling (`cargo-audit`, `cargo-deny`): <https://rustsec.org/>
- Existing distribution guide: `docs/DISTRIBUTION.md`
