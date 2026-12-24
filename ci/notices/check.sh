#!/usr/bin/env bash
# THIRD-PARTY-NOTICES.txt against Cargo.lock (#776). cargo-about, pinned by hash as cargo-audit is,
# writes the notices for exactly the locked crates, offline (only the crates' own files, so the
# same lockfile always gives the same file); the check fails when the checked-in file differs.
# The file it wrote is left in $NOTICES_OUT for the job's artifact: commit that one as it is.
# It runs in CI only, never in a release job: the release copies the checked-in file.
# Usage: bash ci/notices/check.sh
set -euo pipefail

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
root=$(cd -- "$here/../.." && pwd)
tmp=${RUNNER_TEMP:-$(mktemp -d)}
out=${NOTICES_OUT:-$tmp/notices}
name=cargo-about-0.9.3-x86_64-unknown-linux-musl
archive=$tmp/$name.tar.gz

cd "$root"
# cargo-about leaves out a crate whose manifest says `publish = false` (about.toml's `private`,
# meant for the workspace's own): only a git or a path dependency could be one, so look at them
# first. A path one (a vendored crate, a `[patch]` to a path) has no source, as the workspace's own.
if grep -q '^source = "git+' Cargo.lock; then
  echo "::error::Cargo.lock has a git dependency: check that it is in the notices, then let this through"
  exit 1
fi
sourceless=$(awk '$0 == "[[package]]" { if (n != "" && !s) print n; n = ""; s = 0 }
  /^name = / { n = $3 } /^source = / { s = 1 } END { if (n != "" && !s) print n }' Cargo.lock |
  tr -d '"' | LC_ALL=C sort)
