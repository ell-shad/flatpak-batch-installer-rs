# Packaging assets

Shared packaging inputs for the Rust GUI binary (`flatpak-batch-installer`):

- `desktop/io.github.flatpak-batch-installer.desktop`
- `metainfo/io.github.flatpak-batch-installer.metainfo.xml`
- `icons/io.github.flatpak-batch-installer.png`
- `debian/flatpak-batch-installer.1` (GUI-only man page)

Runtime requirements on target systems: the host `flatpak` command, an X11 or
Wayland session, and OpenGL/EGL plus xkbcommon libraries. The app manages host
Flatpaks and must not be installed as a Flatpak itself.

Release artifacts: `.deb`, AppImage, `.tar.xz`, `.rpm` and Arch
`.pkg.tar.zst` with checksums, plus a CycloneDX SBOM from
`sbom/generate-sbom.py`.

Build scripts:

```bash
bash packaging/debian/build-deb.sh
bash packaging/appimage/build-appimage.sh
bash packaging/tarball/build-tarball.sh
bash packaging/rpm/build-rpm.sh      # needs rpmbuild
bash packaging/arch/build-arch.sh    # needs tar and zstd
python3 packaging/sbom/generate-sbom.py packaging/build/sbom.cdx.json
```
