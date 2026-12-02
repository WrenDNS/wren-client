#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Compares the output of two builds of the same commit and says why they differ (design 8.3).
#
#   sh packaging/repro/compare.sh <set> <dir-a> <dir-b>
#
# Sets: linux-x86_64, windows-x86_64, macos-universal, sbom.
# Inputs: the two output folders, as the CI jobs store them (variant a and variant b).
# Exit 0: the two builds are identical. Exit 1: a build is not reproducible or a folder is wrong.
# Exit 2: wrong use of the script.
#
# Each set has a fixed list of required files and a short list of allowed extras. Any other file
# is an error, so a new output cannot slip past the check. These rules must all hold:
#   - both folders exist and hold every required file;
#   - neither folder holds a file that is not required and not allowed, and both hold the same files;
#   - at least one file was compared;
#   - every SHA256SUMS line looks like "<64 lower-case hex digits>, two spaces, <name>";
#   - every listed file exists and has the listed hash, and every program file is listed;
#   - every file is byte-equal in a and b, except build-info.txt and runner.txt, which differ by
#     design (they name the machine and the paths);
#   - for the three program sets, the "--remap-path-prefix" lines of the two build-info.txt files
#     differ. If they are equal, variant b did not change the paths, and the test proves nothing.
#
# The script does not use "sha256sum -c": on BSD it returns 0 for a malformed or an empty list.
# It reads each hash with hash_of from lib.sh instead, so it works on Linux, macOS and Git Bash.
#
# On a difference it prints both hashes, both sizes, the number of differing bytes, the first 20
# of them, and a diff of build-info.txt and runner.txt. When GITHUB_STEP_SUMMARY is set it also
# appends a markdown table to that file.

here=$(cd "$(dirname "$0")" && pwd -P) || exit 2
. "$here/lib.sh"

if [ "$#" -ne 3 ]; then
  echo "usage: compare.sh <linux-x86_64|windows-x86_64|macos-universal|sbom> <dir-a> <dir-b>" >&2
  exit 2
fi
set_name=$1
dir_a=$2
dir_b=$3

# Fixed lists. Names are relative to the folder and hold no space.
#   required  every file must exist on both sides
#   sums      the SHA256SUMS files (also required)
#   programs  files that must be listed in the SHA256SUMS of their own folder
#   remap     "yes" when build-info.txt must show that variant b changed the paths
case $set_name in
  linux-x86_64)
    required="work/wren work/SHA256SUMS work/build-info.txt 0.0.0/wren_0.0.0_amd64.unsigned.deb 0.0.0/wren-0.0.0-1.x86_64.unsigned.rpm 0.0.0/SHA256SUMS"
    sums="work/SHA256SUMS 0.0.0/SHA256SUMS"
    programs="work/wren 0.0.0/wren_0.0.0_amd64.unsigned.deb 0.0.0/wren-0.0.0-1.x86_64.unsigned.rpm"
    info="work/build-info.txt"
    remap=yes
    ;;
  windows-x86_64)
    required="wren.exe wren_msi_ca.dll SHA256SUMS build-info.txt"
    sums="SHA256SUMS"
    programs="wren.exe wren_msi_ca.dll"
    info="build-info.txt"
    remap=yes
    ;;
  macos-universal)
    required="wren thin/aarch64/wren thin/x86_64/wren SHA256SUMS build-info.txt"
    sums="SHA256SUMS"
    programs="wren thin/aarch64/wren thin/x86_64/wren"
    info="build-info.txt"
    remap=yes
    ;;
  sbom)
    programs="wren_x86_64-unknown-linux-gnu.cdx.json wren_x86_64-pc-windows-msvc.cdx.json wren-msi-ca_x86_64-pc-windows-msvc.cdx.json wren_aarch64-apple-darwin.cdx.json wren_x86_64-apple-darwin.cdx.json"
    required="$programs SHA256SUMS"
    sums="SHA256SUMS"
    info=""
    remap=no
    ;;
  *)
    echo "compare.sh: unknown set '$set_name'" >&2
    exit 2
    ;;
esac

tmp=$(mktemp -d) || exit 2
trap 'rm -rf "$tmp"' EXIT
failures=0
compared=0
differed=0

bad() {
  failures=$((failures + 1))
  echo "compare: FAIL: $*" >&2
}

