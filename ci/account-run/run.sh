#!/usr/bin/env bash
# The account run (#1006) under a virtual display (docs/development.md: how to play it). Not for a
# desktop: its keystore would be the user's.
#
#   xvfb-run -a -s "-screen 0 1280x800x24" bash ci/account-run/run.sh <app binary>
#
# The app (a debug build: it takes TRUNKR_API_URL and TRUNKR_AUTH_PUBKEY) against the fake
# account API (api.mjs, 127.0.0.1 only, mails into a sink), each start a `--script` scenario
# (scenarios/) in a D-Bus session with a GNOME Keyring of its own device, as
# scripts/keyring-test.sh runs one:
#   - account: sign up, sign out, sign in, a new password with the mailed code, delete the account;
#   - two devices, A and B, on one account (made and confirmed here, as its mail's link would):
#     A sets sync up, B joins; A changes a synced setting, a project and a theme file, all reach B; B
#     switches "Theme files" off, and A's next change to its theme file does not reach B.
# Every request to another host goes to a proxy that refuses and logs it (ci/agent-run/proxy.mjs).
#
# Writes account-run/: each start's lines, pictures and log, the API's api.jsonl and mail.jsonl,
# summary.txt. Exit 1: a check failed.
set -uo pipefail
app=$(realpath "$1")
here=$(cd "$(dirname "$0")" && pwd)
out=$PWD/account-run
rm -rf "$out"
mkdir -p "$out"
: > "$out/api.jsonl"
: > "$out/mail.jsonl"
: > "$out/proxy.jsonl"
: > "$out/starts.txt"

for tool in dbus-run-session gnome-keyring-daemon curl; do
  command -v "$tool" >/dev/null || {
    echo "$tool is missing"
    exit 1
  }
done

# Nothing of the shell that started this run reaches the app: a session's Claude Code, Trunkr or
# keystore settings.
. "$here/../names.sh"
config=$(stored CONFIG_FILE)
for v in $(compgen -e | grep -E "^(CLAUDE|ANTHROPIC|$(stored PANE_VAR)|$(stored OLD_PANE_VAR)|OPENAI|DBUS_|GNOME_KEYRING|KDE_)"); do unset "$v"; done
unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_RUNTIME_DIR DESKTOP_SESSION WAYLAND_DISPLAY
root=$(mktemp -d)

node "$here/api.mjs" 8793 "$out" > "$out/api.log" 2>&1 &
api=$!
node "$here/../agent-run/proxy.mjs" 8794 "$out" > "$out/proxy.log" 2>&1 &
proxy=$!
for _ in $(seq 1 50); do [ -s "$out/pubkey.b64" ] && break; sleep 0.2; done
base=http://127.0.0.1:8793

# The value `$2` of the last mail to `$1` (mailbox.mjs), up to 10 s after it was asked for.
mail_value() {
  for _ in $(seq 1 50); do
    node "$here/mailbox.mjs" "$out/mail.jsonl" "$1" "$2" && return 0
    sleep 0.2
  done
  return 1
}

export TRUNKR_API_URL=$base TRUNKR_AUTH_PUBKEY=$(cat "$out/pubkey.b64") TRUNKR_DISCORD_OFF=1 CI=1
for v in HTTPS_PROXY HTTP_PROXY ALL_PROXY https_proxy http_proxy all_proxy; do export "$v=http://127.0.0.1:8794"; done
export NO_PROXY=127.0.0.1,localhost no_proxy=127.0.0.1,localhost

