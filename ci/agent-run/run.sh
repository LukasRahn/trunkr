#!/usr/bin/env bash
# The agents' real run (#1003) under a virtual display (docs/development.md: how to play it).
#
#   xvfb-run -a -s "-screen 0 1280x800x24" bash ci/agent-run/run.sh <app binary>
#
# The app, on a fresh data folder with Pulse and the agent tools on (all allowed, as the user's
# "Allow all" would), runs the real Claude Code (npm, the version below) in a pane. Claude Code
# talks to the scripted fake model (model.mjs), which plays the scenarios: Trunkr's tools reach
# the app with the pane's token, a pane is named, a hand_off starts a helper,
# send_to_pane gives it more work, and wait_for_pane hears it done and then needing the
# user (Claude Code's own permission prompt, reported by Trunkr's hook). There is no Node.js on the
# PATH of these panes: the hook needs none. Then it starts OpenCode
# and Codex (npm, the versions below) with run_in_pane against the same fake model: OpenCode calls
# Trunkr's tools and reports its status through Trunkr's plugin, Codex's status is its title.
# Discord and the sounds (#1008): the app talks to a fake Discord (discord.mjs, discord.jsonl), and
# plays its chimes with a fake `paplay` (bin/), which keeps each file it was given in played/.
# A second start of the app, on a home of its own, has two accounts of Claude Code (made-up logins):
# the fake model says that the first one's plan is used up, and the pane goes on with the same
# conversation under the second (limit.txt, played by the app's `--script`).
#
# Writes agent-run/: pictures and the app's log, the model's events.jsonl, summary.txt.
# Exit 1: a check failed.
set -uo pipefail
CLAUDE_CODE=2.1.358
CODEX=0.174.0
OPENCODE=1.19.6
app=$(realpath "$1")
here=$(cd "$(dirname "$0")" && pwd)
out=$PWD/agent-run
mkdir -p "$out"
: > "$out/events.jsonl"
: > "$out/discord.jsonl"
: > "$out/proxy.jsonl"
: > "$out/proxy-codex.jsonl"
: > "$out/proxy-limit.jsonl"
rm -rf "$out/played" "$out/limit"
# Nothing of the shell that started this run reaches the app or its panes' agents: a session's own
# Claude Code, Trunkr or model settings.
. "$here/../names.sh"
for v in $(compgen -e | grep -E "^(CLAUDE|CCR_|ANTHROPIC|$(stored PANE_VAR)|$(stored OLD_PANE_VAR)|NO_COLOR\$|OPENAI|CODEX_|OPENCODE_)"); do unset "$v"; done
# An empty home: the app's data folder, Claude Code's settings and the shells' dotfiles stay out
# of the runner's own.
HOME=$(mktemp -d)
export HOME TRUNKR_TEST_HOME="$HOME" SHELL=/bin/bash
unset XDG_CONFIG_HOME WAYLAND_DISPLAY
data=$HOME/data
work=$HOME/work
mkdir -p "$data" "$work/agent-run-scratch"
touch "$work/a.txt" "$work/b.txt"

npm install --prefix "$HOME/cc" --no-audit --no-fund "@anthropic-ai/claude-code@$CLAUDE_CODE" \
  "@openai/codex@$CODEX" "opencode-ai@$OPENCODE" \
  > "$out/npm.log" 2>&1 || { echo "npm install failed, see npm.log"; exit 1; }
