#!/usr/bin/env bash
# Build an .rpm for the Rust GUI binary. Requires rpmbuild and a built binary.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -n 1)}"
ARCH="${ARCH:-$(uname -m)}"
BIN="${BIN:-$ROOT/target/release/flatpak-batch-installer}"
OUT="${OUT:-$ROOT/packaging/build}"

if ! command -v rpmbuild >/dev/null 2>&1; then
    echo "error: rpmbuild not found (install the rpm package)" >&2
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

TOP="$OUT/rpm/rpmbuild"
rm -rf "$TOP"
mkdir -p "$TOP"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}
SPEC="$TOP/SPECS/flatpak-batch-installer.spec"
cat > "$SPEC" <<'EOF'
%global debug_package %{nil}

Name: flatpak-batch-installer
Version: @VERSION@
Release: 1
Summary: Browse the Flathub catalog and install apps in one Flatpak batch
License: GPL-3.0-or-later
URL: https://github.com/ell-shad/flatpak-batch-installer-rs
Source0: flatpak-batch-installer

%description
Flatpak Batch Installer is a graphical app for browsing the Flathub catalog,
selecting multiple apps, reviewing preflight checks and installing them in one
flatpak command. It lists installed apps with scope-aware uninstall, shows
updates and remote management, streams live output and supports cancellation.
The app manages host Flatpaks and must not be installed as a Flatpak itself.

%prep
%build
%install
install -Dm755 %{fbi_bin} %{buildroot}/usr/bin/flatpak-batch-installer
install -Dm644 %{fbi_root}/packaging/desktop/io.github.flatpak-batch-installer.desktop \
    %{buildroot}/usr/share/applications/io.github.flatpak-batch-installer.desktop
install -Dm644 %{fbi_root}/packaging/metainfo/io.github.flatpak-batch-installer.metainfo.xml \
    %{buildroot}/usr/share/metainfo/io.github.flatpak-batch-installer.metainfo.xml
install -Dm644 %{fbi_root}/packaging/icons/io.github.flatpak-batch-installer.png \
    %{buildroot}/usr/share/icons/hicolor/512x512/apps/io.github.flatpak-batch-installer.png
install -Dm644 %{fbi_root}/packaging/debian/flatpak-batch-installer.1 \
    %{buildroot}/usr/share/man/man1/flatpak-batch-installer.1
sed -i "s/@VERSION@/%{version}/g" %{buildroot}/usr/share/man/man1/flatpak-batch-installer.1
install -Dm644 %{fbi_root}/LICENSE \
    %{buildroot}/usr/share/licenses/flatpak-batch-installer/LICENSE

%files
/usr/bin/flatpak-batch-installer
/usr/share/applications/io.github.flatpak-batch-installer.desktop
/usr/share/metainfo/io.github.flatpak-batch-installer.metainfo.xml
/usr/share/icons/hicolor/512x512/apps/io.github.flatpak-batch-installer.png
/usr/share/man/man1/flatpak-batch-installer.1*
/usr/share/licenses/flatpak-batch-installer/LICENSE

%changelog
* Sat Dec 19 2026 Elshad Guliyev <19703043+ell-shad@users.noreply.github.com> - @VERSION@-1
- Release package
EOF
sed -i "s/@VERSION@/${VERSION}/g" "$SPEC"

rpmbuild -bb --target "$ARCH" \
    --define "_topdir $TOP" \
    --define "fbi_bin $BIN" \
    --define "fbi_root $ROOT" \
    "$SPEC"
mkdir -p "$OUT"
RPM="$(find "$TOP/RPMS" -name '*.rpm' -print -quit)"
if [ -z "$RPM" ]; then
    echo "error: rpmbuild did not produce an rpm" >&2
    exit 1
fi
FINAL="$OUT/flatpak-batch-installer-${VERSION}-1.${ARCH}.rpm"
cp "$RPM" "$FINAL"
(cd "$OUT" && sha256sum "$(basename "$FINAL")" > "$(basename "$FINAL").sha256")
echo "built $FINAL"