# One start of the app on device `$1` (a home, a data folder and a keyring of its own) with the
# scenario `$2`, into `$out/$3`. Its exit code, also in starts.txt.
play() {
  local device=$1 file=$here/scenarios/$2 dir=$out/$3 home=$root/$1 status
  mkdir -p "$dir/values" "$home/data" "$home/r"
  chmod 700 "$home/r"
  if [ ! -f "$home/data/$config" ]; then
    cat > "$home/data/$config" <<'EOF'
{"settings":{"titleBarCat":false,"discordPresence":false,"sounds":false},"ui":{"syncOn":["themes"]}}
EOF
  fi
  # A GNOME desktop, so the keystore is the Secret Service (never KWallet), in a short runtime
  # folder: the keyring's control socket must fit a sockaddr. The same password every start
  # opens the device's keyring again.
  HOME=$home TRUNKR_TEST_HOME=$home SHELL=/bin/bash RUST_LOG=info XDG_CURRENT_DESKTOP=GNOME XDG_RUNTIME_DIR=$home/r \
    XDG_DATA_HOME=$home/xdg APP=$app \
    dbus-run-session -- bash -c '
      mkdir -p "$XDG_DATA_HOME/keyrings"
      printf throwaway | gnome-keyring-daemon --unlock --components=secrets \
        --control-directory="$XDG_RUNTIME_DIR/keyring" >/dev/null
      timeout 1200 "$APP" --data-dir "$HOME/data" --script "$1" --script-out "$2" > /dev/null 2> "$2/app.log"
      status=$?
      kill "$(cat "$XDG_RUNTIME_DIR/keyring/pid" 2>/dev/null)" 2>/dev/null
      exit $status
    ' _ "$file" "$dir"
  status=$?
  echo "$3 $status" | tee -a "$out/starts.txt"
  return $status
}

# --- The account flows. The reset code goes from the mail sink to the scenario, as a user types
# it from the mail.
mkdir -p "$out/account/values"
(
  for _ in $(seq 1 1200); do
    code=$(node "$here/mailbox.mjs" "$out/mail.jsonl" flow@example.test code 2>/dev/null) \
      && { printf '%s' "$code" > "$out/account/values/reset-code"; exit 0; }
    sleep 0.5
  done
) &
watcher=$!
play flow account.txt account
kill "$watcher" 2>/dev/null

# --- Two devices on one account. The account is made here and its address confirmed through its
# mail's link (the page's form, with the password), as the user would in a browser.
curl -sf -X POST "$base/v1/register" -H 'content-type: application/json' \
  -d '{"email":"sync@example.test","password":"sync-pass-1234","username":"syncrunner"}' > /dev/null \
  || echo "::error::the sync account could not be made"
link=$(mail_value sync@example.test link)
curl -sf -X POST "$base/v1/email/confirm" --data-urlencode "t=${link#*t=}" \
  --data-urlencode password=sync-pass-1234 > "$out/confirm.txt" \
  || echo "::error::the sync account's address could not be confirmed"

a=$root/a/data
b=$root/b/data
# A change on device A while its app is closed, as the app would leave it: the synced setting
# `fontSize`, the project "Runner" and the theme file `runner.json`.
change_a() {
  node -e '
    const fs = require("fs")
    const [dir, name, size, label] = process.argv.slice(1)
    const file = dir + "/" + name
    const config = JSON.parse(fs.readFileSync(file, "utf8"))
    config.settings = { ...config.settings, fontSize: Number(size) }
    config.workspaces = [{ id: "runner", name: "Runner", rootCwd: "/tmp" }]
    fs.writeFileSync(file, JSON.stringify(config))
    fs.mkdirSync(dir + "/themes", { recursive: true })
    fs.writeFileSync(dir + "/themes/runner.json",
      JSON.stringify({ name: label, base: "graphite", chrome: { bg: "#102030" } }, null, 2) + "\n")
  ' "$a" "$config" "$1" "$2"
}

play a setup-a.txt a-setup
play b join-b.txt b-join
change_a 17 "Runner one"
cp "$a/themes/runner.json" "$out/theme-one.json"
play a round.txt a-round-1
play b round-b-off.txt b-round-1
cp "$b/$config" "$out/b-config-1.json"
cp "$b/themes/runner.json" "$out/b-theme-1.json" 2>/dev/null
change_a 19 "Runner two"
cp "$a/themes/runner.json" "$out/theme-two.json"
play a round.txt a-round-2
# A third device joins after that round: it has A's second theme, so that change was pushed and
# check 3 tests B's switch, not a push that never happened.
play c join-b.txt c-join
cp "$root/c/data/themes/runner.json" "$out/c-theme.json" 2>/dev/null
play b round.txt b-round-2
cp "$b/$config" "$out/b-config-2.json"
cp "$b/themes/runner.json" "$out/b-theme-2.json" 2>/dev/null

kill "$api" "$proxy" 2>/dev/null
node "$here/check.mjs" "$out" | tee "$out/summary.txt"
exit "${PIPESTATUS[0]}"