# The workspace's own crates, and the ones vendored with a patch (`vendor/<crate>/`, #1005), which
# the notices name as the crates.io crate they are a copy of.
vendored=$(for manifest in vendor/*/Cargo.toml; do
  sed -n '/^\[package\]/,/^\[/s/^name = "\(.*\)"/\1/p' "$manifest"
done)
own=$({
  cargo metadata --format-version 1 --no-deps --locked | python3 -c \
    'import json, sys; print(*(p["name"] for p in json.load(sys.stdin)["packages"]), sep=chr(10))'
  printf '%s\n' "$vendored"
} | sed '/^$/d' | LC_ALL=C sort)
if [ "$sourceless" != "$own" ]; then
  echo "::error::Cargo.lock has a path dependency outside the workspace: check that it is in the notices, then let this through"
  exit 1
fi

# The AppImage runtime's section of notices.hbs (#853) names the libraries of the release
# ci/linux/appimage.sh pins.
runtime=$(sed -n 's|.*/type2-runtime/releases/download/\([^/]*\)/.*|\1|p' ci/linux/appimage.sh)
if [ -z "$runtime" ] || ! grep -qF "type2-runtime release $runtime" ci/notices/notices.hbs; then
  echo "::error::ci/linux/appimage.sh pins type2-runtime ${runtime:-(none found)}: update the AppImage runtime section of ci/notices/notices.hbs (its release, its libraries and their versions)"
  exit 1
fi

# The Rust standard library's part (#853), for the toolchain rust-toolchain.toml pins, which the
# Rust section of notices.hbs names by hand: the crates std links into a program on the targets of
# about.toml (crates.io's, and the Rust tree's own under a licence other than the tree's), each
# crates.io crate's copyright lines, the files the toolchain lists with a notice of their own, and
# compiler_builtins' licence files.
# A toolchain bump that changes any of them fails here. rust-src brings std's sources and its
# crates.io crates (vendored), so cargo reads them offline; RUSTC_BOOTSTRAP lets a stable cargo
# read std's manifests, and the features are those the toolchain's own std is built with.
rustup component add rust-src
sysroot=$(rustc --print sysroot)
lib=$sysroot/lib/rustlib/src/rust/library
targets=$(sed -n '/^targets = \[/,/^\]/s/^ *"\([^"]*\)".*/\1/p' ci/notices/about.toml)
: > "$tmp/std-tree"
for target in $targets; do
  RUSTC_BOOTSTRAP=1 cargo tree --manifest-path "$lib/Cargo.toml" --locked --offline \
    --config "source.crates-io.replace-with='vendored-sources'" \
    --config "source.vendored-sources.directory='$lib/vendor'" \
    -p std -F backtrace,panic-unwind --target "$target" -e normal \
    --prefix none --no-dedupe -f '{p}|{l}' >> "$tmp/std-tree"
done
# Lines `name vX.Y.Z|licence`; a crate of the Rust tree has ` (path)` after its version.
LC_ALL=C sort -u "$tmp/std-tree" | awk -F'|' '{ split($1, p, " "); sub(/^v/, "", p[2]) }
  $1 !~ / \(/ || ($2 != "" && $2 != "MIT OR Apache-2.0") { print "  " p[1] " " p[2] ": " $2 }' \
  > "$tmp/std-want"
# Each crates.io crate's copyright lines: of any of its licence files, but the Apache License's
# template line.
LC_ALL=C sort -u "$tmp/std-tree" | awk -F'|' '$1 !~ / \(/ { split($1, p, " "); sub(/^v/, "", p[2]); print p[1], p[2] }' |
  while read -r crate version; do
    dir=$lib/vendor/$crate-$version
    [ -d "$dir" ] || { echo "$crate: no vendored copy in $dir"; continue; }
    find "$dir" -maxdepth 1 -type f \( -iname 'licen[cs]e*' -o -iname 'copying*' -o -iname 'unlicense*' \) \
      -exec cat {} + | tr -d '\r' | grep '^Copyright' | grep -vF '[yyyy]' | sed "s/^/$crate: /" || true
  done >> "$tmp/std-want"
grep -E '^  [A-Za-z0-9_-]+ [0-9][^ ]*: |^[A-Za-z0-9_-]+: Copyright ' ci/notices/notices.hbs |
  LC_ALL=C sort > "$tmp/std-named"
if ! diff -u <(LC_ALL=C sort -u "$tmp/std-want") "$tmp/std-named"; then
  echo "::error::the Rust section of ci/notices/notices.hbs does not name the standard library's crates as above (- is what it should say)"
  exit 1
fi
# What the toolchain lists apart from the Rust project's notice. The Rust section carries what of
# it is in a program for these targets (not fuchsia.rs); a new list needs a new look, then its sum.
intree=$(sed -n '/<h2 id="in-tree-files">/,/<h2 id="out-of-tree-dependencies">/p' \
  "$sysroot/share/doc/rust/COPYRIGHT-library.html" |
  grep -E '<b>(File/Directory|License|Copyright):' | sed 's/<[^>]*>//g; s/^ *//')
if [ "$(printf '%s\n' "$intree" | sha256sum | cut -d' ' -f1)" != bebb09f9021be83eaf3ac7644d53151a59833d3d76be3c383afeb947bcf9d79a ]; then
  printf '%s\n' "$intree"
  echo "::error::the toolchain lists other files with a notice of their own (above): update the Rust section of ci/notices/notices.hbs, then this sum"
  exit 1
fi
# compiler_builtins' third-party notices (compiler-rt's, libm's), which that list leaves out.
builtins=$lib/compiler-builtins
if [ "$(cat "$builtins/LICENSE.txt" "$builtins/libm/LICENSE.txt" | tr -d '\r' | sha256sum | cut -d' ' -f1)" != 118046f04ccdcd38cd13ad426b72b52308628a7b773be310e3f0fa30f46aac97 ]; then
  echo "::error::$builtins/LICENSE.txt or its libm/LICENSE.txt changed: update the Rust section of ci/notices/notices.hbs, then this sum"
  exit 1
fi

curl -fsSL --retry 3 "https://github.com/EmbarkStudios/cargo-about/releases/download/0.9.3/$name.tar.gz" -o "$archive"
printf '%s  %s\n' 3ad1e94ea1e63d69d1961f4fb15ccbbe9575d906111f96d2cb4dce6df48f71b4 "$archive" | sha256sum -c -
tar -xzf "$archive" -C "$tmp"

# Every platform's crates, so the offline run finds each one's files.
cargo fetch --locked
# wayland-protocols-plasma's protocol files (#853): about.toml names each one's licence and
# holders. A version with other files or SPDX lines fails here until those entries follow.
plasma=$(cargo metadata --format-version 1 --locked --offline | python3 -c \
  'import json, sys; [print(p["manifest_path"]) for p in json.load(sys.stdin)["packages"] if p["name"] == "wayland-protocols-plasma"]')
spdx=$(cd "$(dirname "$plasma")/plasma-wayland-protocols/src/protocols" &&
  { printf '%s\n' *.xml; grep -H 'SPDX-' -- *.xml | sed 's/:[[:space:]]*/: /'; } | LC_ALL=C sort)
if [ "$(printf '%s\n' "$spdx" | sha256sum | cut -d' ' -f1)" != 91910072a9730b43046d16af39e47c234e2e3fec1701f2dd441ec7f036c345ad ]; then
  printf '%s\n' "$spdx"
  echo "::error::wayland-protocols-plasma's protocol files are these (above): update its entries in ci/notices/about.toml, then this sum"
  exit 1
fi
mkdir -p "$out"
# Every feature: the Linux packages build the browser pane's WebKit (`manifold/webkit`).
if ! "$tmp/$name/cargo-about" generate --frozen --workspace --all-features --fail \
  -c ci/notices/about.toml -o "$tmp/notices-raw.txt" ci/notices/notices.hbs 2> "$tmp/about.log"; then
  cat "$tmp/about.log" >&2
  exit 1
fi
cat "$tmp/about.log" >&2
# A warning is a licence cargo-about had to guess (a clarification whose files changed, a config
# for a crate the lockfile no longer has): fix ci/notices/about.toml rather than ship the guess.
if grep -qi 'warn' "$tmp/about.log"; then
  echo "::error::cargo-about warned (above): fix ci/notices/about.toml"
  exit 1
fi
# Some crates' licence files end their lines in CR LF: one kind of line end, as git stores it.
tr -d '\r' < "$tmp/notices-raw.txt" > "$out/THIRD-PARTY-NOTICES.txt"
# A vendored crate is in the notices as the crate it copies (cargo-about leaves one out that says
# `publish = false`).
for name in $vendored; do
  if ! grep -qE "^  $name [0-9]" "$out/THIRD-PARTY-NOTICES.txt"; then
    echo "::error::vendor/ holds $name, which the notices do not name"
    exit 1
  fi
done
# The diff stays out of $out: the artifact is only the file to commit.
if ! diff -u THIRD-PARTY-NOTICES.txt "$out/THIRD-PARTY-NOTICES.txt" > "$tmp/notices.diff"; then
  head -n 80 "$tmp/notices.diff"
  echo "::error::THIRD-PARTY-NOTICES.txt does not match Cargo.lock: commit the file of" \
    "gh run download ${GITHUB_RUN_ID:-<run>} -n third-party-notices, as it is"
  exit 1
fi
# Nothing to hand over: a failed test's artifact would otherwise look like a mismatch.
rm -f "$out/THIRD-PARTY-NOTICES.txt"
echo "THIRD-PARTY-NOTICES.txt matches Cargo.lock"