agents=$HOME/cc/node_modules/.bin
"$agents/claude" --version | tee "$out/claude-version.txt"
{ "$agents/codex" --version; "$agents/opencode" --version; } | tee "$out/agents-version.txt"
# All programs of this system but Node.js: the PATH of the app and its panes, as on a computer
# without it. Every pane's shell has it, a login one too (a hand_off's helper starts in one).
# Codex and OpenCode start with a script for Node.js, so their panes get the whole PATH.
all=$PATH
nodeless=$HOME/nodeless
mkdir "$nodeless"
IFS=: read -ra dirs <<< "$all"
for dir in "${dirs[@]}"; do ln -s "$dir"/* "$nodeless/" 2>/dev/null; done
rm -f "$nodeless"/{node,nodejs,npm,npx,corepack}
printf 'export PATH="%s:%s"\n' "$agents" "$nodeless" | tee "$HOME/.profile" > "$HOME/.bashrc"

# Claude Code's first start asks about the theme, the folder's trust and a key from the
# environment: answered as the user would have, before, in its own settings file.
key=not-a-key-agent-run-0000
node -e '
  const [file, work, key] = process.argv.slice(1)
  require("fs").writeFileSync(file, JSON.stringify({
    hasCompletedOnboarding: true, theme: "dark", lastOnboardingVersion: "9.9.9", hasSeenAutoDefaultNudge: true,
    customApiKeyResponses: { approved: [key.slice(-20)], rejected: [] },
    projects: { [work]: { hasTrustDialogAccepted: true, hasCompletedProjectOnboarding: true } },
  }))' "$HOME/.claude.json" "$work" "$key"

# The plain permission mode (auto mode's check runs on Anthropic's server, which is not here) with
# Trunkr's tools allowed, as a user who trusts them would: Bash still asks (the helper's prompt).
mkdir -p "$HOME/.claude"
tools=$(stored TOOLS_PLUGIN)
cat > "$HOME/.claude/settings.json" <<EOF
{"permissions":{"defaultMode":"default","allow":["mcp__plugin_${tools}_$tools"]}}
EOF

# OpenCode on the fake model, as an OpenAI-compatible provider, with nothing to fetch: its plugin
# package goes into both of its config folders (its own and the one Trunkr names in its panes)
# now, as it would install it from npm at its start.
mkdir -p "$HOME/.config/opencode"
cat > "$HOME/.config/opencode/opencode.json" <<'EOF'
{"model":"fake/fake-model","autoupdate":false,"share":"disabled",
 "provider":{"fake":{"npm":"@ai-sdk/openai-compatible","name":"Fake",
  "options":{"baseURL":"http://127.0.0.1:8789/v1","apiKey":"not-a-key-agent-run"},
  "models":{"fake-model":{"name":"Fake"}}}}}
EOF
for dir in "$HOME/.config/opencode" "$data/opencode"; do
  npm install --prefix "$dir" --save-exact --no-audit --no-fund "@opencode-ai/plugin@$OPENCODE" \
    >> "$out/npm.log" 2>&1 || { echo "npm install failed, see npm.log"; exit 1; }
done

# Codex on the fake model through the Responses API, the folder trusted, and nothing of its own to
# fetch or report (updates, plugins, apps, analytics, telemetry). Its tip of the day it fetches
# whatever its config says: its pane has a fake proxy of its own (proxy-codex.jsonl).
mkdir -p "$HOME/.codex"
cat > "$HOME/.codex/config.toml" <<EOF
model = "fake-model"
model_provider = "fake"
check_for_update_on_startup = false

[model_providers.fake]
name = "Fake"
base_url = "http://127.0.0.1:8789/v1"
wire_api = "responses"

[projects."$work"]
trust_level = "trusted"

[features]
plugins = false
apps = false

[analytics]
enabled = false

[feedback]
enabled = false

[otel]
exporter = "none"
metrics_exporter = "none"
trace_exporter = "none"

[tui]
show_tooltips = false
EOF

cat > "$data/$(stored CONFIG_FILE)" <<'EOF'
{"settings":{"pulse":{"enabled":true},"agentTools":true,"agentToolsAllowAll":true,"discordPresence":true,"sounds":true,"titleBarCat":false}}
EOF

node "$here/model.mjs" 8789 "$out" > "$out/model.log" 2>&1 &
model=$!
sleep 1

node "$here/discord.mjs" "$HOME/discord-ipc-0" "$out" > "$out/discord.log" 2>&1 &
discord=$!
sleep 1

node "$here/proxy.mjs" 8790 "$out" > "$out/proxy.log" 2>&1 &
proxy=$!
node "$here/proxy.mjs" 8791 "$out" proxy-codex.jsonl > "$out/proxy-codex.log" 2>&1 &
proxy_codex=$!
node "$here/proxy.mjs" 8792 "$out" proxy-limit.jsonl > "$out/proxy-limit.log" 2>&1 &
proxy_limit=$!
sleep 1

export CI=1 TRUNKR_DISCORD_IPC=$HOME/discord-ipc-0 AGENT_RUN_OUT=$out
# Every request to another host goes to the fake proxy, which refuses and logs it.
for v in HTTPS_PROXY HTTP_PROXY ALL_PROXY https_proxy http_proxy all_proxy; do export "$v=http://127.0.0.1:8790"; done
export NO_PROXY=127.0.0.1,localhost no_proxy=127.0.0.1,localhost
export ANTHROPIC_BASE_URL=http://127.0.0.1:8789 ANTHROPIC_API_KEY=$key
export CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 DISABLE_AUTOUPDATER=1 DISABLE_TELEMETRY=1
export DISABLE_ERROR_REPORTING=1
# Claude Code's own first start would fetch its official plugin marketplace (seen by the proxy).
export CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL=1

cat > "$HOME/lead.sh" <<EOF
{ command -v node || echo none; } > "$out/node.txt"
cd "$work" && exec claude '[[scenario:lead]] Go.'
EOF
# The panes the lead starts with run_in_pane. `opencode run` (its turn, then it quits): its TUI
# waits on the terminal's answers to queries, which a script cannot see coming. It starts late, so
# that the lead still works when Discord's second presence goes out, 15 s after the first.
cat > "$HOME/opencode.sh" <<EOF
export PATH="$agents:$all" OPENCODE_DISABLE_MODELS_FETCH=1
cd "$work" && sleep 10 && exec opencode run '[[scenario:opencode]] Go.'
EOF
cat > "$HOME/codex.sh" <<EOF
export PATH="$agents:$all"
for v in HTTPS_PROXY HTTP_PROXY ALL_PROXY https_proxy http_proxy all_proxy; do
  export "\$v=http://127.0.0.1:8791"
done
cd "$work" && exec codex '[[scenario:codex]] Go.'
EOF

# The app with the lead agent in its pane; pictures along the way, ended once the lead is done or
# after its time.
cd "$work"
PATH="$here/bin:$nodeless" RUST_LOG=info "$app" --data-dir "$data" --run "bash $HOME/lead.sh" > "$out/app.log" 2>&1 &
pid=$!
shots=0
for second in $(seq 1 360); do
  sleep 1
  kill -0 "$pid" 2>/dev/null || { echo "the app exited early, see app.log" | tee -a "$out/summary.txt"; break; }
  if [ $((second % 20)) = 0 ]; then
    shots=$((shots + 1))
    import -window root "$out/$shots.png"
  fi
  grep -q '"say":"lead: done"' "$out/events.jsonl" && {
    # Time for the lead's Done (which must not sound) and for Discord's throttled last presence.
    sleep 5
    for _ in $(seq 1 15); do grep -q '4 Panes' "$out/discord.jsonl" && break; sleep 1; done
    import -window root "$out/done.png"
    break
  }
done
kill "$pid" 2>/dev/null
wait "$pid" 2>/dev/null
# What Codex leaves running after its TUI ended (its app server).
pkill -f "$HOME/.codex/" 2>/dev/null

# The switch at a limit: Claude Code's own login and the account "Work", told apart by their made-up
# tokens, in a home of its own. With a login Claude Code asks Anthropic's server whatever its settings
# say, so this start has a fake proxy of its own, which refuses it (proxy-limit.jsonl).
limited=$HOME/limited
work=$limited/work
mkdir -p "$work" "$limited/data" "$limited/.claude" "$out/limit"
cp "$HOME/.profile" "$HOME/.bashrc" "$limited/"
echo '{"permissions":{"defaultMode":"default"}}' > "$limited/.claude/settings.json"
node "$here/logins.mjs" "$limited" "$work" "$limited/$(stored HOME_DIR)/claude-profiles/work"
cat > "$limited/data/$(stored CONFIG_FILE)" <<EOF
{"settings":{"pulse":{"enabled":true},"discordPresence":false,"sounds":false,"titleBarCat":false},
 "claudeAccounts":[{"id":"work","name":"Work","kind":"login"}],
 "lastLayout":{"activeTab":0,"tabs":[{"title":"Limit","tree":{"type":"leaf","id":"pane-1","cwd":"$work"}}]}}
EOF
for v in HTTPS_PROXY HTTP_PROXY ALL_PROXY https_proxy http_proxy all_proxy; do export "$v=http://127.0.0.1:8792"; done
env -u ANTHROPIC_API_KEY HOME="$limited" TRUNKR_TEST_HOME="$limited" PATH="$nodeless" TRUNKR_DISCORD_OFF=1 RUST_LOG=info \
  timeout 400 "$app" --data-dir "$limited/data" --own-session --script "$here/limit.txt" --script-out "$out/limit" \
  > /dev/null 2> "$out/limit/app.log"
kill "$model" "$discord" "$proxy" "$proxy_codex" "$proxy_limit" 2>/dev/null

node "$here/check.mjs" "$out" | tee -a "$out/summary.txt"
exit "${PIPESTATUS[0]}"
