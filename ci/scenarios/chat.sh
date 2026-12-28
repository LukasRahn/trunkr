# The home of chat.txt (run.sh): the project Shop, whose agents open as a chat, and a made-up agent
# (bin/claude) in front of any real one.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
shop=$HOME/code/shop
mkdir -p "$shop/src" "$HOME/.local/bin"
printf 'one\ntwo\nthree\n' > "$shop/src/cart.txt"
echo new > "$shop/src/coupon.txt"
cp "$here/bin/claude" "$HOME/.local/bin/claude"
chmod +x "$HOME/.local/bin/claude"
# Its own Node.js: a pane's shell may not have the one this run has.
sed -i "1s|.*|#!$(command -v node)|" "$HOME/.local/bin/claude"
echo 'export PATH="$HOME/.local/bin:$PATH"' | tee "$HOME/.profile" > "$HOME/.bashrc"
echo '{"hasCompletedOnboarding":true}' > "$HOME/.claude.json"
cat > "$1" <<EOF
{"settings":{"discordPresence":false,"sounds":false,"titleBarCat":false,"agentChat":true,
  "defaultAgent":"claude"},
 "workspaces":[{"id":"shop","name":"Shop","rootCwd":"$shop","shell":"bash",
  "layout":{"type":"leaf","startCommand":"claude","chat":true}}]}
EOF
