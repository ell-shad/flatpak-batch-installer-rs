# Packaging assets

Shared packaging inputs for the Rust GUI binary (`flatpak-batch-installer`):

- `desktop/io.github.flatpak-batch-installer.desktop`
- `metainfo/io.github.flatpak-batch-installer.metainfo.xml`
- `icons/io.github.flatpak-batch-installer.png`
- `debian/flatpak-batch-installer.1` (GUI-only man page)

Runtime requirements on target systems: the host `flatpak` command, an X11 or
Wayland session, and OpenGL/EGL plus xkbcommon libraries. The app manages host
Flatpaks and must not be installed as a Flatpak itself.

Planned 1.0 artifacts (roadmap Phase 7): `.deb`, AppImage and `.tar.xz` with
checksums. `.rpm` and Arch packages follow after 1.0.
