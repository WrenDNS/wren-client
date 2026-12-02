#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Runs every test of the reproducible-build scripts (design 8.3).
#
#   sh packaging/repro/test/run-tests.sh
#
# It runs each test-*.sh in this folder, in name order, with sh. One failing test fails the run,
# but the later tests still run so one report shows everything. It also fails when it finds no
# test file, so a wrong path or a rename cannot make an empty run pass.
# Works with dash, BSD tools (macOS) and Git Bash. Needs no network and writes only to mktemp.

here=$(cd "$(dirname "$0")" && pwd -P) || exit 2
count=0
failed=0
for t in "$here"/test-*.sh; do
  [ -f "$t" ] || continue
  count=$((count + 1))
  echo "=== $(basename "$t")"
  if sh "$t"; then
    echo "=== ok: $(basename "$t")"
  else
    echo "=== FAILED: $(basename "$t")" >&2
    failed=$((failed + 1))
  fi
done
if [ "$count" -eq 0 ]; then
  echo "run-tests: no test-*.sh file found in $here" >&2
  exit 1
fi
if [ "$failed" -ne 0 ]; then
  echo "run-tests: $failed of $count test files failed" >&2
  exit 1
fi
echo "run-tests: all $count test files passed"
