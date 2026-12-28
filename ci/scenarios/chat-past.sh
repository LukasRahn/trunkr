# The home of chat-past.txt (run.sh): chat.txt's, with a chat of several days open in it.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bash "$here/chat.sh" "$1"
shop=$HOME/code/shop
cd "$shop"
git init -q
git checkout -q -b fix/coupons
git add src/cart.txt
git -c user.name=test -c user.email=test@example.test commit -q -m "The cart"
printf 'one\ntotal = sum(items) - coupon\nthree\n' > src/cart.txt
# Where the agent looks for it: the folder's path, every other sign a dash.
past=$HOME/.claude/projects/$(printf %s "$shop" | tr -c 'A-Za-z0-9' -)
mkdir -p "$past"
node "$here/bin/past" "$shop" "$past/22222222-2222-4333-8444-555555555555.jsonl"
cat > "$1" <<EOF
{"settings":{"discordPresence":false,"sounds":false,"titleBarCat":false,"agentChat":true,
  "defaultAgent":"claude"},
 "workspaces":[{"id":"shop","name":"Shop","rootCwd":"$shop","shell":"bash"}],
 "lastLayout":{"activeTab":0,"tabs":[{"title":"Shop","workspaceId":"shop","openRoot":"$shop",
  "tree":{"type":"leaf","id":"pane-1","cwd":"$shop","shell":"bash","startCommand":"claude",
   "chat":true,"agentSession":"22222222-2222-4333-8444-555555555555"}}]}}
EOF
