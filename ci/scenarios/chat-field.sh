# The home of chat-field.txt (run.sh): chat.txt's, with a saved prompt and more of a project.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bash "$here/chat.sh" "$1"
shop=$HOME/code/shop
mkdir -p "$shop/.github" "$(dirname "$1")/prompts"
echo 'on: push' > "$shop/.github/build.yml"
printf 'The build is red. Find the first error and fix it.\n' > "$(dirname "$1")/prompts/Fix the build.md"
