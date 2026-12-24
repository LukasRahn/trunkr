#!/usr/bin/env bash
# The secrets crate against a real Secret Service on Linux: runs each ignored test of
# crates/secrets/tests/real_keyring.rs in a throwaway D-Bus session with a GNOME Keyring of its
# own (fresh, unlocked, in a temp folder), so the user's keyring is never touched.
#
# Needs dbus-daemon (dbus-run-session) and gnome-keyring:
#   scripts/keyring-test.sh
set -euo pipefail
cd "$(dirname "$0")/.."

cargo test -p manifold_secrets --test real_keyring --no-run
tests=$(cargo test -q -p manifold_secrets --test real_keyring -- --ignored --list 2>/dev/null |
  sed -n 's/: test$//p')
[ -n "$tests" ] || { echo "no tests found" >&2; exit 1; }

for test in $tests; do
  root=$(mktemp -d)
  # A short runtime folder: the keyring's control socket path must fit a sockaddr.
  # A GNOME desktop for this process too: on KDE the crate would ask KWallet instead.
  env -u DBUS_SESSION_BUS_ADDRESS -u GNOME_KEYRING_CONTROL \
    -u KDE_SESSION_VERSION -u KDE_FULL_SESSION -u DESKTOP_SESSION XDG_CURRENT_DESKTOP=GNOME \
    XDG_RUNTIME_DIR="$root" XDG_DATA_HOME="$root/data" HOME="$root/home" \
    CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" \
    MANIFOLD_TEST_KEYRING=throwaway \
    dbus-run-session -- bash -c '
      mkdir -p "$HOME" "$XDG_DATA_HOME/keyrings"
      printf throwaway | gnome-keyring-daemon --unlock --components=secrets \
        --control-directory="$XDG_RUNTIME_DIR/keyring" >/dev/null
      status=0
      cargo test -q -p manifold_secrets --test real_keyring -- --ignored --exact "$1" || status=$?
      kill "$(cat "$XDG_RUNTIME_DIR/keyring/pid" 2>/dev/null)" 2>/dev/null || true
      exit $status
    ' _ "$test" || { rm -rf "$root"; echo "FAILED: $test" >&2; exit 1; }
  rm -rf "$root"
done
echo "real keyring: all passed"
