# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Shared shell helpers of the reproducible-build scripts (design 8.3).
#
#   . "$ROOT/packaging/repro/lib.sh"
#
# POSIX sh. Source it; do not run it. It sets no shell options and writes nothing.
#
#   hash_of <file>                  prints the SHA-256 of the file, 64 hex digits, nothing else
#   sums_write <dir> <file>...      writes <dir>/SHA256SUMS; the files are names relative to <dir>
#
# Why not call sha256sum directly: Git Bash prints "<hash> *<file>", macOS has only shasum, and
# the text of SHA256SUMS must be the same on every system so that the compare step can read it.

hash_of() {
  # A missing file, a folder or an unreadable file is an error, never an empty hash.
  [ -f "$1" ] && [ -r "$1" ] || return 1
  _ho_h=$({ if command -v sha256sum >/dev/null 2>&1; then sha256sum; else shasum -a 256; fi; } <"$1" | cut -d' ' -f1) || return 1
  case $_ho_h in '' | *[!0-9a-f]*) return 1 ;; esac
  [ "${#_ho_h}" -eq 64 ] || return 1
  printf '%s\n' "$_ho_h"
}

# Each line is "<hash>  <name>" (two spaces), sorted in the C locale. A file that cannot be read
# stops the function with a non-zero status; the file is never written half empty and called good.
sums_write() {
  _sw_dir=$1
  shift
  [ "$#" -gt 0 ] || { echo "sums_write: no file given" >&2; return 1; }
  _sw_tmp=$(mktemp) || return 1
  for _sw_f in "$@"; do
    _sw_h=$(hash_of "$_sw_dir/$_sw_f") || { rm -f "$_sw_tmp"; return 1; }
    [ "${#_sw_h}" -eq 64 ] || { echo "sums_write: no hash for $_sw_f" >&2; rm -f "$_sw_tmp"; return 1; }
    printf '%s  %s\n' "$_sw_h" "$_sw_f" >>"$_sw_tmp"
  done
  LC_ALL=C sort "$_sw_tmp" >"$_sw_dir/SHA256SUMS" || { rm -f "$_sw_tmp"; return 1; }
  rm -f "$_sw_tmp"
}
