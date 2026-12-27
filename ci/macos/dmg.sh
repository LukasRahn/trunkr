#!/usr/bin/env bash
# Build the app's dmg: Trunkr.app with its binaries beside each other
# (the app looks for its helpers there), and a link to /Applications. Universal (#275): each
# binary is the arm64 and the x86_64 build joined by lipo, so one dmg runs on Apple Silicon and Intel.
# Usage: bash ci/macos/dmg.sh VERSION TARGET_DIR OUT_DIR
#   TARGET_DIR: cargo's target folder after `cargo build --release --target aarch64-apple-darwin
#   --target x86_64-apple-darwin -p trunkr -p trunkr_askpass -p trunkr_holder`.
set -euo pipefail

fail() { echo "dmg: $*" >&2; exit 1; }
[[ $# == 3 ]] || fail 'usage: dmg.sh VERSION TARGET_DIR OUT_DIR'
version=$1
target=$2
out=$3
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail 'invalid version'
triples=(aarch64-apple-darwin x86_64-apple-darwin)
for name in trunkr trunkr-askpass trunkr-holder; do
  for triple in "${triples[@]}"; do
    bin=$target/$triple/release/$name
    [[ -f $bin && -x $bin ]] || fail "missing executable: $bin"
  done
done
resources=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)

stage=$(mktemp -d)
app=$stage/Trunkr.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$out"
for name in trunkr trunkr-askpass trunkr-holder; do
  # The app itself is `Trunkr` in its bundle, as Activity Monitor and a permission prompt show it.
  to=$app/Contents/MacOS/$name
  [[ $name != trunkr ]] || to=$app/Contents/MacOS/Trunkr
  lipo -create -output "$to" \
    "$target/aarch64-apple-darwin/release/$name" "$target/x86_64-apple-darwin/release/$name"
  lipo "$to" -verify_arch arm64 x86_64 || fail "$name is not arm64 + x86_64"
done
sed "s/@VERSION@/$version/g" "$resources/Info.plist" > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"

iconset=$(mktemp -d)/Trunkr.iconset
mkdir "$iconset"
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" "$resources/icon.png" --out "$iconset/icon_${size}x${size}.png" > /dev/null
  double=$((size * 2))
  sips -z "$double" "$double" "$resources/icon.png" --out "$iconset/icon_${size}x${size}@2x.png" > /dev/null
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/Trunkr.icns"
cp "$resources/../../LICENSE" "$app/Contents/Resources/LICENSE"
# What it is made from, with their licences (#776): Settings opens this copy.
cp "$resources/../../THIRD-PARTY-NOTICES.txt" "$app/Contents/Resources/THIRD-PARTY-NOTICES.txt"

# Ad-hoc (the identity "-"): Apple Silicon refuses an unsigned bundle. No hardened runtime,
# which only notarization needs. Nothing is notarized, so Gatekeeper blocks the first start.
codesign --force --deep --sign - "$app"
codesign --verify --deep --strict "$app"

ln -s /Applications "$stage/Applications"
# On a busy machine it fails now and then ("Resource busy"), so it gets three tries.
for try in 1 2 3; do
  hdiutil create -quiet -volname Trunkr -srcfolder "$stage" -format UDZO -ov \
    "$out/Trunkr-$version-universal.dmg" && break
  [[ $try != 3 ]] || fail 'hdiutil made no dmg'
  sleep 10
done
