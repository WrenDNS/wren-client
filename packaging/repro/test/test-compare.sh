#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Tests of packaging/repro/compare.sh (design 8.3, plan part 5).
#
#   sh packaging/repro/test/test-compare.sh
#
# Each case builds two small output folders in a mktemp folder, changes one thing, runs the
# comparison and checks the exit code and one phrase of the output. The phrase must name the cause,
# so a case cannot pass because of a different rule. The fixture paths are made-up names. Exit 0
# when every case passes.

here=$(cd "$(dirname "$0")" && pwd -P) || exit 2
cmpsh="$here/../compare.sh"
. "$here/../lib.sh"
tmp=$(mktemp -d) || exit 2
trap 'rm -rf "$tmp"' EXIT
pass=0
fail=0

# expect <name> <wanted exit code> <phrase in the output> <command>...
expect() {
  name=$1
  want=$2
  phrase=$3
  shift 3
  "$@" >"$tmp/out" 2>&1
  got=$?
  if [ "$got" -ne "$want" ]; then
    fail=$((fail + 1))
    echo "FAIL: $name (wanted exit $want, got $got)"
    sed 's/^/  | /' "$tmp/out"
  elif ! grep -F -- "$phrase" "$tmp/out" >/dev/null; then
    fail=$((fail + 1))
    echo "FAIL: $name (output lacks: $phrase)"
    sed 's/^/  | /' "$tmp/out"
  else
    pass=$((pass + 1))
  fi
}

# put <dir> <name> <text>: writes a small file, with its folders.
put() {
  mkdir -p "$(dirname "$1/$2")"
  printf '%s\n' "$3" >"$1/$2"
}

# make_set <set> <dir> <variant>: a good output folder. The program files are the same text in a
# and b. build-info.txt and runner.txt differ by variant, as they do in a real build.
make_set() {
  s=$1
  d=$2
  v=$3
  mkdir -p "$d"
  case $s in
    linux-x86_64)
      put "$d" work/wren "program"
      put "$d" work/hicolor/48x48/apps/wren.png "icon 48"
      put "$d" 0.0.0/wren_0.0.0_amd64.unsigned.deb "deb package"
      put "$d" 0.0.0/wren-0.0.0-1.x86_64.unsigned.rpm "rpm package"
      put "$d" NOT-A-RELEASE.txt "not a release"
      put "$d" runner.txt "runner of $v"
      put "$d" work/build-info.txt "set linux
--remap-path-prefix=/home/someone/clone-$v=/wren"
      sums_write "$d/work" wren
      sums_write "$d/0.0.0" wren_0.0.0_amd64.unsigned.deb wren-0.0.0-1.x86_64.unsigned.rpm
      ;;
    windows-x86_64)
      put "$d" wren.exe "windows program"
      put "$d" wren_msi_ca.dll "windows library"
      put "$d" runner.txt "runner of $v"
      put "$d" build-info.txt "set windows
VCToolsVersion=14.44
link.exe FileVersion 14.44
--remap-path-prefix=C:\\Users\\someone\\clone-$v=/wren"
      sums_write "$d" wren.exe wren_msi_ca.dll
      ;;
    macos-universal)
      put "$d" wren "universal program"
      put "$d" thin/aarch64/wren "arm program"
      put "$d" thin/x86_64/wren "intel program"
      put "$d" build-info.txt "set macos
--remap-path-prefix=/Users/someone/clone-$v=/wren"
      sums_write "$d" wren thin/aarch64/wren thin/x86_64/wren
      ;;
    sbom)
      for n in wren_x86_64-unknown-linux-gnu wren_x86_64-pc-windows-msvc wren-msi-ca_x86_64-pc-windows-msvc wren_aarch64-apple-darwin wren_x86_64-apple-darwin; do
        put "$d" "$n.cdx.json" "{\"name\": \"$n\"}"
      done
      sums_write "$d" wren_x86_64-unknown-linux-gnu.cdx.json wren_x86_64-pc-windows-msvc.cdx.json wren-msi-ca_x86_64-pc-windows-msvc.cdx.json wren_aarch64-apple-darwin.cdx.json wren_x86_64-apple-darwin.cdx.json
      ;;
  esac
}

