#!/usr/bin/env bash
# The macOS update end to end (#1009): the dmg of N, installed in an Applications folder, finds a
# locally served N+1 signed with a throwaway key, and the user's "Restart & update" (a script in
# the app presses it) swaps the bundle; then N+1 must start by itself and the staging folder
# `.trunkr-update` must be gone.
#
# Runs on any Mac (`bash ci/macos/update-run.sh` from the repository's root), a runner of GitHub's
# too. Everything happens in a throwaway home: the app takes it as its HOME (`TRUNKR_TEST_HOME`,
# debug builds), and so does the N+1 that the swap starts again through `open`, which hands it only
# the bundle's `LSEnvironment`. So the data folder, the updater's folder and `~/Applications` are the
# test's, never the user's. The keychain search list and default keychain may be the user's own
# whatever HOME says: the run keeps both and puts them back at the end. The test bundle has an id of
# its own, so LaunchServices never takes it for the installed Trunkr. Never the real signing key,
# nothing published.
#
# Builds debug builds (only those take a test feed) of the version 0.0.1 and 0.0.2: it writes the
# version into crates/app/Cargo.toml and Cargo.lock and puts both back at the end (a run killed
# hard leaves them at 0.0.2: `git checkout crates/app/Cargo.toml Cargo.lock`).
# Results (logs, the script's lines and pictures): $UPDATE_RUN_OUT, default ./update-run-out;
# UPDATE_RUN_KEEP=1 keeps the throwaway folder of a failed run.
set -euo pipefail

fail() { echo "update-run: FAILED: $*" >&2; exit 1; }
say() { echo "update-run: $*"; }

[[ $(uname -s) == Darwin ]] || fail 'macOS only'
# The app paints nothing while the screen is locked, and the script reads what it paints.
if ioreg -n Root -d1 -a | grep -A1 CGSSessionScreenIsLocked | grep -q '<true/>'; then
  fail 'the screen is locked: unlock it, then run this again'
fi
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$root"
. ci/names.sh
out=${UPDATE_RUN_OUT:-$root/update-run-out}
port=${UPDATE_RUN_PORT:-8766}
bundle_id=dev.trunkr.app.update-run
lsregister=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister

