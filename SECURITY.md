# Security notes and threat model

Flatpak Batch Installer is a local GUI front end for the host `flatpak`
command. It runs as the desktop user and never runs `sudo`. System-scope
operations may ask for an administrator password through Flatpak's normal
polkit prompt.

## Untrusted inputs

- Catalog rows from `flatpak remote-ls` and installed rows from
  `flatpak list`.
- `flatpak remote-info` metadata, permissions and sizes.
- `flatpak` stdout/stderr lines (rendered as plain text, never executed).
- Selection files (`.txt`, `.json`) chosen by the user. JSON files use
  schema 2 (`{remote, id}` entries); legacy list and schema 1 files still load.
- `.flatpakrepo` and `.flatpakref` files chosen by the user, capped at 256 KiB.
- Catalog cache files in `$XDG_CACHE_HOME/fbi/catalog-<scope>-<remote>.json`
  (and `catalog-<scope>-all.json` for all remotes).
- GitHub release API JSON used by the app update check.

All of these pass through typed constructors (`AppId`, `RemoteName`,
`Installation`) or strict size/shape checks. Catalog text is rendered as plain
text and length-capped.

## Command execution

- Only `fbi-flatpak` spawns `flatpak`. Commands are argument vectors built from
  typed values; no shell is used.
- Every command carries an explicit scope flag (`--user`, `--system` or
  `--installation <name>`). Positional arguments follow `--`.
- Install/uninstall/update pass `--assumeyes`; user scope also passes
  `--noninteractive`. System and named scopes omit `--noninteractive` so polkit
  can show a password dialog. Child stdin is null. `--delete-data` is never
  passed.
- Remote repair never deletes the remote first. For a built-in remote whose
  configured name and URL match a built-in entry, it downloads the
  `.flatpakrepo` over HTTPS and runs `remote-modify --url --gpg-import` on a
  temporary key file. Other remotes are left unchanged.
- Child processes run in their own process group. Cancellation sends SIGTERM,
  waits 5 seconds, then sends SIGKILL to the group.

## Network and updates

All app HTTP traffic uses one `ureq` client: HTTPS only, at most 3 redirects
(each target is re-checked and must stay HTTPS), a global timeout, a response
body limit and a fixed user agent. It honours the standard environment proxy
variables. Loopback, private and link-local addresses are refused, including
after redirects.

- The app's update check sends one HTTPS GET request to the GitHub releases API
  for `ell-shad/flatpak-batch-installer-rs` with a 10-second timeout.
- It only reads the latest release tag and URL. It does not download, execute
  or self-install updates. Opening the release page, website links or
  screenshot links asks first and shows the full URL; opening uses the
  desktop's default browser.
- The update check can be disabled in Options.
- Screenshot downloads are off by default. Turn on "Load images from the
  internet in the screenshot viewer" in Options to enable them. The app shows
  the host and asks before the first download from a host other than the
  selected remote's host. Downloads are HTTPS only and capped at 12 MiB; images
  are decoded on a worker thread with size limits and downscaled.
- Preflight does not probe the network. It reports the real `remote-info`
  failures for the selected remote.
- Remote repair may download the built-in Flathub `.flatpakrepo` over HTTPS.
- Adding a remote from a raw repository URL requires a local GPG key file
  imported with `--gpg-import`; the app never passes `--no-gpg-verify`. A newly
  added remote is verified with a `remote-ls` read and rolled back (removed) if
  that check fails. Opening a `.flatpakref` shows its app ID, repository URL,
  runtime repo and GPG key SHA-256 before it is added to the selection.
- Adding a remote over plain `http://` is allowed only with an explicit warning
  dialog: a `.flatpakrepo` or metadata fetched over HTTP lets an attacker on the
  network supply the signing key. Remote URLs with user information
  (`user:password@host`) are rejected.
- Child processes are killed as a process group after the leader exits, and
  closing the window during an operation asks before cancelling and quitting.

## Reporting a problem

Open a private security advisory in the GitHub repository, or contact the
maintainer listed in the repository profile. Do not include secrets in public
issues.
