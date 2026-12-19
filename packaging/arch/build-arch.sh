#!/usr/bin/env bash
# Build a pacman .pkg.tar.zst for the Rust GUI binary. Requires tar and zstd.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -n 1)}"
ARCH="${ARCH:-$(uname -m)}"
BIN="${BIN:-$ROOT/target/release/flatpak-batch-installer}"
OUT="${OUT:-$ROOT/packaging/build}"

if ! command -v zstd >/dev/null 2>&1; then
    echo "error: zstd not found" >&2
    exit 1
fi
if [ ! -x "$BIN" ]; then
    echo "error: binary not found at $BIN (build with: cargo build --release --locked)" >&2
    exit 1
fi
if [ -z "$VERSION" ]; then
    echo "error: could not determine version" >&2
    exit 1
fi

STAGE="$OUT/arch/pkg"
rm -rf "$STAGE"
mkdir -p "$STAGE"
install -Dm755 "$BIN" "$STAGE/usr/bin/flatpak-batch-installer"
install -Dm644 "$ROOT/packaging/desktop/io.github.flatpak-batch-installer.desktop" \
    "$STAGE/usr/share/applications/io.github.flatpak-batch-installer.desktop"
install -Dm644 "$ROOT/packaging/metainfo/io.github.flatpak-batch-installer.metainfo.xml" \
    "$STAGE/usr/share/metainfo/io.github.flatpak-batch-installer.metainfo.xml"
install -Dm644 "$ROOT/packaging/icons/io.github.flatpak-batch-installer.png" \
    "$STAGE/usr/share/icons/hicolor/512x512/apps/io.github.flatpak-batch-installer.png"
install -Dm644 "$ROOT/LICENSE" \
    "$STAGE/usr/share/licenses/flatpak-batch-installer/LICENSE"
mkdir -p "$STAGE/usr/share/man/man1"
sed "s/@VERSION@/${VERSION}/g" "$ROOT/packaging/debian/flatpak-batch-installer.1" \
    > "$STAGE/usr/share/man/man1/flatpak-batch-installer.1"
chmod 644 "$STAGE/usr/share/man/man1/flatpak-batch-installer.1"

SIZE="$(du -sb "$STAGE" | cut -f1)"
cat > "$STAGE/.PKGINFO" <<EOF
pkgname = flatpak-batch-installer
pkgbase = flatpak-batch-installer
pkgver = ${VERSION}-1
pkgdesc = Browse the Flathub catalog and install apps in one Flatpak batch
url = https://github.com/ell-shad/flatpak-batch-installer-rs
builddate = $(date +%s)
packager = Elshad Guliyev <19703043+ell-shad@users.noreply.github.com>
size = ${SIZE}
arch = ${ARCH}
license = GPL-3.0-or-later
depend = flatpak
depend = libglvnd
depend = libxkbcommon
depend = wayland
depend = libx11
depend = libegl
EOF

mkdir -p "$OUT"
PKG="$OUT/flatpak-batch-installer-${VERSION}-1-${ARCH}.pkg.tar.zst"
tar -C "$STAGE" --owner=0 --group=0 -cf - .PKGINFO usr | zstd -q -T0 -f -o "$PKG"
(cd "$OUT" && sha256sum "$(basename "$PKG")" > "$(basename "$PKG").sha256")
echo "built $PKG"
