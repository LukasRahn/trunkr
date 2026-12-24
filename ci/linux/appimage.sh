#!/usr/bin/env bash
# Build the native prototype's AppImage without root, FUSE or a public release.
# Usage: bash ci/linux/appimage.sh VERSION BIN_DIR OUT_DIR
set -euo pipefail
export LC_ALL=C

fail() { echo "appimage: $*" >&2; exit 1; }
[[ $# == 3 ]] || fail 'usage: appimage.sh VERSION BIN_DIR OUT_DIR'
version=$1
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+([~+.-][0-9A-Za-z.+~-]+)?$ ]] || fail 'invalid version'
arch=$(uname -m)
case $arch in
  x86_64)
    tool_sha=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
    runtime_sha=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
    ;;
  aarch64)
    tool_sha=f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158
    runtime_sha=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444
    ;;
  *) fail "unsupported architecture: $arch" ;;
esac
bins=$(realpath -e -- "$2")
resources=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
for name in manifold-native manifold-askpass manifold-holder; do
  [[ -f $bins/$name && -x $bins/$name ]] || fail "missing executable: $name"
done

mkdir -p -- "$3"
out=$(realpath -e -- "$3")
stage=$(mktemp -d -t manifold-appimage.XXXXXXXX)
trap 'rm -rf -- "$stage"' EXIT

# Pinned by hash: the runtime ends up inside the file users run.
fetch() {
  curl -fsSL --retry 3 --proto '=https' "$1" -o "$2"
  printf '%s  %s\n' "$3" "$2" | sha256sum -c --quiet -
}
fetch "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-$arch.AppImage" \
  "$stage/appimagetool" "$tool_sha"
fetch "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-$arch" \
  "$stage/runtime" "$runtime_sha"
chmod +x "$stage/appimagetool"

# shortcut: links the host's graphics and desktop libraries like the deb, bundle them with
# linuxdeploy if a distro without them matters. An LD_LIBRARY_PATH for bundled ones would also
# reach every pane's shell.
app=$stage/AppDir
install -Dm755 -- "$bins/manifold-native" "$app/usr/bin/manifold-native"
install -Dm755 -- "$bins/manifold-askpass" "$app/usr/bin/manifold-askpass"
install -Dm755 -- "$bins/manifold-holder" "$app/usr/bin/manifold-holder"
install -Dm644 -- "$resources/manifold-native.desktop" "$app/manifold-native.desktop"
install -Dm644 -- "$resources/manifold-native.svg" "$app/manifold-native.svg"
install -Dm644 -- "$resources/copyright" "$app/usr/share/doc/manifold-native/copyright"
install -Dm644 -- "$resources/../../LICENSE" "$app/usr/share/doc/manifold-native/LICENSE"
install -Dm644 -- "$resources/../../THIRD-PARTY-NOTICES.txt" \
  "$app/usr/share/doc/manifold-native/THIRD-PARTY-NOTICES.txt"
# A link, so the app's own path stays usr/bin/ with its helpers beside it.
ln -s usr/bin/manifold-native "$app/AppRun"
ln -s manifold-native.svg "$app/.DirIcon"
# A restrictive caller umask must not make the mounted image inaccessible.
find "$app" -type d -exec chmod 755 {} +

artifact=$out/manifold-native-$version-$arch.AppImage
# An AppImage is the runtime with a SquashFS image behind it. Packed here because appimagetool
# itself will not start without `file`, which the runner image lacks; its own mksquashfs does it.
(cd "$stage" && ./appimagetool --appimage-extract >/dev/null)
"$stage/squashfs-root/usr/bin/mksquashfs" "$app" "$stage/image.squashfs" \
  -root-owned -noappend -no-progress -comp zstd >&2
cat "$stage/runtime" "$stage/image.squashfs" > "$stage/package.AppImage"
chmod 755 "$stage/package.AppImage"
mv -f -- "$stage/package.AppImage" "$artifact"
printf '%s\n' "$artifact"
