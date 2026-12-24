#!/usr/bin/env bash
# Typed into a pane of the app by ci/library-run/run.sh: what the pane's Claude Code is given and
# what it sends. $1: the folder to write to.
out=$1
printf 'CLAUDE_CODE_PLUGIN_DIRS=%s\n' "${CLAUDE_CODE_PLUGIN_DIRS-<unset>}" > "$out/pane-env.txt"
claude -p hello --output-format json --no-session-persistence > "$out/pane-claude.json" 2>&1
echo "claude exit $?" | tee -a "$out/pane-env.txt"
tr ':' '\n' <<< "${CLAUDE_CODE_PLUGIN_DIRS-}"