# fresh <set>: new folders $a and $b for one case.
case_n=0
fresh() {
  case_n=$((case_n + 1))
  a="$tmp/case$case_n/a"
  b="$tmp/case$case_n/b"
  make_set "$1" "$a" a
  make_set "$1" "$b" b
}

# rehash <dir>: rewrites the SHA256SUMS of a folder after a test changed a program file, so that
# only the rule under test can fire.
rehash_windows() { sums_write "$1" wren.exe wren_msi_ca.dll; }

# ---- equal folders pass, in every set
for s in linux-x86_64 windows-x86_64 macos-universal sbom; do
  fresh "$s"
  expect "equal folders, $s" 0 "all identical" sh "$cmpsh" "$s" "$a" "$b"
done

# ---- wrong use
fresh windows-x86_64
expect "no arguments" 2 "usage" sh "$cmpsh"
expect "two arguments" 2 "usage" sh "$cmpsh" windows-x86_64 "$a"
expect "unknown set" 2 "unknown set" sh "$cmpsh" nonsense "$a" "$b"

# ---- one byte flipped: exit 1 and the output names the file
fresh windows-x86_64
put "$b" wren_msi_ca.dll "windows librarY"
rehash_windows "$b"
expect "one byte differs" 1 "file differs between a and b: wren_msi_ca.dll" sh "$cmpsh" windows-x86_64 "$a" "$b"
expect "one byte differs, evidence" 1 "differing bytes: 1" sh "$cmpsh" windows-x86_64 "$a" "$b"
expect "one byte differs, hashes" 1 "hash b:" sh "$cmpsh" windows-x86_64 "$a" "$b"
expect "one byte differs, build-info diff" 1 "diff -u build-info.txt" sh "$cmpsh" windows-x86_64 "$a" "$b"

# a difference in an allowed extra file is not a byte difference of a program, but it still fails
fresh linux-x86_64
put "$b" work/hicolor/48x48/apps/wren.png "icon 49"
expect "icon differs" 1 "file differs between a and b: work/hicolor/48x48/apps/wren.png" sh "$cmpsh" linux-x86_64 "$a" "$b"

# a difference in a package of the second SHA256SUMS
fresh linux-x86_64
put "$b" 0.0.0/wren_0.0.0_amd64.unsigned.deb "deb packagE"
sums_write "$b/0.0.0" wren_0.0.0_amd64.unsigned.deb wren-0.0.0-1.x86_64.unsigned.rpm
expect "package differs" 1 "file differs between a and b: 0.0.0/wren_0.0.0_amd64.unsigned.deb" sh "$cmpsh" linux-x86_64 "$a" "$b"

# a different length: cmp reports EOF; the sizes show it
fresh windows-x86_64
put "$b" wren.exe "windows program, longer"
rehash_windows "$b"
expect "different length" 1 "size b:" sh "$cmpsh" windows-x86_64 "$a" "$b"

# the Windows hint: VC tools differ together with the bytes
fresh windows-x86_64
put "$b" wren.exe "windows programme"
rehash_windows "$b"
put "$b" build-info.txt "set windows
VCToolsVersion=14.45
link.exe FileVersion 14.45
--remap-path-prefix=C:\\Users\\someone\\clone-b=/wren"
expect "windows image rolled" 1 "image rolled between the jobs" sh "$cmpsh" windows-x86_64 "$a" "$b"
# and no hint when the tools lines are equal
fresh windows-x86_64
put "$b" wren.exe "windows programme"
rehash_windows "$b"
sh "$cmpsh" windows-x86_64 "$a" "$b" >"$tmp/out" 2>&1
if grep -F "image rolled" "$tmp/out" >/dev/null; then
  fail=$((fail + 1))
  echo "FAIL: hint printed although the tool lines are equal"
