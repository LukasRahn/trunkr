#!/usr/bin/env bash
# Agents in four states for screenshots of the agent UI (#760): each pane's program reports one
# state through OSC 7501, by its pane. Pulse must be on, so with the config input:
#   gh workflow run ci.yml --ref <branch> -f gui=true \
#     -f config='{"settings":{"pulse":{"enabled":true}}}' \
#     -f shots='--panes 4 --run <checkout>/scripts/gui-fake-agents.sh'
. "$(dirname "$0")/../ci/names.sh"
id=$(stored PANE_ID_VAR)
case "${!id}" in
  pane-1) s='blocked' ;;
  pane-2) s='working:title=RWRpdGluZyBtYWluLnJz' ;;
  pane-3) s='done' ;;
  *) s='idle' ;;
esac
printf '\033]7501;state=%s\033\\' "$s"
