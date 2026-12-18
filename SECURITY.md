# Security notes and threat model

Flatpak Batch Installer is a local GUI front end for the host `flatpak`
command. It runs as the desktop user and never runs `sudo`. System-scope
operations rely on Flatpak's normal polkit prompt.

## Untrusted inputs

- Catalog rows from `flatpak remote-ls` and installed rows from
  `flatpak list`.
- `flatpak remote-info` metadata, permissions and sizes.
- `flatpak` stdout/stderr lines (rendered as plain text, never executed).
- Selection files (`.txt`, `.json`) chosen by the user.
- Catalog cache file in `$XDG_CACHE_HOME/fbi/catalog.json`.
- GitHub release API JSON used by the app update check.

All of these pass through typed constructors (`AppId`, `RemoteName`,
`Installation`) or strict size/shape checks. Catalog text is rendered as plain
text and length-capped.

## Command execution

- Only `fbi-flatpak` spawns `flatpak`. Commands are argument vectors built from
  typed values; no shell is used.
- Every command carries an explicit scope flag (`--user`, `--system` or
  `--installation <name>`). Positional arguments follow `--`.
- Install/uninstall/update pass `--noninteractive --assumeyes`; child stdin is
  null. `--delete-data` is never passed.
- Child processes run in their own process group. Cancellation sends SIGTERM,
  waits 5 seconds, then sends SIGKILL to the group.

## Network and updates

- The app's update check sends one HTTPS GET request to the GitHub releases API
  for `ell-shad/flatpak-batch-installer-rs` with a 10-second timeout.
- It only reads the latest release tag and URL. It does not download, execute
  or self-install updates. Opening the release page uses the desktop's default
  browser after a user click.
- The update check can be disabled in Options.

## Reporting a problem

Open a private security advisory in the GitHub repository, or contact the
maintainer listed in the repository profile. Do not include secrets in public
issues.