else
  pass=$((pass + 1))
fi

# ---- a required file is missing, on either side, in every set
fresh linux-x86_64
rm "$b/0.0.0/wren-0.0.0-1.x86_64.unsigned.rpm"
expect "required file missing in b" 1 "required file is missing in b: 0.0.0/wren-0.0.0-1.x86_64.unsigned.rpm" sh "$cmpsh" linux-x86_64 "$a" "$b"
fresh windows-x86_64
rm "$a/wren.exe"
expect "required file missing in a" 1 "required file is missing in a: wren.exe" sh "$cmpsh" windows-x86_64 "$a" "$b"
fresh macos-universal
rm "$b/thin/x86_64/wren"
expect "thin file missing" 1 "required file is missing in b: thin/x86_64/wren" sh "$cmpsh" macos-universal "$a" "$b"
fresh sbom
rm "$a/wren_aarch64-apple-darwin.cdx.json"
expect "sbom file missing" 1 "required file is missing in a: wren_aarch64-apple-darwin.cdx.json" sh "$cmpsh" sbom "$a" "$b"
fresh windows-x86_64
rm "$b/SHA256SUMS"
expect "SHA256SUMS missing" 1 "required file is missing in b: SHA256SUMS" sh "$cmpsh" windows-x86_64 "$a" "$b"
fresh windows-x86_64
rm "$a/build-info.txt" "$b/build-info.txt"
expect "build-info missing" 1 "required file is missing in a: build-info.txt" sh "$cmpsh" windows-x86_64 "$a" "$b"

# ---- empty folders, and a missing folder
mkdir -p "$tmp/empty-a" "$tmp/empty-b"
expect "both folders empty, nothing compared" 1 "0 files compared" sh "$cmpsh" windows-x86_64 "$tmp/empty-a" "$tmp/empty-b"
expect "both folders empty, files missing" 1 "required file is missing" sh "$cmpsh" sbom "$tmp/empty-a" "$tmp/empty-b"
fresh windows-x86_64
expect "folder a missing" 1 "folder a is missing" sh "$cmpsh" windows-x86_64 "$tmp/no-such-folder" "$b"
expect "folder b missing" 1 "folder b is missing" sh "$cmpsh" windows-x86_64 "$a" "$tmp/no-such-folder"

# ---- SHA256SUMS lines
fresh windows-x86_64
h=$(hash_of "$b/wren.exe")
printf '%s  %s\n' "$(printf '%s' "$h" | cut -c1-63)" wren.exe >"$b/SHA256SUMS"
expect "hash too short" 1 "malformed line in b/SHA256SUMS" sh "$cmpsh" windows-x86_64 "$a" "$b"
fresh windows-x86_64
h=$(hash_of "$b/wren.exe")
printf '%s *%s\n' "$h" wren.exe >"$b/SHA256SUMS"
expect "binary-mode line (one space and a star)" 1 "malformed line in b/SHA256SUMS" sh "$cmpsh" windows-x86_64 "$a" "$b"
fresh windows-x86_64
h=$(hash_of "$b/wren.exe")
printf '%s wren.exe\n' "$h" >"$b/SHA256SUMS"
expect "one space only" 1 "malformed line in b/SHA256SUMS" sh "$cmpsh" windows-x86_64 "$a" "$b"
fresh windows-x86_64
h=$(hash_of "$a/wren.exe" | tr 'a-f' 'A-F')
printf '%s  %s\n' "$h" wren.exe >"$a/SHA256SUMS"
expect "upper-case hash" 1 "malformed line in a/SHA256SUMS" sh "$cmpsh" windows-x86_64 "$a" "$b"
fresh windows-x86_64
: >"$b/SHA256SUMS"
expect "empty SHA256SUMS" 1 "b/SHA256SUMS has no lines" sh "$cmpsh" windows-x86_64 "$a" "$b"
fresh windows-x86_64
printf 'garbage\n' >"$a/SHA256SUMS"
expect "garbage line" 1 "a name): garbage" sh "$cmpsh" windows-x86_64 "$a" "$b"

