#!/usr/bin/env bash
# The secrets crate against a real KWallet on KDE: runs each ignored test of
# crates/secrets/tests/real_kwallet.rs in a throwaway D-Bus session with a wallet daemon of its own
# (offscreen, its wallet in a temp folder), so the user's wallet is never touched.
#
# KDE 5 (the default) has kwalletd5 hold the wallet. On KDE 6 Chromium talks to kwalletd6, which
# since KWallet 6.x hands every call to ksecretd, the session's Secret Service: so the wallet is
# opened in ksecretd first, as pam_kwallet does at a login, and kwalletd6 starts after that (it
# reads ksecretd's wallets when it starts).
#
# Needs dbus-daemon (dbus-run-session) and gdbus; for KDE 5 kwalletd5
# (Ubuntu 24.04: libkf5wallet-bin), for KDE 6 ksecretd and kwalletd6 (Ubuntu 26.04: kwallet6, and
# libqca-qt6-plugins, without which ksecretd has no Secret Service sessions):
#   scripts/kwallet-test.sh [5|6]
set -euo pipefail
cd "$(dirname "$0")/.."

version=${1:-5}
case "$version" in
5 | 6) ;;
*) echo "usage: $0 [5|6]" >&2; exit 2 ;;
esac

cargo test -p manifold_secrets --test real_kwallet --no-run
tests=$(cargo test -q -p manifold_secrets --test real_kwallet -- --ignored --list 2>/dev/null |
  sed -n 's/: test$//p')
[ -n "$tests" ] || { echo "no tests found" >&2; exit 1; }

for test in $tests; do
  root=$(mktemp -d)
  mkdir -p "$root/home/.config" "$root/home/.local/share"
  enabled=true
  case "$test" in disabled_*) enabled=false ;; esac
  # No first-use wizard and no prompt: a dialog would wait forever offscreen.
  cat >"$root/home/.config/kwalletrc" <<RC
[Wallet]
Enabled=$enabled
First Use=false
Use One Wallet=true
Close When Idle=false
Default Wallet=kdewallet
Local Wallet=kdewallet
RC
  # 56 bytes, the size of the hash pam_kwallet hands over: creates and opens the wallet.
  hash="[$(for i in $(seq 0 55); do printf 'byte 0x%02x, ' $((i * 7 % 256)); done | sed 's/, $//')]"
  create=1
  case "$test" in no_wallet_* | disabled_*) create=0 ;; esac
  env -u DBUS_SESSION_BUS_ADDRESS -u DESKTOP_SESSION -u KDE_FULL_SESSION \
    XDG_RUNTIME_DIR="$root" HOME="$root/home" XDG_CONFIG_HOME="$root/home/.config" \
    XDG_DATA_HOME="$root/home/.local/share" XDG_CACHE_HOME="$root/home/.cache" \
    XDG_STATE_HOME="$root/home/.local/state" QT_QPA_PLATFORM=offscreen \
    XDG_CURRENT_DESKTOP=KDE KDE_SESSION_VERSION="$version" \
    CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" \
    MANIFOLD_TEST_KWALLET=throwaway \
    dbus-run-session -- bash -c '
      test=$1 version=$4
      kwalletd=(--session --dest "org.kde.kwalletd$version" --object-path "/modules/kwalletd$version")
      # Who holds the wallet: kwalletd5 itself, or ksecretd (started under this name) behind
      # kwalletd6.
      if [ "$version" = 6 ]; then
        holder=(--session --dest org.kde.secretservicecompat --object-path /ksecretd)
      else
        holder=("${kwalletd[@]}")
      fi
      # D-Bus starts a daemon on the first call. Switched off, a daemon ends at that call: nothing
      # to wait for then.
      up() {
        case "$test" in disabled_*) return ;; esac
        for _ in $(seq 100); do
          gdbus call "$@" --method org.kde.KWallet.networkWallet >/dev/null 2>&1 && return
          sleep 0.1
        done
      }
      up "${holder[@]}"
      if [ "$2" = 1 ]; then
        gdbus call "${holder[@]}" --method org.kde.KWallet.pamOpen kdewallet "$3" 0 >/dev/null
        for _ in $(seq 100); do
          [ "$(gdbus call "${holder[@]}" --method org.kde.KWallet.isOpen kdewallet)" = "(true,)" ] &&
            break
          sleep 0.1
        done
      fi
      [ "$version" = 5 ] || up "${kwalletd[@]}"
      status=0
      # A prompt would wait forever offscreen: end the test instead (a test that opens the wallet
      # where it must not, for one).
      timeout 120 cargo test -q -p manifold_secrets --test real_kwallet -- --ignored --exact "$1" ||
        status=$?
      # By the PIDs this bus names, never by name: that would end a real daemon of the desktop.
      for name in "org.kde.kwalletd$version" org.kde.secretservicecompat org.kde.ksecretd; do
        pid=$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
          --method org.freedesktop.DBus.GetConnectionUnixProcessID "$name" 2>/dev/null |
          sed -n "s/^(uint32 \([0-9]*\),)$/\1/p") || true
        [ -z "$pid" ] || kill "$pid" 2>/dev/null || true
      done
      exit $status
    ' _ "$test" "$create" "$hash" "$version" || { rm -rf "$root"; echo "FAILED: $test" >&2; exit 1; }
  rm -rf "$root"
done
echo "real kwallet $version: all passed"
