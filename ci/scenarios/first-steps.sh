#!/usr/bin/env bash
# The home of the scenario first-steps: two agents that are only found, never started.
set -euo pipefail

mkdir -p "$HOME/.local/bin"
for agent in claude codex; do
  printf '#!/bin/sh\nexit 0\n' > "$HOME/.local/bin/$agent"
  chmod +x "$HOME/.local/bin/$agent"
done
