#!/usr/bin/env bash
# run.sh <app binary> [case ...]: what run.mjs says, called as the other runs are. On Linux with a
# throwaway keyring of its own, without which no agent and no terminal outlives the app, and with a
# window manager (openbox), without which the window has no cross to close it.
set -eu
run="$(cd "$(dirname "$0")" && pwd)/run.mjs"
[ "$(uname)" = Linux ] || exec node "$run" "$@"
export KEYS RUN="$run"
KEYS="$(mktemp -d)"
trap 'rm -rf "$KEYS"' EXIT
XDG_DATA_HOME="$KEYS" XDG_RUNTIME_DIR="$KEYS" dbus-run-session -- bash -c '
  mkdir -p "$KEYS/keyrings"
  printf throwaway | gnome-keyring-daemon --unlock --components=secrets --control-directory="$KEYS/keyring" > /dev/null
  openbox > /dev/null 2>&1 &
  wm=$!
  sleep 1
  code=0
  node "$RUN" "$@" || code=$?
  kill $wm
  kill "$(pgrep -u "$(id -u)" -n gnome-keyring-d)" 2> /dev/null || true
  exit $code' run "$@"
