#!/usr/bin/env bash
# The Library's real run (#637) under a virtual display (docs/development.md: how to play it).
#
#   xvfb-run -a -s "-screen 0 1280x800x24" bash ci/library-run/run.sh <app binary>
#
# The app, on a fresh data folder, installs the skill `anthropics-pdf` and the plugin
# `commit-commands` (Anthropic's, no hooks: nothing of a stranger's runs here) through their
# dialogs, as install.txt clicks them. The lists are the ones the app ships, served on 127.0.0.1
# with the two manifests here (the website's); the files come from GitHub at the lists' commits.
# Then the real Claude Code (npm, the version below) runs `claude -p` in one of the app's panes
# against a fake API (api.mjs), which keeps what would reach the model. The same claude outside
# the app is the control.
#
# Writes library-run/: install/ (the scenario's lines and pictures), the pane's picture, the app's
# logs, each request, summary.txt.
# Exit 1: the pane's Claude Code did not get the skill and the plugin, or the control did.
#
# shortcut: the manifests are copies; once the app's lists move to other commits, copy them again
# from the website's /library (or point TRUNKR_LIBRARY_URL at the website).
set -uo pipefail
CLAUDE_CODE=2.1.358
app=$(realpath "$1")
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
. "$here/../names.sh"
skills=$(stored SKILLS_DIR)
plugins=$(stored PLUGINS_DIR)
out=$PWD/library-run
rm -rf "$out"
mkdir -p "$out/install"
# An empty home: the app's data folder and the shells' dotfiles stay out of the runner's own.
HOME=$(mktemp -d)
export HOME TRUNKR_TEST_HOME="$HOME" SHELL=/bin/bash
unset XDG_CONFIG_HOME WAYLAND_DISPLAY
data=$HOME/data
site=$HOME/site
mkdir -p "$data" "$site/library"
cp "$root/crates/core/src/library_skills.json" "$site/skills-catalog.json"
cp "$root/crates/core/src/library_plugins.json" "$site/plugins-catalog.json"
cp -r "$here/skills" "$here/plugins" "$site/library/"

npm install --prefix "$HOME/cc" --no-audit --no-fund "@anthropic-ai/claude-code@$CLAUDE_CODE" \
  > "$out/npm.log" 2>&1 || { echo "npm install failed, see npm.log"; exit 1; }
export PATH="$HOME/cc/node_modules/.bin:$PATH"
claude --version | tee "$out/claude-version.txt"

python3 -m http.server 8787 --bind 127.0.0.1 --directory "$site" > "$out/site.log" 2>&1 &
servers=$!
node "$here/api.mjs" 8788 "$out" > "$out/api.log" 2>&1 &
servers="$servers $!"
sleep 2

export TRUNKR_LIBRARY_URL=http://127.0.0.1:8787 TRUNKR_DISCORD_OFF=1 CI=1
export ANTHROPIC_BASE_URL=http://127.0.0.1:8788 ANTHROPIC_API_KEY=not-a-key
export CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 DISABLE_AUTOUPDATER=1 DISABLE_TELEMETRY=1
export DISABLE_ERROR_REPORTING=1 CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL=1

RUST_LOG=info timeout 300 "$app" --data-dir "$data" --script "$here/install.txt" --script-out "$out/install" \
  2> "$out/install/app.log"
{
  echo "== files in the data folder"
  (cd "$data" && find "$skills" "$plugins" -type f 2>&1 | sort)
} > "$out/installed.txt"
cat "$out/installed.txt"

# The control: the same claude outside Trunkr.
(cd "$HOME" && claude -p hello --output-format json --no-session-persistence > "$out/control-claude.json" 2>&1)
mkdir -p "$out/control"
mv "$out"/request-*.json "$out/control/" 2>/dev/null

# In a pane of the app, which ends once that claude has.
RUST_LOG=info "$app" --data-dir "$data" --run "bash $here/pane.sh $out" > "$out/pane.log" 2>&1 &
pid=$!
for _ in $(seq 1 60); do
  sleep 1
  grep -qs '^claude exit' "$out/pane-env.txt" && break
  kill -0 "$pid" 2>/dev/null || { echo "the app exited early, see pane.log"; break; }
done
sleep 1
import -window root "$out/pane.png"
kill "$pid" 2>/dev/null
wait "$pid" 2>/dev/null
kill $servers 2>/dev/null

check() {
  if [ "$1" = ok ]; then echo "ok   $2"; else echo "FAIL $2"; fi
}
pane=$(cat "$out"/request-*.json 2>/dev/null)
control=$(cat "$out"/control/request-*.json 2>/dev/null)
{
  check "$(grep -q '^ok   all ' "$out/install/script.txt" && echo ok)" "the Library shows both as installed (install/script.txt)"
  check "$([ -f "$data/$skills/skills/pdf/SKILL.md" ] && echo ok)" "the skill's files are in place"
  check "$([ -f "$data/$plugins/commit-commands/.claude-plugin/plugin.json" ] && echo ok)" \
    "the plugin's files are in place"
  check "$([ -n "$control" ] && echo ok)" "the control reached the fake API"
  check "$([ -n "$pane" ] && echo ok)" "the pane's claude reached the fake API"
  for name in "$skills:pdf" commit-commands:commit; do
    check "$(grep -q "$name" <<< "$pane" && echo ok)" "the pane's claude has $name"
    check "$(grep -q "$name" <<< "$control" || echo ok)" "the control has no $name"
  done
  echo "== the pane"
  cat "$out/pane-env.txt" 2>&1
} | tee "$out/summary.txt"
grep -q '^FAIL' "$out/summary.txt" && exit 1
exit 0
