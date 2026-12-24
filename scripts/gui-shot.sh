#!/usr/bin/env bash
# Screenshots of the app for CI, inside the virtual display xvfb-run gives it (Mesa's software
# Vulkan draws, no GPU needed), or on the screen of GitHub's macOS runner. Not for a desktop: the
# app would open on the user's screen.
#
#   xvfb-run -a -s "-screen 0 1280x800x24" bash scripts/gui-shot.sh <app binary>
#   bash scripts/gui-shot.sh <app binary>     # macOS runner
#
# $SHOTS: one launch per screenshot, separated by ';'. Each is the app's arguments split on blanks,
# so no blank inside one argument: "--gallery;--actions workspace::SplitRight,workspace::NewTab".
# $WAIT: seconds from the start to the picture (default 8; --actions run 400 ms apart).
# $SHOT_CONFIG: a config to start from (manifold.config.json), else the app's defaults.
# $SHOT_LAYOUT: a layout file, layouts/shot.json (a config picks it: settings.layoutFile "shot").
# $SHOT_MODS: non-empty puts the example mods (crates/mods/example-mods) into the data folder.
# Writes shots/<n>.png, shots/<n>.log (the app's log at info level) and shots/index.txt.
set -euo pipefail

app=$(realpath "$1")
out=$PWD/shots
mkdir -p "$out"
if [ "$(uname)" = Darwin ]; then
  # The runner is thrown away after the job, and the home holds the login keychain the app opens.
  shoot() { screencapture -x "$1"; }
else
  shoot() { import -window root "$1"; }
  # An empty home: the app's data folder and the shells' dotfiles stay out of the runner's own.
  HOME=$(mktemp -d)
  # A container has no $SHELL, and the app's fallback (zsh, as Electron's) is not installed.
  export HOME SHELL=/bin/bash
  unset XDG_CONFIG_HOME
  if [ -n "${SHOT_CONFIG:-}" ]; then
    mkdir -p "$HOME/.config/manifold-native"
    printf '%s' "$SHOT_CONFIG" > "$HOME/.config/manifold-native/manifold.config.json"
  fi
  if [ -n "${SHOT_LAYOUT:-}" ]; then
    mkdir -p "$HOME/.config/manifold-native/layouts"
    printf '%s' "$SHOT_LAYOUT" > "$HOME/.config/manifold-native/layouts/shot.json"
  fi
  if [ -n "${SHOT_MODS:-}" ]; then
    mkdir -p "$HOME/.config/manifold-native/mods"
    cp -r "$(dirname "$0")/../crates/mods/example-mods/." "$HOME/.config/manifold-native/mods/"
  fi
fi

n=0
IFS=';' read -ra launches <<< "${SHOTS:---gallery}"
for launch in "${launches[@]}"; do
  n=$((n + 1))
  read -ra args <<< "$launch"
  echo "$n: $launch" | tee -a "$out/index.txt"
  RUST_LOG=info "$app" "${args[@]}" > "$out/$n.log" 2>&1 &
  pid=$!
  sleep "${WAIT:-8}"
  if kill -0 "$pid" 2>/dev/null; then
    shoot "$out/$n.png"
    kill "$pid"
  else
    echo "  exited early, see $n.log"
  fi
  wait "$pid" || true
done
