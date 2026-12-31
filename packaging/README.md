# Packaging assets

Shared packaging inputs for the Rust GUI binary (`flatpak-batch-installer`):

- `desktop/io.github.flatpak-batch-installer.desktop`
- `metainfo/io.github.flatpak-batch-installer.metainfo.xml`
- `icons/io.github.flatpak-batch-installer.png`
- `debian/flatpak-batch-installer.1` (GUI-only man page)

Runtime requirements on target systems: the host `flatpak` command, an X11 or
Wayland session, and OpenGL/EGL plus xkbcommon libraries. The app manages host
Flatpaks and must not be installed as a Flatpak itself.

Release binaries are built on Ubuntu 24.04 (glibc 2.39). The `.deb` declares
`libc6 (>= 2.39)`. The AppImage bundles non-glibc libraries but still uses the
build host's glibc, so it needs glibc 2.39 or newer; it is not universal on
older distributions.

Release artifacts: `.deb`, AppImage, `.tar.xz`, `.rpm` and Arch
`.pkg.tar.zst` with checksums, build provenance attestations (GitHub artifact
attestations) and a CycloneDX SBOM from `sbom/generate-sbom.py`. The SBOM
excludes dev-only dependencies.

To check a downloaded file against its checksum and provenance:

```bash
sha256sum -c SHA256SUMS
git clone https://github.com/ell-shad/flatpak-batch-installer-rs
cd flatpak-batch-installer-rs
git verify-tag vX.Y.Z
gh attestation verify /path/to/file --repo ell-shad/flatpak-batch-installer-rs
```

Build scripts:

```bash
bash packaging/debian/build-deb.sh
bash packaging/appimage/build-appimage.sh
bash packaging/tarball/build-tarball.sh
bash packaging/rpm/build-rpm.sh      # needs rpmbuild
bash packaging/arch/build-arch.sh    # needs tar and zstd
python3 packaging/sbom/generate-sbom.py packaging/build/sbom.cdx.json
```