# wrong hash for a file: the folders themselves are equal, only the list lies
fresh windows-x86_64
other=$(printf 'something else' | { if command -v sha256sum >/dev/null 2>&1; then sha256sum; else shasum -a 256; fi; } | cut -d' ' -f1)
printf '%s  %s\n%s  %s\n' "$other" wren.exe "$(hash_of "$b/wren_msi_ca.dll")" wren_msi_ca.dll >"$b/SHA256SUMS"
expect "wrong hash in SHA256SUMS" 1 "hash in b/SHA256SUMS does not match the file wren.exe" sh "$cmpsh" windows-x86_64 "$a" "$b"
# the same in the second list of the Linux set
fresh linux-x86_64
printf '%s  %s\n' "$other" wren >"$a/work/SHA256SUMS"
expect "wrong hash in work/SHA256SUMS" 1 "hash in a/work/SHA256SUMS does not match the file work/wren" sh "$cmpsh" linux-x86_64 "$a" "$b"

# a listed file that does not exist
fresh windows-x86_64
printf '%s  %s\n' "$other" ghost.exe >>"$b/SHA256SUMS"
expect "listed file missing" 1 "lists a file that is missing: ghost.exe" sh "$cmpsh" windows-x86_64 "$a" "$b"

# a program file that is not listed
fresh windows-x86_64
sums_write "$a" wren.exe
sums_write "$b" wren.exe
expect "program not listed" 1 "program file is not listed in a SHA256SUMS of a: wren_msi_ca.dll" sh "$cmpsh" windows-x86_64 "$a" "$b"
fresh linux-x86_64
sums_write "$a/0.0.0" wren-0.0.0-1.x86_64.unsigned.rpm
expect "package not listed" 1 "program file is not listed in a SHA256SUMS of a: 0.0.0/wren_0.0.0_amd64.unsigned.deb" sh "$cmpsh" linux-x86_64 "$a" "$b"

# ---- extra files
fresh windows-x86_64
put "$a" notes.txt "extra"
put "$b" notes.txt "extra"
expect "unexpected extra file on both sides" 1 "unexpected file in a: notes.txt" sh "$cmpsh" windows-x86_64 "$a" "$b"
fresh macos-universal
put "$b" thin/arm64e/wren "extra"
expect "unexpected extra file on one side" 1 "unexpected file in b: thin/arm64e/wren" sh "$cmpsh" macos-universal "$a" "$b"
fresh linux-x86_64
put "$a" work/hicolor/48x48/apps/other.png "extra"
put "$b" work/hicolor/48x48/apps/other.png "extra"
expect "icon of another name" 1 "unexpected file in a: work/hicolor/48x48/apps/other.png" sh "$cmpsh" linux-x86_64 "$a" "$b"
fresh windows-x86_64
put "$a" hicolor/48x48/apps/wren.png "icon"
put "$b" hicolor/48x48/apps/wren.png "icon"
expect "icons are allowed only for Linux" 1 "unexpected file in a: hicolor/48x48/apps/wren.png" sh "$cmpsh" windows-x86_64 "$a" "$b"
# an allowed extra on one side only: the file sets differ
fresh windows-x86_64
rm "$b/runner.txt"
expect "file sets differ" 1 "the file sets of a and b differ" sh "$cmpsh" windows-x86_64 "$a" "$b"
fresh linux-x86_64
put "$a" work/hicolor/64x64/apps/wren.png "icon 64"
expect "file sets differ by an icon" 1 "the file sets of a and b differ" sh "$cmpsh" linux-x86_64 "$a" "$b"

