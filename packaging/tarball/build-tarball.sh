#!/usr/bin/env bash
# Build a portable .tar.xz with binary, desktop assets, man page, license and install script.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -n 1)}"
ARCH="${ARCH:-$(uname -m)}"
BIN="${BIN:-$ROOT/target/release/flatpak-batch-installer}"
OUT="${OUT:-$ROOT/packaging/build}"

if [ ! -x "$BIN" ]; then
    echo "error: binary not found at $BIN (build with: cargo build --release --locked)" >&2
    exit 1
fi

STAGE="$OUT/tarball/flatpak-batch-installer-${VERSION}"
rm -rf "$STAGE"
install -Dm755 "$BIN" "$STAGE/flatpak-batch-installer"
install -Dm644 "$ROOT/packaging/desktop/io.github.flatpak-batch-installer.desktop" \
    "$STAGE/share/applications/io.github.flatpak-batch-installer.desktop"
install -Dm644 "$ROOT/packaging/metainfo/io.github.flatpak-batch-installer.metainfo.xml" \
    "$STAGE/share/metainfo/io.github.flatpak-batch-installer.metainfo.xml"
install -Dm644 "$ROOT/packaging/icons/io.github.flatpak-batch-installer.png" \
    "$STAGE/share/icons/hicolor/512x512/apps/io.github.flatpak-batch-installer.png"
install -Dm644 "$ROOT/packaging/tarball/install.sh" "$STAGE/install.sh"
chmod 755 "$STAGE/install.sh"
install -Dm644 "$ROOT/README.md" "$STAGE/README.md"
install -Dm644 "$ROOT/LICENSE" "$STAGE/LICENSE"
mkdir -p "$STAGE/share/man/man1"
sed "s/@VERSION@/${VERSION}/g" "$ROOT/packaging/debian/flatpak-batch-installer.1" \
    > "$STAGE/share/man/man1/flatpak-batch-installer.1"
chmod 644 "$STAGE/share/man/man1/flatpak-batch-installer.1"

TARBALL="$OUT/flatpak-batch-installer-${VERSION}-linux-${ARCH}.tar.xz"
tar -C "$OUT/tarball" --owner=0 --group=0 \
    -cJf "$TARBALL" "flatpak-batch-installer-${VERSION}"
(cd "$OUT" && sha256sum "$(basename "$TARBALL")" > "$(basename "$TARBALL").sha256")
echo "built $TARBALL"
