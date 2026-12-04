#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Tests of `build-programs.sh --print-config` (design 8.3, plan part 5).
#
#   sh packaging/repro/test/test-build-config.sh
#
# --print-config runs the refusals of build-programs.sh, prints the flags file and the needle
# list, then stops. It builds nothing and writes nothing to an out-dir. These tests check:
#   - the remap entries are sorted by the length of their FROM path, shortest first;
#   - a cargo home inside the checkout maps after the checkout (the most specific path last);
#   - /Brepro sits under the MSVC table and -Wl,-S under the Apple table;
#   - each refusal exits 64;
#   - an out-dir given to --print-config stays empty.
# The tests copy the scripts into a mktemp folder, so that the checkout path is one the test
# controls. The paths are made-up names. On Git Bash only the order and the tables are checked,
# not the literal Windows form of a path, because cygpath maps /x to the Git install folder.
# Exit 0 when every case passes.

here=$(cd "$(dirname "$0")" && pwd -P) || exit 2
src=$(cd "$here/.." && pwd -P) || exit 2
tmp=$(mktemp -d) || exit 2
trap 'rm -rf "$tmp"' EXIT
pass=0
fail=0

# A copy of the three scripts in a made-up checkout, so ROOT is known: $tmp/root.
root=$tmp/root
mkdir -p "$root/packaging/repro"
cp "$src/build-programs.sh" "$src/lib.sh" "$src/scan-paths.sh" "$root/packaging/repro/" || exit 2
root=$(cd "$root" && pwd -P)
bp=$root/packaging/repro/build-programs.sh

ok() { pass=$((pass + 1)); }
bad() {
  fail=$((fail + 1))
  echo "FAIL: $1"
  [ -f "$tmp/out" ] && sed 's/^/  out: /' "$tmp/out"
  [ -f "$tmp/err" ] && sed 's/^/  err: /' "$tmp/err"
}

# run <VAR=value>... -- <arguments of build-programs.sh>: runs it, output to $tmp/out and $tmp/err.
run() {
  envs=
  while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do
    envs="$envs $1"
    shift
  done
  shift
  # shellcheck disable=SC2086
  env $envs sh "$bp" "$@" >"$tmp/out" 2>"$tmp/err"
}

# expect_exit <name> <wanted> <VAR=value>... -- <arguments>
expect_exit() {
  name=$1
  want=$2
  shift 2
  run "$@"
  got=$?
  if [ "$got" -eq "$want" ]; then ok; else bad "$name (wanted $want, got $got)"; fi
}

base="CARGO_HOME=/x/cargo-home RUSTUP_HOME=/x/rustup-home CARGO_TARGET_DIR=/x/root/target-dir"

# The FROM path of each remap entry, one per line. The entry is '--remap-path-prefix=FROM=TO',
# and neither FROM nor TO holds a quote or an equals sign (the script refuses those).
froms() { sed -n "s/^  '--remap-path-prefix=\(.*\)=[^=]*',\$/\1/p" "$tmp/out"; }

# 1. The order: FROM lengths never decrease.
# shellcheck disable=SC2086
if run $base -- --print-config linux-x86_64; then
  froms >"$tmp/froms"
  n=$(wc -l <"$tmp/froms" | tr -d ' ')
  prev=0
  sorted=1
  while IFS= read -r p; do
    len=${#p}
    if [ "$len" -lt "$prev" ]; then sorted=0; fi
    prev=$len
  done <"$tmp/froms"
  if [ "$n" -ge 4 ] && [ "$sorted" -eq 1 ]; then ok; else bad "remap entries are not in non-decreasing length order ($n entries)"; fi
else
  bad "print-config linux-x86_64 with a plain environment"
fi

# 2. A cargo home inside the checkout: its rule comes after the checkout's rule.
# shellcheck disable=SC2086
if run CARGO_HOME="$root/ch" RUSTUP_HOME=/x/rustup-home CARGO_TARGET_DIR=/x/target-dir -- --print-config linux-x86_64; then
  last_wren=$(grep -n "=/wren'," "$tmp/out" | cut -d: -f1 | tail -1)
  first_cargo=$(grep -n "=/cargo'," "$tmp/out" | cut -d: -f1 | head -1)
  if [ -n "$last_wren" ] && [ -n "$first_cargo" ] && [ "$last_wren" -lt "$first_cargo" ]; then
    ok
  else
    bad "the cargo home rule does not come after the checkout rule (wren line $last_wren, cargo line $first_cargo)"
  fi
else
  bad "print-config with a cargo home inside the checkout"
fi

# 3. The tables. /Brepro follows the MSVC table header, -Wl,-S follows the Apple table header.
# shellcheck disable=SC2086
if run $base -- --print-config macos-universal; then
  if grep -A1 -F "[target.'cfg(all(windows, target_env = \"msvc\"))']" "$tmp/out" | grep -q -F '/Brepro'; then ok; else bad "/Brepro is not under the msvc table"; fi
  if grep -A1 -F "[target.'cfg(target_vendor = \"apple\")']" "$tmp/out" | grep -q -F -e '-Wl,-S'; then ok; else bad "-Wl,-S is not under the apple table"; fi
  if grep -q -F "[target.'cfg(all())']" "$tmp/out"; then ok; else bad "no cfg(all()) table"; fi
  if grep -q '^# needles$' "$tmp/out"; then ok; else bad "no '# needles' line"; fi
else
  bad "print-config macos-universal"
fi

# 4. The needle list holds the made-up cargo home (not on Git Bash, where cygpath changes /x).
case $(uname -s) in
  MINGW* | MSYS* | CYGWIN*) ;;
  *)
    # shellcheck disable=SC2086
    run $base -- --print-config linux-x86_64
    if sed -n '/^# needles$/,$p' "$tmp/out" | grep -q -x '/x/cargo-home'; then ok; else bad "the cargo home is not in the needle list"; fi
    ;;