# is_allowed <name>: true for a file that may exist without being required.
is_allowed() {
  case $1 in
    runner.txt | NOT-A-RELEASE.txt) return 0 ;;
  esac
  if [ "$set_name" = linux-x86_64 ]; then
    case $1 in
      work/hicolor/*/apps/wren.png)
        mid=${1#work/hicolor/}
        mid=${mid%/apps/wren.png}
        case $mid in */*) return 1 ;; esac
        return 0
        ;;
    esac
  fi
  return 1
}

is_required() {
  for _r in $required; do
    [ "$_r" = "$1" ] && return 0
  done
  return 1
}

# Not byte-compared: these differ between a and b by design.
is_by_design() {
  case ${1##*/} in
    build-info.txt | runner.txt) return 0 ;;
  esac
  return 1
}

# list_files <side> <dir>: writes the sorted list of regular files to $tmp/list-<side>.
list_files() {
  # Every entry that is not a folder is listed, so a symlink cannot hide. find has its own
  # line: in a pipe its failure (an unreadable subfolder) would be lost.
  if ! (cd "$2" && find . ! -type d >"$tmp/raw-$1"); then
    bad "cannot list every file of $1: $2"
  fi
  sed 's,^\./,,' "$tmp/raw-$1" | LC_ALL=C sort >"$tmp/list-$1"
}

# check_side <side> <dir>: required and unexpected files of one side.
check_side() {
  for _f in $required; do
    { [ -f "$2/$_f" ] && [ ! -L "$2/$_f" ]; } || bad "required file is missing in $1: $_f"
  done
  while IFS= read -r _f; do
    if [ -L "$2/$_f" ] || [ ! -f "$2/$_f" ]; then
      bad "not a regular file in $1: $_f"
    elif ! is_required "$_f" && ! is_allowed "$_f"; then
      bad "unexpected file in $1: $_f"
    fi
  done <"$tmp/list-$1"
}

