#!/usr/bin/env bash
# Build the native prototype's Debian package without root or a public release.
# Usage: bash ci/linux/package.sh VERSION BIN_DIR OUT_DIR
set -euo pipefail
export LC_ALL=C

fail() { echo "package: $*" >&2; exit 1; }
[[ $# == 3 ]] || fail 'usage: package.sh VERSION BIN_DIR OUT_DIR'
version=$1
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+([~+.-][0-9A-Za-z.+~-]+)?$ ]] || fail 'invalid version'
dpkg --validate-version "$version" || fail 'invalid version'
bins=$(realpath -e -- "$2")
resources=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
arch=$(dpkg --print-architecture)
case $arch in
  amd64|arm64) ;;
  *) fail "unsupported architecture: $arch" ;;
esac
for name in manifold-native manifold-askpass manifold-holder; do
  [[ -f $bins/$name && -x $bins/$name ]] || fail "missing executable: $name"
done

# Refuse a cross-built or non-ELF payload instead of mislabelling it with the host architecture.
python3 - "$arch" "$bins/manifold-native" "$bins/manifold-askpass" "$bins/manifold-holder" <<'PY'
import pathlib
import struct
import sys

machine = {"amd64": 62, "arm64": 183}[sys.argv[1]]
for name in sys.argv[2:]:
    with pathlib.Path(name).open("rb") as binary:
        header = binary.read(20)
    if len(header) < 20 or header[:7] != b"\x7fELF\x02\x01\x01":
        sys.exit(f"package: expected a 64-bit little-endian ELF executable: {name}")
    kind, actual = struct.unpack("<HH", header[16:20])
    if actual != machine:
        sys.exit(f"package: wrong ELF architecture for {sys.argv[1]}: {name}")
    if kind not in (2, 3):
        sys.exit(f"package: expected an ELF executable or PIE: {name}")
PY

mkdir -p -- "$3"
out=$(realpath -e -- "$3")
stage=$(mktemp -d -t manifold-package.XXXXXXXX)
trap 'rm -rf -- "$stage"' EXIT
payload=$stage/payload
install -Dm755 -- "$bins/manifold-native" "$payload/usr/bin/manifold-native"
install -Dm755 -- "$bins/manifold-askpass" "$payload/usr/bin/manifold-askpass"
install -Dm755 -- "$bins/manifold-holder" "$payload/usr/bin/manifold-holder"
install -Dm644 -- "$resources/manifold-native.desktop" \
  "$payload/usr/share/applications/manifold-native.desktop"
install -Dm644 -- "$resources/manifold-native.svg" \
  "$payload/usr/share/icons/hicolor/scalable/apps/manifold-native.svg"
install -Dm644 -- "$resources/copyright" "$payload/usr/share/doc/manifold-native/copyright"
install -Dm644 -- "$resources/../../LICENSE" "$payload/usr/share/doc/manifold-native/LICENSE"
install -Dm644 -- "$resources/../../THIRD-PARTY-NOTICES.txt" \
  "$payload/usr/share/doc/manifold-native/THIRD-PARTY-NOTICES.txt"

# dpkg-shlibdeps expects a source control file even for a standalone binary package.
mkdir -p "$stage/debian"
cat > "$stage/debian/control" <<'CONTROL'
Source: manifold-native
Section: devel
Priority: optional
Maintainer: Manifold <noreply@rahnlab.de>

Package: manifold-native
Architecture: any
Description: Native Manifold terminal workspace prototype
CONTROL
shlibs=$(cd "$stage" && dpkg-shlibdeps -O \
  -e"$payload/usr/bin/manifold-native" -e"$payload/usr/bin/manifold-askpass" \
  -e"$payload/usr/bin/manifold-holder")
depends=${shlibs#shlibs:Depends=}
[[ $depends != "$shlibs" && -n $depends && $depends != *$'\n'* ]] || fail 'no shared-library dependencies'
# gpui loads some graphics libraries at runtime; ELF dependency scanning cannot see them.
# SSH/SFTP, system certificates, desktop URL opening and the Linux font need these too, and the
# browser pane's page the programs WebKit's sandbox runs (without them it has no page).
# Secrets need a Secret Service (Recommends): without one the app runs, but stores none.
runtime='libvulkan1, libegl1, libxkbcommon-x11-0, libwayland-client0, libwayland-cursor0, libwayland-egl1, libx11-xcb1, fonts-dejavu-core, openssh-client, ca-certificates, xdg-utils, bubblewrap, xdg-dbus-proxy'
size=$(du -sk "$payload/usr" | cut -f1)
mkdir -p "$payload/DEBIAN"
cat > "$payload/DEBIAN/control" <<CONTROL
Package: manifold-native
Version: $version
Section: devel
Priority: optional
Architecture: $arch
Maintainer: Manifold <noreply@rahnlab.de>
Installed-Size: $size
Depends: $depends, $runtime
Recommends: gnome-keyring
Description: Native Manifold terminal workspace prototype
 Native Rust terminal workspace with tabs, splits and SSH.
 Uses a separate data folder alongside the Electron app.
CONTROL
# Normalize directories too: a restrictive caller umask must not make the install inaccessible.
find "$payload" -type d -exec chmod 755 {} +
chmod 644 "$payload/DEBIAN/control"
dpkg-deb --root-owner-group --build "$payload" "$stage/package.deb"
artifact=$out/manifold-native_${version}_${arch}.deb
mv -f -- "$stage/package.deb" "$artifact"
printf '%s\n' "$artifact"
