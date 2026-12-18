#!/usr/bin/env bash
# Wrap the release binary in an AppImage with linuxdeploy (pinned digests).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -n 1)}"
BIN="${BIN:-$ROOT/target/release/flatpak-batch-installer}"
OUT="${OUT:-$ROOT/packaging/build}"
CACHE="${CACHE:-$ROOT/packaging/build/cache}"
HOST_ARCH="$(uname -m)"
case "$HOST_ARCH" in
    x86_64) DEFAULT_SHA="c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d" ;;
    aarch64|arm64) DEFAULT_SHA="620095110d693282b8ebeb244a95b5e911cf8f65f76c88b4b47d16ae6346fcff" ;;
    *) echo "error: unsupported architecture $HOST_ARCH" >&2; exit 1 ;;
esac
LINUXDEPLOY_URL="https://github.com/linuxdeploy/linuxdeploy/releases/download/1-alpha-20251107-1/linuxdeploy-${HOST_ARCH}.AppImage"
LINUXDEPLOY_SHA256="${LINUXDEPLOY_SHA256:-$DEFAULT_SHA}"

if [ ! -x "$BIN" ]; then
    echo "error: binary not found at $BIN (build with: cargo build --release --locked)" >&2
    exit 1
fi
mkdir -p "$CACHE" "$OUT"
TOOL="$CACHE/linuxdeploy-${HOST_ARCH}.AppImage"
if [ ! -f "$TOOL" ]; then
    curl -fsSL -o "$TOOL.part" "$LINUXDEPLOY_URL"
    mv "$TOOL.part" "$TOOL"
fi
printf '%s  %s\n' "$LINUXDEPLOY_SHA256" "$TOOL" | sha256sum -c -
chmod +x "$TOOL"

APPDIR="$OUT/appimage/Flatpak_Batch_Installer.AppDir"
rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/applications" \
    "$APPDIR/usr/share/icons/hicolor/512x512/apps"
install -Dm755 "$BIN" "$APPDIR/usr/bin/flatpak-batch-installer"
install -Dm644 "$ROOT/packaging/desktop/io.github.flatpak-batch-installer.desktop" \
    "$APPDIR/usr/share/applications/io.github.flatpak-batch-installer.desktop"
install -Dm644 "$ROOT/packaging/icons/io.github.flatpak-batch-installer.png" \
    "$APPDIR/usr/share/icons/hicolor/512x512/apps/io.github.flatpak-batch-installer.png"
cp "$ROOT/packaging/icons/io.github.flatpak-batch-installer.png" \
    "$APPDIR/io.github.flatpak-batch-installer.png"
cp "$ROOT/LICENSE" "$APPDIR/LICENSE"

cd "$OUT/appimage"
ARCH="$HOST_ARCH" APPIMAGE_EXTRACT_AND_RUN=1 "$TOOL" \
    --appdir "$APPDIR" \
    --desktop-file "$APPDIR/usr/share/applications/io.github.flatpak-batch-installer.desktop" \
    --icon-file "$APPDIR/io.github.flatpak-batch-installer.png" \
    --executable "$APPDIR/usr/bin/flatpak-batch-installer" \
    --output appimage
BUILT="$(find "$OUT/appimage" -maxdepth 1 -name '*.AppImage' -newer "$TOOL" | head -n 1)"
if [ -z "$BUILT" ]; then
    echo "error: linuxdeploy did not produce an AppImage" >&2
    exit 1
fi
FINAL="$OUT/Flatpak_Batch_Installer-${VERSION}-${HOST_ARCH}.AppImage"
mv "$BUILT" "$FINAL"
(cd "$OUT" && sha256sum "$(basename "$FINAL")" > "$(basename "$FINAL").sha256")
echo "built $FINAL"
