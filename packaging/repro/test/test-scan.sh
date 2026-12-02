#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Tests of packaging/repro/scan-paths.sh (design 8.3, plan part 5).
#
#   sh packaging/repro/test/test-scan.sh
#
# Each case writes a small fixture in a mktemp folder, runs the scanner and checks its exit code
# (0 clean, 1 hit, 2 wrong use or unreadable file). The fixture paths are made-up names. Exit 0
# when every case passes.

here=$(cd "$(dirname "$0")" && pwd -P) || exit 2
scan="$here/../scan-paths.sh"
tmp=$(mktemp -d) || exit 2
trap 'rm -rf "$tmp"' EXIT
pass=0
fail=0

# expect <name> <wanted exit code> <command>...
expect() {
  name=$1
  want=$2
  shift 2
  "$@" >"$tmp/out" 2>"$tmp/err"
  got=$?
  if [ "$got" -eq "$want" ]; then
    pass=$((pass + 1))
  else
    fail=$((fail + 1))
    echo "FAIL: $name (wanted $want, got $got)"
    sed 's/^/  out: /' "$tmp/out"
    sed 's/^/  err: /' "$tmp/err"
  fi
}

# utf16 <text>: writes the text as ASCII UTF-16LE (a NUL after each character) to stdout.
utf16() {
  s=$1
  while [ -n "$s" ]; do
    rest=${s#?}
    c=${s%"$rest"}
    printf '%s\000' "$c"
    s=$rest
  done
}

needles="$tmp/needles"
printf '%s\n' '/opt/builddir/wren-src' 'C:\buildbox\target' >"$needles"
: >"$tmp/empty-needles"

# clean file
printf 'plain text with no path in it, only /usr/lib/libc.so and .text\n' >"$tmp/clean"
expect "clean file" 0 sh "$scan" "$needles" "$tmp/clean"
expect "clean file, empty needle file" 0 sh "$scan" "$tmp/empty-needles" "$tmp/clean"

# needle: UTF-8, other separator, UTF-16LE, other case
printf 'xx /opt/builddir/wren-src/lib.rs yy\n' >"$tmp/utf8"
expect "needle in UTF-8" 1 sh "$scan" "$needles" "$tmp/utf8"
printf 'xx \\opt\\builddir\\wren-src\\lib.rs yy\n' >"$tmp/sep"
expect "needle with the other separator" 1 sh "$scan" "$needles" "$tmp/sep"
printf 'xx C:/buildbox/target/release yy\n' >"$tmp/sep2"
expect "backslash needle with slashes" 1 sh "$scan" "$needles" "$tmp/sep2"
{ printf 'MZ\000\001'; utf16 '/opt/builddir/wren-src/lib.rs'; printf '\000\002'; } >"$tmp/u16"
expect "needle in UTF-16LE" 1 sh "$scan" "$needles" "$tmp/u16"
printf 'xx /OPT/BuildDir/Wren-SRC/lib.rs yy\n' >"$tmp/case"
expect "needle in another case" 1 sh "$scan" "$needles" "$tmp/case"
printf '\000\001 /opt/builddir/wren-src \377\376\000' >"$tmp/bin"
expect "needle in a binary file" 1 sh "$scan" "$needles" "$tmp/bin"
expect "one hit among clean files" 1 sh "$scan" "$needles" "$tmp/clean" "$tmp/utf8" "$tmp/clean"

# each fixed marker, with an empty needle file and in UTF-16LE
markers='/home/
/Users/
:\Users\
:/Users/
/.cargo/
\.cargo\
/.rustup/
\.rustup\
/var/folders/
/private/var/
runneradmin
C:\a\
D:\a\
C:/a/
D:/a/
\_temp\
/_temp/
\_work\
/_work/'
i=0
printf '%s\n' "$markers" >"$tmp/marker-list"
while IFS= read -r m; do
  i=$((i + 1))
  printf 'xx%syy\n' "$m" >"$tmp/m$i"
  expect "marker $m" 1 sh "$scan" "$tmp/empty-needles" "$tmp/m$i"
  utf16 "xx${m}yy" >"$tmp/w$i"
  expect "marker $m in UTF-16LE" 1 sh "$scan" "$tmp/empty-needles" "$tmp/w$i"
done <"$tmp/marker-list"
expect "marker count" 0 test "$i" -eq 19

# /dev/null as the needle file (the compare job does this)
expect "needle file /dev/null, clean" 0 sh "$scan" /dev/null "$tmp/clean"
expect "needle file /dev/null, marker" 1 sh "$scan" /dev/null "$tmp/m1"

# a needle shorter than 5 characters is dropped with a warning, and its file passes
printf '%s\n' 'abcd' >"$tmp/short-needles"
printf 'the text abcd is ordinary\n' >"$tmp/short"
expect "short needle dropped" 0 sh "$scan" "$tmp/short-needles" "$tmp/short"
if grep -q 'abcd' "$tmp/err"; then
  pass=$((pass + 1))
else
  fail=$((fail + 1))
  echo "FAIL: short needle gave no warning on stderr"
fi
printf '%s\n' 'abcde' >"$tmp/five-needles"
printf 'the text abcde is a hit\n' >"$tmp/five"
expect "needle of 5 characters kept" 1 sh "$scan" "$tmp/five-needles" "$tmp/five"

# CRLF needle file
printf '/opt/builddir/wren-src\r\n' >"$tmp/crlf-needles"
expect "needle file with CRLF lines" 1 sh "$scan" "$tmp/crlf-needles" "$tmp/utf8"

# wrong use and unreadable input: exit 2, never clean
expect "missing file" 2 sh "$scan" "$needles" "$tmp/no-such-file"
expect "missing file after a clean one" 2 sh "$scan" "$needles" "$tmp/clean" "$tmp/no-such-file"
: >"$tmp/zero"
expect "empty file" 2 sh "$scan" "$needles" "$tmp/zero"
mkdir "$tmp/adir"
expect "a folder, not a file" 2 sh "$scan" "$needles" "$tmp/adir"
expect "no arguments" 2 sh "$scan"
expect "needle file only" 2 sh "$scan" "$needles"
expect "missing needle file" 2 sh "$scan" "$tmp/no-such-needles" "$tmp/clean"
cp "$tmp/utf8" "$tmp/locked"
chmod 000 "$tmp/locked"
if [ -r "$tmp/locked" ]; then
  echo "skip: chmod has no effect here (root or Git Bash); unreadable-file case not run"
else
  expect "unreadable file" 2 sh "$scan" "$needles" "$tmp/locked"
fi
chmod 600 "$tmp/locked"

# a needle file that is a folder must not give a clean pass
mkdir "$tmp/ndir"
expect "needle file is a folder" 2 sh "$scan" "$tmp/ndir" "$tmp/utf8"

# separators: mixed, JSON-escaped, trailing slash in the needle, and a BOM in the needle file
printf '%s\n' 'xx C:\buildbox/target\release yy' >"$tmp/mixed"
expect "mixed separators" 1 sh "$scan" "$needles" "$tmp/mixed"
printf '%s\n' '{"p":"C:\\buildbox\\target\\x"}' >"$tmp/json"
expect "JSON-escaped backslashes" 1 sh "$scan" "$needles" "$tmp/json"
printf '%s\n' '/opt/secretroot/x/' >"$tmp/n-slash"
printf '%s\n' 'see /opt/secretroot/x here' >"$tmp/slash-hit"
expect "needle with a trailing separator" 1 sh "$scan" "$tmp/n-slash" "$tmp/slash-hit"
printf '\357\273\277/opt/secretroot/x\n' >"$tmp/n-bom"
expect "needle file with a BOM" 1 sh "$scan" "$tmp/n-bom" "$tmp/slash-hit"
printf '/opt/secretroot/x' >"$tmp/n-nonl"
expect "needle file without a final newline" 1 sh "$scan" "$tmp/n-nonl" "$tmp/slash-hit"

# the scanner prints the hit text and the file name
sh "$scan" "$needles" "$tmp/utf8" >"$tmp/out" 2>&1
if grep -q 'FAIL:' "$tmp/out" && grep -q '/opt/builddir/wren-src' "$tmp/out"; then
  pass=$((pass + 1))
else
  fail=$((fail + 1))
  echo "FAIL: output of a hit does not name the file and the path"
fi

echo "test-scan: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