work=$(mktemp -d "${TMPDIR:-/tmp}/trunkr-update-run.XXXXXX")
work=$(cd "$work" && pwd -P)
home=$work/home
apps=$home/Applications
app=$apps/Trunkr.app
exe=$app/Contents/MacOS/Trunkr
data="$home/Library/Application Support/$(stored DATA_DIR)"
keychain=$home/Library/Keychains/login.keychain-db
key=$(stored KEYCHAIN_APP)
mkdir -p "$apps" "$work/keep"
rm -rf "$out"
mkdir -p "$out"
cp crates/app/Cargo.toml Cargo.lock "$work/keep/"
# A keychain of the run's own, the throwaway home's default and only one: the app keeps its key
# there (`<name> Safe Storage`). With no keychain at all, macOS would ask where to keep it, and
# the app would wait for that answer.
mkdir -p "$(dirname "$keychain")"
# The search list and default keychain as they were: the preferences daemon may keep them per user,
# not per HOME, so they are put back at the end.
searched=()
while IFS= read -r line; do
  line=${line#"${line%%[![:space:]]*}"}
  line=${line#\"}
  searched+=("${line%\"}")
done < <(security list-keychains -d user)
default_keychain=$(security default-keychain -d user 2>/dev/null | sed -E 's/^[[:space:]]*"(.*)"$/\1/' || true)
HOME=$home security create-keychain -p update-run "$keychain"
HOME=$home security set-keychain-settings "$keychain"
HOME=$home security list-keychains -d user -s "$keychain"
HOME=$home security default-keychain -d user -s "$keychain"
# The key made here, open to any app: one the app made would trust only 0.0.1's ad-hoc signature,
# and the keychain would ask before 0.0.2 reads it, a prompt nobody answers on a runner (#1009).
HOME=$home security add-generic-password -A -s "$key Safe Storage" -a "$key Key" \
  -l "$key Safe Storage" -w "$(openssl rand -base64 16)" "$keychain"

server=''
# Every process this run started, by pid: the feed, the app's runs from the throwaway bundle.
cleanup() {
  local status=$?
  set +e
  [[ -n $server ]] && kill "$server" 2>/dev/null
  for pid in $(pgrep -f "^$work/" 2>/dev/null); do kill "$pid" 2>/dev/null; done
  sleep 1
  for pid in $(pgrep -f "^$work/" 2>/dev/null); do kill -9 "$pid" 2>/dev/null; done
  cp "$work/keep/Cargo.toml" crates/app/Cargo.toml
  cp "$work/keep/Cargo.lock" Cargo.lock
  cp "$data"/{updates.log,mac-swap.log,boot.log,crash.log} "$out/" 2>/dev/null
  cp "$work"/*.log "$out/" 2>/dev/null
  # LaunchServices learned the bundles `open` started: it forgets them before they go.
  for bundle in "$app" "$apps/.trunkr-update"/*.app "$work"/stage-*/Trunkr.app; do
    [[ -d $bundle ]] && "$lsregister" -u "$bundle" 2>/dev/null
  done
  # A failed run says whether the keychain held an app: the key's access, and what securityd did.
  if [[ $status != 0 ]]; then
    HOME=$home security dump-keychain -a "$keychain" > "$out/keychain.txt" 2>&1
    log show --last 15m --style compact --predicate \
      'process == "securityd" OR process == "SecurityAgent" OR process == "Trunkr"' \
      > "$out/security.log" 2>&1
  fi
  security list-keychains -d user -s ${searched[@]+"${searched[@]}"} 2>/dev/null
  [[ -n $default_keychain ]] && security default-keychain -d user -s "$default_keychain" 2>/dev/null
  HOME=$home security delete-keychain "$keychain" 2>/dev/null
  # UPDATE_RUN_KEEP=1 keeps the throwaway folder of a failed run, to look into.
  if [[ $status == 0 || -z ${UPDATE_RUN_KEEP:-} ]]; then rm -rf "$work"; else say "kept $work"; fi
  if [[ $status == 0 ]]; then say passed; else say "failed, logs in $out"; fi
}
trap cleanup EXIT

# --- a throwaway signing key ----------------------------------------------------------------
node -e "const c=require('crypto'),f=require('fs');const k=c.generateKeyPairSync('ed25519');f.writeFileSync('$work/test-key.pem',k.privateKey.export({type:'pkcs8',format:'pem'}));f.writeFileSync('$work/test-pub.pem',k.publicKey.export({type:'spki',format:'pem'}))"

# --- N and N+1: a debug build each, as a bundle in a dmg ------------------------------------
features=()
# Without the full Xcode there is no `metal` compiler: gpui then compiles its shaders at start.
xcrun -f metal > /dev/null 2>&1 || features=(--features gpui_platform/runtime_shaders)
target=${CARGO_TARGET_DIR:-$root/target}

dmg_of() {
  local version=$1 stage=$work/stage-$1
  sed -i '' -E "s/^version = \"[0-9.]+\"/version = \"$version\"/" crates/app/Cargo.toml
  cargo build -p trunkr -p trunkr_askpass -p trunkr_holder ${features[@]+"${features[@]}"}
  local bundle=$stage/Trunkr.app
  mkdir -p "$bundle/Contents/MacOS"
  cp "$target/debug/trunkr" "$bundle/Contents/MacOS/Trunkr"
  cp "$target"/debug/trunkr-{askpass,holder} "$bundle/Contents/MacOS/"
  sed "s/@VERSION@/$version/g" ci/macos/Info.plist > "$bundle/Contents/Info.plist"
  local plist=$bundle/Contents/Info.plist
  /usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier $bundle_id" "$plist"
  /usr/libexec/PlistBuddy -c 'Add :LSEnvironment dict' \
    -c "Add :LSEnvironment:TRUNKR_TEST_HOME string $home" \
    -c 'Add :LSEnvironment:TRUNKR_DISCORD_OFF string 1' "$plist"
  plutil -lint "$plist" > /dev/null
  codesign --force --deep --sign - "$bundle"
  mkdir -p "$work/dist-$version"
  hdiutil create -quiet -volname Trunkr -srcfolder "$stage" -format UDZO -ov \
    "$work/dist-$version/Trunkr-$version-universal.dmg"
}
dmg_of 0.0.1
dmg_of 0.0.2
# `-A` alone is not enough: an item `security` made carries the partitions of Apple's tools only,
# and the keychain asks before any other code reads it, 0.0.1 included. Both builds' code hashes
# (an ad-hoc signature's partition) go into its list, with the keychain's own password.
partitions=apple-tool:,apple:,unsigned:
for version in 0.0.1 0.0.2; do
  cdhash=$(codesign -dvvv "$work/stage-$version/Trunkr.app" 2>&1 | sed -n 's/^CDHash=//p')
  [[ -n $cdhash ]] || fail "no code hash for $version"
  partitions+=",cdhash:$cdhash"
done
HOME=$home security set-generic-password-partition-list -S "$partitions" -k update-run \
  -s "$key Safe Storage" -a "$key Key" "$keychain" > /dev/null
say "the key's partitions: $partitions"
cp "$work/keep/Cargo.toml" crates/app/Cargo.toml
cp "$work/keep/Cargo.lock" Cargo.lock

# --- the feed: trunkr-mac.yml as the release writes it, signed with the throwaway key -------
dist=$work/dist-0.0.2
dmg=Trunkr-0.0.2-universal.dmg
sha512=$(openssl dgst -sha512 -binary "$dist/$dmg" | base64)
size=$(stat -f %z "$dist/$dmg")
printf '%s\n' 'version: 0.0.2' 'files:' "  - url: $dmg" "    sha512: $sha512" "    size: $size" \
  "path: $dmg" "sha512: $sha512" "releaseDate: '2026-01-01T00:00:00.000Z'" > "$dist/trunkr-mac.yml"
UPDATE_SIGNING_KEY=$(cat "$work/test-key.pem") UPDATE_TEST_PUBKEY=$(cat "$work/test-pub.pem") \
  node ci/installer/sign-release.mjs "$dist/trunkr-mac.yml"
feed=$work/feed
mkdir -p "$feed/releases/latest/download" "$feed/releases/download/v0.0.2"
cp "$dist/trunkr-mac.yml" "$feed/releases/latest/download/"
cp "$dist/$dmg" "$feed/releases/download/v0.0.2/"
node ci/installer/serve-feed.mjs "$feed" "$port" > "$work/feed.log" 2>&1 &
server=$!
url=http://127.0.0.1:$port/releases/
for _ in $(seq 30); do
  curl -fsS -o /dev/null "${url}latest/download/trunkr-mac.yml" && break
  sleep 1
done

# A window paints only while the display is on: wake it, and keep it on until this run ends (the
# Mac's own display sleep would stop the app's frames, and the script reads what they show).
caffeinate -u -t 2
caffeinate -d -w $$ &

# --- N installed as a user drags it out of its dmg ------------------------------------------
mount=$work/mount
hdiutil attach -quiet -nobrowse -readonly -mountpoint "$mount" "$work/dist-0.0.1/Trunkr-0.0.1-universal.dmg"
ditto "$mount/Trunkr.app" "$app"
hdiutil detach -quiet "$mount"
[[ $(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Contents/Info.plist") == 0.0.1 ]] ||
  fail '0.0.1 is not installed'
say "installed 0.0.1 in $apps"

# --- N finds N+1, and the user's Restart & update ---------------------------------------------
cat > "$work/restart.txt" <<'EOF'
# The message, once N+1 is downloaded, checked and staged; a click opens the pill's card instead.
wait "New update available" 180s
picture told
click "New update available"
wait "Update 0.0.2 is ready" 10s
gone "New update available" 10s
picture ready
click "Restart & update"
wait "Restart & update?" 10s
picture asked
click "Restart & update"
EOF
RUST_LOG=${RUST_LOG:-info} TRUNKR_TEST_HOME=$home HOME=$home TRUNKR_DISCORD_OFF=1 \
  TRUNKR_UPDATE_URL=$url TRUNKR_UPDATE_PUBKEY=$(base64 < "$work/test-pub.pem" | tr -d '\n') \
  "$exe" --script "$work/restart.txt" --script-out "$out/script-out" > "$work/n.log" 2>&1 &
n=$!
for _ in $(seq 300); do
  kill -0 "$n" 2>/dev/null || break
  sleep 1
done
kill -0 "$n" 2>/dev/null && fail '0.0.1 still runs after 5 minutes'
wait "$n" || true
say '0.0.1 has quit'

# --- N+1, started again by the swap ---------------------------------------------------------
version() { /usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Contents/Info.plist" 2>/dev/null; }
started=''
for _ in $(seq 120); do
  if [[ $(version) == 0.0.2 ]] && grep -q '\[boot 0.0.2\]' "$data/boot.log" 2>/dev/null; then
    started=1
    break
  fi
  sleep 1
done
[[ $(version) == 0.0.2 ]] || fail "the bundle is $(version), not 0.0.2"
# What a missing start leaves to look at (diagnose.txt in the results): did `open` start anything,
# did it get the bundle's LSEnvironment (a boot line in the real home), did Gatekeeper refuse it,
# and does a second `open` by this script start it, or bring a running one to paint.
diagnose() {
  set +e
  local real=$HOME/Library/Application\ Support/$(stored DEV_DATA_DIR)/boot.log
  echo '--- processes'; ps -axo pid,ppid,etime,command | grep -iE 'trunkr' | grep -v grep
  echo '--- data folder'; ls -la "$data"
  echo "--- real home's boot.log"; tail -3 "$real"
  echo '--- LSEnvironment'; /usr/libexec/PlistBuddy -c 'Print :LSEnvironment' "$app/Contents/Info.plist"
  echo '--- xattr'; xattr -lr "$app" | head -20
  echo '--- spctl'; spctl -a -vv "$app" 2>&1
  echo '--- codesign'; codesign -dv "$app" 2>&1
  echo '--- lsregister'; "$lsregister" -dump 2>/dev/null | grep -B2 -A8 "$bundle_id" | head -40
  echo '--- open again'
  /usr/bin/open --stdout "$work/reopen.log" --stderr "$work/reopen.log" "$app"; echo "open: $?"
  for _ in $(seq 30); do
    grep -q '\[boot 0.0.2\]' "$data/boot.log" 2>/dev/null && { echo 'boot line after the second open'; break; }
    sleep 1
  done
  ps -axo pid,ppid,etime,command | grep -iE 'trunkr' | grep -v grep
  log show --last 5m --style compact --predicate \
    'process == "Trunkr" OR eventMessage CONTAINS[c] "update-run" OR eventMessage CONTAINS[c] "Trunkr.app"' \
    > "$out/system.log" 2>&1
}
[[ -n $started ]] || {
  diagnose > "$out/diagnose.txt" 2>&1
  fail '0.0.2 did not start by itself after the swap (no [boot 0.0.2] line, see diagnose.txt)'
}
pgrep -f "^$exe" > /dev/null || fail '0.0.2 painted its window but no longer runs'
say '0.0.2 started by itself'
[[ ! -e $apps/.trunkr-update ]] || fail "$apps/.trunkr-update is still there: $(ls -A "$apps/.trunkr-update")"
say "$apps/.trunkr-update is gone"