# ---- variant b must use other paths
fresh windows-x86_64
cp "$a/build-info.txt" "$b/build-info.txt"
expect "identical remap lines" 1 "remap-path-prefix lines of a and b are identical" sh "$cmpsh" windows-x86_64 "$a" "$b"
fresh linux-x86_64
cp "$a/work/build-info.txt" "$b/work/build-info.txt"
expect "identical remap lines, linux" 1 "remap-path-prefix lines of a and b are identical" sh "$cmpsh" linux-x86_64 "$a" "$b"
fresh macos-universal
cp "$a/build-info.txt" "$b/build-info.txt"
expect "identical remap lines, macos" 1 "remap-path-prefix lines of a and b are identical" sh "$cmpsh" macos-universal "$a" "$b"
fresh macos-universal
put "$a" build-info.txt "set macos"
put "$b" build-info.txt "set macos, other text"
expect "no remap line at all" 1 "no --remap-path-prefix line" sh "$cmpsh" macos-universal "$a" "$b"
# the sbom set has no build-info and needs no remap lines (covered by "equal folders, sbom")

# ---- the step summary
fresh windows-x86_64
put "$b" wren.exe "windows programme"
rehash_windows "$b"
rm -f "$tmp/summary.md"
GITHUB_STEP_SUMMARY="$tmp/summary.md" sh "$cmpsh" windows-x86_64 "$a" "$b" >/dev/null 2>&1
if grep -F '| windows-x86_64 | wren.exe |' "$tmp/summary.md" | grep -F DIFFERENT >/dev/null &&
  grep -F '| windows-x86_64 | wren_msi_ca.dll |' "$tmp/summary.md" | grep -F same >/dev/null; then
  pass=$((pass + 1))
else
  fail=$((fail + 1))
  echo "FAIL: step summary table"
  sed 's/^/  | /' "$tmp/summary.md" 2>/dev/null
fi

# ---- the same folder twice proves nothing
fresh sbom
expect "the same folder as a and b" 1 "the same folder" sh "$cmpsh" sbom "$a" "$a"
expect "the same folder, other spelling" 1 "the same folder" sh "$cmpsh" sbom "$a" "$a/."

# ---- a symlink is not a regular file (skipped where ln -s makes no link)
fresh windows-x86_64
mv "$a/wren.exe" "$tmp/real-wren.exe"
if ln -s "$tmp/real-wren.exe" "$a/wren.exe" 2>/dev/null && [ -L "$a/wren.exe" ]; then
  expect "a symlinked required file" 1 "not a regular file in a: wren.exe" sh "$cmpsh" windows-x86_64 "$a" "$b"
else
  echo "skip: ln -s makes no link here; symlink case not run"
fi

# ---- a subfolder that cannot be listed must fail, not hide its files (skipped where chmod has no effect)
fresh windows-x86_64
put "$a" hid/x "hidden"
put "$b" hid/x "hidden"
chmod 000 "$a/hid"
if ls "$a/hid" >/dev/null 2>&1; then
  echo "skip: chmod has no effect here (root or Git Bash); unlistable-folder case not run"
else
  expect "a folder that cannot be listed" 1 "cannot list every file of a" sh "$cmpsh" windows-x86_64 "$a" "$b"
fi
chmod 755 "$a/hid"

# ---- lib.sh: no empty hash, no empty list
if hash_of "$tmp/no-such-file" >/dev/null 2>&1; then fail=$((fail + 1)); echo "FAIL: hash_of of a missing file gave status 0"; else pass=$((pass + 1)); fi
if hash_of "$tmp" >/dev/null 2>&1; then fail=$((fail + 1)); echo "FAIL: hash_of of a folder gave status 0"; else pass=$((pass + 1)); fi
mkdir "$tmp/nofiles"
if sums_write "$tmp/nofiles" >/dev/null 2>&1; then fail=$((fail + 1)); echo "FAIL: sums_write with no file gave status 0"; else pass=$((pass + 1)); fi

echo "test-compare: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
