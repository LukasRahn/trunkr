# For the scripts that touch what the app stored: `stored DATA_DIR` prints that constant's text from
# crates/core/src/names.rs, the one place such a name is written. Source this file.
stored() {
  local text
  text=$(sed -n "s/^pub const $1: &str = \"\(.*\)\";.*/\1/p" \
    "$(dirname "${BASH_SOURCE[0]}")/../crates/core/src/names.rs")
  [ -n "$text" ] || { echo "names.sh: no $1 in names.rs" >&2; return 1; }
  printf '%s' "$text"
}
