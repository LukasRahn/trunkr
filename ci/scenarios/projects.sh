# The home of projects.txt (run.sh): a repository with a worktree and two changes, and a folder
# without git, both projects of the config $1.
set -eu
shop=$HOME/code/shop
mkdir -p "$shop/src" "$HOME/code/notes"
cat > "$HOME/.gitconfig" <<'EOF'
[user]
	name = Mara Voss
	email = mara@example.test
EOF
cd "$shop"
git init -q -b main
echo '# Shop' > README.md
printf 'one\ntwo\nthree\n' > src/cart.txt
git add -A
git commit -q -m 'The first cart'
git worktree add -q -b fix/header "$HOME/code/shop-fix-header"
printf 'one\n2\nthree\n' > src/cart.txt
echo new > src/coupon.txt
cat > "$1" <<EOF
{"settings":{"discordPresence":false,"sounds":false,"titleBarCat":false},
 "workspaces":[{"id":"shop","name":"Shop","rootCwd":"$shop","shell":"bash"},
  {"id":"notes","name":"Notes","rootCwd":"$HOME/code/notes","shell":"bash"}]}
EOF