# check_sums <side> <dir>: reads every SHA256SUMS of the set with hash_of, and checks that
# every program is listed. The names in a list are relative to the folder of that list.
check_sums() {
  _side=$1
  _dir=$2
  : >"$tmp/listed-$_side"
  for _s in $sums; do
    [ -f "$_dir/$_s" ] || continue
    _sd=${_s%SHA256SUMS}
    if [ ! -s "$_dir/$_s" ]; then
      bad "$_side/$_s has no lines"
      continue
    fi
    # The last line may lack a newline; "|| [ -n ... ]" still reads it.
    while IFS= read -r _line || [ -n "$_line" ]; do
      if ! printf '%s\n' "$_line" | grep -E '^[0-9a-f]{64}  [^ ]+$' >/dev/null; then
        bad "malformed line in $_side/$_s (want 64 lower-case hex digits, two spaces, a name): $_line"
        continue
      fi
      _h=${_line%%  *}
      _n=${_line#*  }
      printf '%s\n' "$_sd$_n" >>"$tmp/listed-$_side"
      if [ ! -f "$_dir/$_sd$_n" ]; then
        bad "$_side/$_s lists a file that is missing: $_sd$_n"
        continue
      fi
      _real=$(hash_of "$_dir/$_sd$_n") || _real=unreadable
      if [ "$_real" != "$_h" ]; then
        bad "hash in $_side/$_s does not match the file $_sd$_n (listed $_h, real $_real)"
      fi
    done <"$_dir/$_s"
  done
  for _p in $programs; do
    grep -Fx -- "$_p" "$tmp/listed-$_side" >/dev/null || bad "program file is not listed in a SHA256SUMS of $_side: $_p"
  done
}

# size_of <file>: the size in bytes, digits only.
size_of() {
  wc -c <"$1" | tr -d ' '
}

# report_diff <name>: the evidence for one file that differs.
report_diff() {
  echo "---- DIFFERENT: $1"
  echo "  hash a: $(hash_of "$dir_a/$1")"
  echo "  hash b: $(hash_of "$dir_b/$1")"
  echo "  size a: $(size_of "$dir_a/$1") bytes"
  echo "  size b: $(size_of "$dir_b/$1") bytes"
  cmp -l "$dir_a/$1" "$dir_b/$1" >"$tmp/cmp-l" 2>&1
  echo "  differing bytes: $(wc -l <"$tmp/cmp-l" | tr -d ' ')"
  echo "  first 20 (offset, octal a, octal b):"
  head -20 "$tmp/cmp-l" | sed 's/^/    /'
}

# ---- the folders
for _x in "a:$dir_a" "b:$dir_b"; do
  [ -d "${_x#*:}" ] || bad "folder ${_x%%:*} is missing: ${_x#*:}"
done
if [ "$failures" -gt 0 ]; then
  echo "compare: $set_name: $failures problem(s), nothing compared" >&2
  exit 1
fi

if [ "$dir_a" -ef "$dir_b" ]; then
  echo "compare: $set_name: a and b are the same folder, nothing compared" >&2
  exit 1
fi

list_files a "$dir_a"
list_files b "$dir_b"
check_side a "$dir_a"
check_side b "$dir_b"

if ! cmp -s "$tmp/list-a" "$tmp/list-b"; then
  bad "the file sets of a and b differ"
  diff "$tmp/list-a" "$tmp/list-b" | sed 's/^/    /' >&2
fi

check_sums a "$dir_a"
check_sums b "$dir_b"

# ---- byte comparison
summary=${GITHUB_STEP_SUMMARY:-}
if [ -n "$summary" ]; then
  {
    echo "### Compare: $set_name"
    echo
    echo "| set | file | hash a | hash b | result |"
    echo "| --- | --- | --- | --- | --- |"
  } >>"$summary"
fi
while IFS= read -r _f; do
  is_by_design "$_f" && continue
  [ -f "$dir_b/$_f" ] || continue
  compared=$((compared + 1))
  if cmp -s "$dir_a/$_f" "$dir_b/$_f"; then
    _res=same
  else
    _res=DIFFERENT
    differed=$((differed + 1))
    bad "file differs between a and b: $_f"
    report_diff "$_f"
  fi
  if [ -n "$summary" ]; then
    echo "| $set_name | $_f | $(hash_of "$dir_a/$_f") | $(hash_of "$dir_b/$_f") | $_res |" >>"$summary"
  fi
done <"$tmp/list-a"

[ "$compared" -gt 0 ] || bad "0 files compared"

# ---- variant b must differ in its paths
if [ "$remap" = yes ] && [ -f "$dir_a/$info" ] && [ -f "$dir_b/$info" ]; then
  grep -e '--remap-path-prefix' "$dir_a/$info" >"$tmp/remap-a"
  grep -e '--remap-path-prefix' "$dir_b/$info" >"$tmp/remap-b"
  if [ ! -s "$tmp/remap-a" ] || [ ! -s "$tmp/remap-b" ]; then
    bad "no --remap-path-prefix line in $info of a or b, so the paths cannot be checked"
  elif cmp -s "$tmp/remap-a" "$tmp/remap-b"; then
    bad "the --remap-path-prefix lines of a and b are identical: variant b did not use other paths, so this run proves nothing about paths"
  fi
fi

# ---- explain a difference
if [ "$differed" -gt 0 ]; then
  for _t in $info runner.txt; do
    [ -f "$dir_a/$_t" ] && [ -f "$dir_b/$_t" ] || continue
    echo "---- diff -u $_t (a, b)"
    diff -u "$dir_a/$_t" "$dir_b/$_t"
  done
  if [ "$set_name" = windows-x86_64 ] && [ -f "$dir_a/$info" ] && [ -f "$dir_b/$info" ]; then
    grep -i -E 'VCToolsVersion|VC tools|link[.]exe|Windows Kits|SDK' "$dir_a/$info" >"$tmp/tools-a"
    grep -i -E 'VCToolsVersion|VC tools|link[.]exe|Windows Kits|SDK' "$dir_b/$info" >"$tmp/tools-b"
    if ! cmp -s "$tmp/tools-a" "$tmp/tools-b"; then
      echo "compare: the VC tools, link.exe or SDK lines differ between a and b: the runner image rolled between the jobs. Rerun the workflow."
    fi
  fi
fi

if [ "$failures" -gt 0 ]; then
  echo "compare: $set_name: $failures problem(s), $compared file(s) compared, $differed differ" >&2
  exit 1
fi
echo "compare: $set_name: $compared file(s) compared, all identical"
exit 0
