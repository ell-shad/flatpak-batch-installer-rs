#!/bin/sh
# Install Flatpak Batch Installer for the current user (no root required).
set -eu

PREFIX="${PREFIX:-$HOME/.local}"
HERE="$(cd "$(dirname "$0")" && pwd)"

install -Dm755 "$HERE/flatpak-batch-installer" "$PREFIX/bin/flatpak-batch-installer"
install -Dm644 "$HERE/share/applications/io.github.flatpak-batch-installer.desktop" \
    "$PREFIX/share/applications/io.github.flatpak-batch-installer.desktop"
install -Dm644 "$HERE/share/metainfo/io.github.flatpak-batch-installer.metainfo.xml" \
    "$PREFIX/share/metainfo/io.github.flatpak-batch-installer.metainfo.xml"
install -Dm644 "$HERE/share/icons/hicolor/512x512/apps/io.github.flatpak-batch-installer.png" \
    "$PREFIX/share/icons/hicolor/512x512/apps/io.github.flatpak-batch-installer.png"
install -Dm644 "$HERE/share/man/man1/flatpak-batch-installer.1" \
    "$PREFIX/share/man/man1/flatpak-batch-installer.1"

echo "Installed to $PREFIX"
echo "Make sure $PREFIX/bin is in your PATH."
