#!/usr/bin/env bash
# The scenarios (#1005): each ci/scenarios/<name>.txt played by the app's `--script`, inside the
# virtual display xvfb-run gives it (docs/development.md: how to play it), with
# ci/scenarios/<name>.json as its config when there is one, or in the home <name>.sh makes, and
# with the arguments in <name>.args besides.
#
#   xvfb-run -a -s "-screen 0 1280x800x24" bash ci/scenarios/run.sh <app binary> [scenario.txt …]
#
# Without scenarios named, all of ci/scenarios/, after a check that a failing step and a script
# that does not read end the run as they should. Writes scenarios/<name>/ (script.txt, the
# pictures, fail-<line>.png and .txt for a failed step, app.log); exits 1 when one failed.
set -uo pipefail

app=$(realpath "$1")
shift
here=$(cd "$(dirname "$0")" && pwd)
out=$PWD/scenarios
. "$here/../names.sh"
config_file=.config/$(stored LINUX_DATA_DIR)/$(stored CONFIG_FILE)
mkdir -p "$out"
failed=0

# One run of the app on `$1` into `$out/$2`, with a fresh home (the data folder, the shells'
# dotfiles) and `$3` as its config; `$4` makes more of the home, given the config's path. Its exit
# code.
play() {
  local file=$1 dir=$out/$2 config=${3:-} setup=${4:-} home
  # Empty: a picture an earlier run left must not pass for this one's.
  rm -rf "$dir"
  mkdir -p "$dir"
  home=$(mktemp -d)
  if [ -n "$config" ]; then
    mkdir -p "$(dirname "$home/$config_file")"
    cp "$config" "$home/$config_file"
  fi
  if [ -n "$setup" ]; then
    mkdir -p "$(dirname "$home/$config_file")"
    HOME=$home bash "$setup" "$home/$config_file" > "$dir/setup.log" 2>&1 || return
  fi
  # The app's own watchdog ends a run that hangs; `timeout` is the last resort.
  env -u WAYLAND_DISPLAY HOME="$home" TRUNKR_TEST_HOME="$home" SHELL=/bin/bash TRUNKR_DISCORD_OFF=1 RUST_LOG=info XDG_CONFIG_HOME= \
    timeout 900 "$app" $(cat "${file%.txt}.args" 2>/dev/null) --script "$file" --script-out "$dir" 2>"$dir/app.log"
}

fail() {
  echo "::error::$1"
  failed=1
}

if [ $# -eq 0 ]; then
  # A step that fails ends the run with 1, its line and a picture.
  check=$(mktemp -d)
  printf 'wait "Projects" 30s\nwait "This text never shows" 1s\n' > "$check/fails.txt"
  play "$check/fails.txt" _fails
  status=$?
  [ $status -eq 1 ] || fail "a failing step ended the run with $status, not 1"
  grep -q '^FAIL 2 wait "This text never shows" 1s: not shown after 1 s$' "$out/_fails/script.txt" \
    || fail "a failing step's line is missing from script.txt"
  [ -s "$out/_fails/fail-2.png" ] || fail "a failing step left no picture"
  # A script that does not read ends with 2 before a window opens.
  printf 'wave "hello"\n' > "$check/bad.txt"
  play "$check/bad.txt" _bad
  status=$?
  [ $status -eq 2 ] || fail "a script that does not read ended with $status, not 2"
  set -- "$here"/*.txt
fi

for file in "$@"; do
  name=$(basename "$file" .txt)
  config=${file%.txt}.json
  [ -f "$config" ] || config=
  setup=${file%.txt}.sh
  [ -f "$setup" ] || setup=
  echo "== $name"
  play "$file" "$name" "$config" "$setup"
  status=$?
  [ $status -eq 0 ] || fail "scenario $name failed (exit $status), see scenarios/$name/script.txt"
done
exit $failed
