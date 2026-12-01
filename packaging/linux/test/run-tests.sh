#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Runs the Linux package tests (design 7.3, 5.1, 5.3, 8.3, 11.3 check 7, 12 step 9). Every test runs
# in a container from a pinned image. The steps:
#   1. build the packages for two versions (packaging/linux/build.sh), the lower one twice in two
#      folders, and compare the bytes (reproducibility, design 8.3);
#   2. in each Ubuntu and Fedora image: install the lower version, check every file, run the
#      program and the desktop entries, upgrade with a running watcher, remove, reinstall, purge
#      (packaging/linux/test/common.sh), and run lintian or rpmlint.
#
#   WREN_PKG_MAINTAINER='<value>' packaging/linux/test/run-tests.sh
#
# Environment: WREN_PKG_OUT (default <repository>/dist/linux), WREN_PKG_SKIP_BUILD=1 (reuse the
# program in <output>/work), UBUNTU_IMAGES (default ubuntu:24.04), FEDORA_IMAGES (default fedora:45).
# The reports are in <output>/reports, the logs of each run and the lintian and rpmlint output.

set -uo pipefail

ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
OUT=${WREN_PKG_OUT:-$ROOT/dist/linux}
REPRO=${OUT}-repro
V_OLD=0.0.1
V_NEW=0.0.2
UBUNTU_IMAGES=${UBUNTU_IMAGES:-ubuntu:24.04}
FEDORA_IMAGES=${FEDORA_IMAGES:-fedora:45}
BUILD="$ROOT/packaging/linux/build.sh"

dpath() {
  if command -v cygpath >/dev/null 2>&1; then cygpath -m "$1"; else printf '%s' "$1"; fi
}

failures=0
note() { echo "== $*"; }

note "build $V_OLD"
"$BUILD" "$V_OLD" || { echo "build of $V_OLD failed"; exit 1; }

note "reproducibility: build $V_OLD again in $REPRO and compare the bytes"
rm -rf "$REPRO"
mkdir -p "$REPRO"
cp -r "$OUT/work" "$REPRO/"
WREN_PKG_OUT=$REPRO WREN_PKG_SKIP_BUILD=1 "$BUILD" "$V_OLD" >/dev/null || { echo "second build failed"; exit 1; }
for file in "$OUT/$V_OLD"/*.rpm "$OUT/$V_OLD"/*.deb; do
  name=$(basename "$file")
  if cmp -s "$file" "$REPRO/$V_OLD/$name"; then
    echo "same bytes: $name"
  else
    echo "DIFFERENT bytes: $name"
    failures=$((failures + 1))
  fi
done

note "the build refuses a maintainer value that could add lines or run a macro"
# The value goes into the deb control file and the rpm spec. A new line would add a field of its
# own (Pre-Depends, Essential), and a percent sign starts an rpm macro, which can run a command.
REFUSE=${OUT}-refuse
refused() {
  rm -rf "$REFUSE"
  mkdir -p "$REFUSE"
  cp -r "$OUT/work" "$REFUSE/"
  if WREN_PKG_OUT=$REFUSE WREN_PKG_SKIP_BUILD=1 WREN_PKG_MAINTAINER=$2 "$BUILD" "$V_OLD" >/dev/null 2>&1; then
    echo "FAIL: the build took a maintainer value with $1"
    failures=$((failures + 1))
  elif [ -n "$(find "$REFUSE" -name '*.deb' -o -name '*.rpm' -o -name 'made-by-*')" ]; then
    echo "FAIL: the build left a file for a maintainer value with $1"
    failures=$((failures + 1))
  else
    echo "PASS: the build refuses a maintainer value with $1"
  fi
}
refused "a new line" $'Packaging test <packaging-test@example.invalid>
Essential: yes'
refused "a percent sign" 'Packaging test %(touch /out/made-by-macro) <packaging-test@example.invalid>'
rm -rf "$REFUSE"

note "build $V_NEW (the same program, a higher version)"
WREN_PKG_SKIP_BUILD=1 "$BUILD" "$V_NEW" >/dev/null || { echo "build of $V_NEW failed"; exit 1; }

mkdir -p "$OUT/reports"
rm -f "$OUT/reports"/*

run_in() {
  image=$1
  script=$2
  note "test in $image"
  tag=$(printf '%s' "$image" | tr ':/' '--')
  # SYS_PTRACE: the pre-removal step reads /proc/<pid>/exe of processes of other users. root on a
  # real computer may; root in a container has no such right by default, so the tests give it.
  # SYS_ADMIN, and no AppArmor profile where the host has AppArmor: one test makes a mount
  # namespace of its own (a process whose /usr/bin/wren is another file).
  MSYS_NO_PATHCONV=1 docker run --rm --cap-add=SYS_PTRACE --cap-add=SYS_ADMIN     --security-opt apparmor=unconfined \
    -e "V_OLD=$V_OLD" -e "V_NEW=$V_NEW" -e "TAG=$tag" \
    -v "$(dpath "$ROOT"):/src:ro" \
    -v "$(dpath "$OUT"):/dist:ro" \
    -v "$(dpath "$OUT/reports"):/reports" \
    "$image" sh "/src/packaging/linux/test/$script"
  status=$?
  echo "exit $status for $image"
  if [ "$status" != 0 ]; then failures=$((failures + 1)); fi
}

for image in $UBUNTU_IMAGES; do
  run_in "$image" in-ubuntu.sh
done
for image in $FEDORA_IMAGES; do
  run_in "$image" in-fedora.sh
done

echo "failed steps: $failures"
[ "$failures" = 0 ]
