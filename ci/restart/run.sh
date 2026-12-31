#!/usr/bin/env bash
# run.sh <app binary> [case ...]: what run.mjs says, called as the other runs are.
set -eu
exec node "$(dirname "$0")/run.mjs" "$@"
