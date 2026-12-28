# The home of chat-sign-in.txt (run.sh): chat.txt's, with nobody signed in to the agent.
set -eu
bash "$(dirname "$0")/chat.sh" "$1"
touch "$HOME/signed-out"
