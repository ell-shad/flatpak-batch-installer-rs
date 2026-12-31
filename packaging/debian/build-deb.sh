#!/usr/bin/env bash
# Build a .deb for the Rust GUI binary. Requires dpkg-deb and a built binary.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -n 1)}"
ARCH="${ARCH:-$(dpkg --print-architecture)}"
BIN="${BIN:-$ROOT/target/release/flatpak-batch-installer}"
OUT="${OUT:-$ROOT/packaging/build}"

if [ ! -x "$BIN" ]; then
    echo "error: binary not found at $BIN (build with: cargo build --release --locked)" >&2
    exit 1
fi
if [ -z "$VERSION" ]; then
    echo "error: could not determine version" >&2
    exit 1
fi

PKG="$OUT/deb/flatpak-batch-installer_${VERSION}_${ARCH}"
rm -rf "$PKG"
mkdir -p "$PKG/DEBIAN"
install -Dm755 "$BIN" "$PKG/usr/bin/flatpak-batch-installer"
install -Dm644 "$ROOT/packaging/desktop/io.github.flatpak-batch-installer.desktop" \
    "$PKG/usr/share/applications/io.github.flatpak-batch-installer.desktop"
install -Dm644 "$ROOT/packaging/metainfo/io.github.flatpak-batch-installer.metainfo.xml" \
    "$PKG/usr/share/metainfo/io.github.flatpak-batch-installer.metainfo.xml"
install -Dm644 "$ROOT/packaging/icons/io.github.flatpak-batch-installer.png" \
    "$PKG/usr/share/icons/hicolor/512x512/apps/io.github.flatpak-batch-installer.png"
mkdir -p "$PKG/usr/share/man/man1"
sed "s/@VERSION@/${VERSION}/g" "$ROOT/packaging/debian/flatpak-batch-installer.1" \
    > "$PKG/usr/share/man/man1/flatpak-batch-installer.1"
chmod 644 "$PKG/usr/share/man/man1/flatpak-batch-installer.1"
install -Dm644 "$ROOT/LICENSE" "$PKG/usr/share/doc/flatpak-batch-installer/copyright"

cat > "$PKG/DEBIAN/control" <<EOF
Package: flatpak-batch-installer
Version: ${VERSION}
Section: utils
Priority: optional
Architecture: ${ARCH}
Maintainer: Elshad Guliyev <19703043+ell-shad@users.noreply.github.com>
Installed-Size: $(du -sk "$PKG/usr" | cut -f1)
Depends: flatpak, libc6 (>= 2.39), libgl1, libegl1, libxkbcommon0, libwayland-client0, libx11-6
Homepage: https://github.com/ell-shad/flatpak-batch-installer-rs
Description: Browse the Flathub catalog and install apps in one Flatpak batch
 Flatpak Batch Installer is a graphical app for browsing the Flathub catalog,
 selecting multiple apps, reviewing preflight checks and installing them in one
 flatpak command. It also lists installed apps with scope-aware uninstall,
 streams live output and supports cancellation. The app manages host Flatpaks
 and must not be installed as a Flatpak itself.
EOF

mkdir -p "$OUT"
DEB="$OUT/flatpak-batch-installer_${VERSION}_${ARCH}.deb"
dpkg-deb --build --root-owner-group "$PKG" "$DEB"
(cd "$OUT" && sha256sum "$(basename "$DEB")" > "$(basename "$DEB").sha256")
echo "built $DEB"