esac

# 5. The refusals, each with exit 64. The environment is the made-up $base, so a cargo config
# file in the real home cannot give the 64 instead; and the message must name the offender.
# refuses <name> <text that the message holds> <VAR=value>...
refuses() {
  name=$1
  holds=$2
  shift 2
  # shellcheck disable=SC2086
  run $base "$@" -- --print-config linux-x86_64
  got=$?
  if [ "$got" -eq 64 ] && grep -q -F -- "$holds" "$tmp/err"; then ok; else bad "$name (wanted 64 and the text '$holds', got $got)"; fi
}
expect_exit "a path with a quote" 64 CARGO_HOME="/x/it's" -- --print-config linux-x86_64
expect_exit "a path with an equals sign" 64 CARGO_TARGET_DIR="/x/a=b" -- --print-config linux-x86_64
refuses "RUSTFLAGS" "  RUSTFLAGS" RUSTFLAGS=-Cx
refuses "CARGO_ENCODED_RUSTFLAGS" "  CARGO_ENCODED_RUSTFLAGS" CARGO_ENCODED_RUSTFLAGS=-Cx
refuses "CARGO_PROFILE_RELEASE_LTO" "  CARGO_PROFILE_RELEASE_LTO" CARGO_PROFILE_RELEASE_LTO=false
refuses "CARGO_BUILD_TARGET" "  CARGO_BUILD_TARGET" CARGO_BUILD_TARGET=x
refuses "RUSTC_WRAPPER" "  RUSTC_WRAPPER" RUSTC_WRAPPER=x
refuses "a target linker" "  CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER" CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x
expect_exit "an unknown set" 64 -- --print-config no-such-set
expect_exit "no set" 64 -- --print-config
expect_exit "no arguments" 64 --
expect_exit "a build with one argument" 64 -- linux-x86_64

# CARGO_BUILD_JOBS cannot change the bytes, so it is allowed.
# shellcheck disable=SC2086
expect_exit "CARGO_BUILD_JOBS is allowed" 0 $base CARGO_BUILD_JOBS=2 -- --print-config linux-x86_64

# A refusal names the offender but never prints its value.
# shellcheck disable=SC2086
run $base RUSTFLAGS=secret-value-text -- --print-config linux-x86_64
if grep -q -x '  RUSTFLAGS' "$tmp/err" && ! grep -q 'secret-value-text' "$tmp/err"; then ok; else bad "the refusal must name RUSTFLAGS and not print its value"; fi

# A non-empty out-dir is refused; an empty one is allowed and stays empty.
mkdir -p "$tmp/full" "$tmp/empty"
: >"$tmp/full/old-file"
# shellcheck disable=SC2086
expect_exit "a non-empty out-dir" 64 $base -- --print-config linux-x86_64 "$tmp/full"
# shellcheck disable=SC2086
expect_exit "an empty out-dir" 0 $base -- --print-config linux-x86_64 "$tmp/empty"
if [ -z "$(ls -A "$tmp/empty")" ]; then ok; else bad "--print-config wrote into the out-dir"; fi
# shellcheck disable=SC2086
run $base -- --print-config linux-x86_64 "$tmp/not-there"
if [ ! -e "$tmp/not-there" ]; then ok; else bad "--print-config created the out-dir"; fi

# 6. A cargo config file that cargo would read and merge.
mkdir -p "$tmp/ch-with-config"
: >"$tmp/ch-with-config/config.toml"
expect_exit "a config.toml in the cargo home" 64 CARGO_HOME="$tmp/ch-with-config" RUSTUP_HOME=/x/r CARGO_TARGET_DIR=/x/t -- --print-config linux-x86_64

mkdir -p "$tmp/up/.cargo" "$tmp/up/inner/packaging/repro"
: >"$tmp/up/.cargo/config.toml"
cp "$src/build-programs.sh" "$src/lib.sh" "$src/scan-paths.sh" "$tmp/up/inner/packaging/repro/" || exit 2
bp_save=$bp
bp=$tmp/up/inner/packaging/repro/build-programs.sh
# shellcheck disable=SC2086
expect_exit "a .cargo/config.toml in a parent folder" 64 $base -- --print-config linux-x86_64
bp=$bp_save

# 7. The parent-folder walk never probes //.cargo (which MSYS2 treats as a UNC path \\.cargo, and
# POSIX leaves implementation-defined).
# shellcheck disable=SC2086
env $base sh -x "$bp" --print-config linux-x86_64 >"$tmp/out" 2>"$tmp/err"
got=$?
if [ "$got" -eq 0 ] && ! grep -q -F '//.cargo' "$tmp/err"; then
  ok
else
  bad "the parent walk probed //.cargo or failed (exit $got)"
fi

echo "test-build-config: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
