#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Fails when a built file holds a path of the build machine (design 8.3).
#
#   packaging/repro/scan-paths.sh <needle-file> <file>...
#
# <needle-file> lists the build machine's own paths, one per line (the checkout, the cargo home,
# the rustup home, the target folder, the home folder). It may be empty or /dev/null; the fixed
# markers below still apply. A / and a \ count the same, and so does a run of them (JSON text).
# NUL bytes are removed before the search, so a UTF-16LE string (as Windows writes paths) is
# found like a UTF-8 one. Letter case is ignored.
#
# Exit 0: every file is clean.
# Exit 1: a path was found.
# Exit 2: wrong use, or a file that cannot be read. An unreadable file must never count as
#         clean, and dash has no pipefail, so every read is checked on its own.
#
# There is no switch that skips the scan, and there must never be one.
# Uses only sh, grep, sed, tr, sort, uniq and mktemp, so it runs on Debian (dash), BSD and Git Bash.

if [ "$#" -lt 2 ]; then
  echo "usage: $0 <needle-file> <file>..." >&2
  exit 2
fi
list=$1
shift
if [ ! -r "$list" ]; then
  echo "scan-paths: cannot read the needle file $list" >&2
  exit 2
fi

work=$(mktemp -d) || exit 2
trap 'rm -rf "$work"' EXIT

# Markers of a home folder or a tool folder on the three systems and on the CI runners. No
# program or package of ours may hold any of them. They are added after the given needles.
cat >"$work/markers" <<'MARKERS'
/home/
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
/_work/
MARKERS

# Read the needle file on its own line, not in a pipe: a pipe would hide a read error (a folder,
# a file that vanishes). The tr removes CR (CRLF files) and NUL (a UTF-16 file from PowerShell).
LC_ALL=C tr -d '\r\000' <"$list" >"$work/raw" || exit 2

# Every path is compared in one spelling: each run of / and \ becomes one /. So C:\a/b\c,
# C:/a/b/c and the JSON text C:\a\b\c are the same path. The files are changed the same way
# before the search. A trailing / is cut from a given needle, so /opt/x/ also finds /opt/x.
bom=$(printf '\357\273\277')
: >"$work/needles"
while IFS= read -r n || [ -n "$n" ]; do
  n=${n#"$bom"}
  [ -n "$n" ] || continue
  n=$(printf '%s\n' "$n" | LC_ALL=C tr -s '\\/' '//') || exit 2
  while [ "${n%/}" != "$n" ]; do n=${n%/}; done
  [ -n "$n" ] || continue
  # A needle shorter than 5 characters would match ordinary text, so it is dropped with a
  # warning. It is not an error: a container with HOME=/ must not break a build, and the fixed
  # markers still cover.
  if [ "${#n}" -lt 5 ]; then
    echo "scan-paths: dropped the needle '$n' (shorter than 5 characters)" >&2
    continue
  fi
  printf '%s\n' "$n" >>"$work/needles" || exit 2
done <"$work/raw"
# The markers keep their trailing / (C:/a/ would shrink to 4 characters without it).
LC_ALL=C tr -s '\\/' '//' <"$work/markers" >>"$work/needles" || exit 2
LC_ALL=C sort -u "$work/needles" -o "$work/needles" || exit 2

found=0
for f in "$@"; do
  if [ ! -f "$f" ] || [ ! -r "$f" ] || [ ! -s "$f" ]; then
    echo "scan-paths: $f is missing, unreadable or empty" >&2
    exit 2
  fi
  LC_ALL=C tr -d '\000' <"$f" >"$work/flat0" || exit 2
  LC_ALL=C tr -s '\\/' '//' <"$work/flat0" >"$work/flat" || exit 2
  LC_ALL=C grep -a -F -i -o -f "$work/needles" "$work/flat" >"$work/hits"
  rc=$?
  if [ "$rc" -eq 0 ]; then
    found=1
    echo "FAIL: $f holds a path of the build machine:"
    LC_ALL=C sort "$work/hits" | uniq -c
  elif [ "$rc" -eq 1 ]; then
    echo "clean: $f"
  else
    echo "scan-paths: grep failed on $f (status $rc)" >&2
    exit 2
  fi
done
exit "$found"
