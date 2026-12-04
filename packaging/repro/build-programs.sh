#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# The one way a release program is built (design 8.3, plan part 1c).
#
#   sh packaging/repro/build-programs.sh <set> <out-dir>
#   sh packaging/repro/build-programs.sh --print-config <set> [<out-dir>]
#
# Sets:
#   linux-x86_64      x86_64-unknown-linux-gnu, wren
#   windows-x86_64    x86_64-pc-windows-msvc, wren.exe and wren_msi_ca.dll in ONE cargo run
#   macos-universal   aarch64-apple-darwin and x86_64-apple-darwin, joined with lipo into wren
#                     (the two thin files are kept in thin/aarch64 and thin/x86_64)
#   windows-gnu-test  x86_64-pc-windows-gnu, wren.exe. A local test on a Windows host. It is
#                     never a release.
#
# <out-dir> must not exist or must be empty, so that no stale file is ever compared. The script
# writes the programs, SHA256SUMS (hashes of the programs) and build-info.txt (the tools and
# settings of this run; it holds private paths, so keep it out of commits and issues).
#
# Why one script: every release program must get the same flags on every system, so the same
# source gives the same bytes. The flags go in a generated file that cargo reads with --config.
# Cargo merges that file with .cargo/config.toml. No RUSTFLAGS value is used anywhere, because
# it would replace the crt-static setting.
#
# What the flags do:
#   --remap-path-prefix  hides the checkout, the cargo home, the rustup home and the target
#                        folder. The most specific path comes last, because the last matching
#                        remap wins.
#   /Brepro              (Windows MSVC) the linker writes no time stamp into the program.
#   -Wl,-S               (macOS) Apple's linker otherwise makes the program's UUID depend on the
#                        length of the target folder's path.
#
# The script refuses (exit 64) any setting that could change the bytes behind its back: some
# environment variables, a cargo config file outside the repository, a bad path. There is no
# switch that skips a check or the path scan, and there must never be one.
#
# --print-config prints the flags file, then "# needles" and the needle list. It runs the
# refusals, writes nothing to any out-dir and builds nothing. The tests use it.
#
# Exit codes: 0 done, 64 refused or wrong use, other: a failed step.
# Works with dash, BSD tools (macOS) and Git Bash. Needs rustup, cargo and git.

set -eu

print_config=0
if [ "${1:-}" = "--print-config" ]; then
  print_config=1
  shift
  if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
    echo "usage: $0 --print-config <set> [<out-dir>]" >&2
    exit 64
  fi
  SET=$1
  OUT=${2:-}
else
  if [ "$#" -ne 2 ]; then
    echo "usage: $0 <set> <out-dir>" >&2
    echo "       $0 --print-config <set> [<out-dir>]" >&2
    exit 64
  fi
  SET=$1
  OUT=$2
fi

# 1. The repository root. Cargo reads its config from the current folder, so go there. A relative
# out-dir is read from the folder the script was started in, so fix it first.
case $OUT in
  "" | /* | [A-Za-z]:*) ;;
  *) OUT=$PWD/$OUT ;;
esac
ROOT=$(cd "$(dirname "$0")/../.." && pwd -P)
cd "$ROOT"
. "$ROOT/packaging/repro/lib.sh"

windows=0
case $(uname -s) in
  MINGW* | MSYS* | CYGWIN*) windows=1 ;;
esac

# On Windows write each path in both forms (backslash and mixed). Elsewhere there is one.
native() { if [ "$windows" = 1 ]; then cygpath -w "$1"; else printf '%s\n' "$1"; fi; }
mixed() { if [ "$windows" = 1 ]; then cygpath -m "$1"; else printf '%s\n' "$1"; fi; }

# 2. Refusals. Each one names the offender.
case $SET in
  linux-x86_64)
    TARGETS=x86_64-unknown-linux-gnu
    PKGS="-p wren"
    FILES=wren
    ;;
  windows-x86_64)
    TARGETS=x86_64-pc-windows-msvc
    PKGS="-p wren -p wren-msi-ca"
    FILES="wren.exe wren_msi_ca.dll"
    ;;
  macos-universal)
    TARGETS="aarch64-apple-darwin x86_64-apple-darwin"
    PKGS="-p wren"
    FILES=wren
    ;;
  windows-gnu-test)
    TARGETS=x86_64-pc-windows-gnu
    PKGS="-p wren"
    FILES=wren.exe
    ;;
  *)
    echo "build-programs: unknown set: $SET" >&2
    exit 64
    ;;
esac

if [ -n "$OUT" ] && [ -e "$OUT" ]; then
  if [ ! -d "$OUT" ] || [ -n "$(ls -A "$OUT" 2>/dev/null)" ]; then
    echo "build-programs: the out-dir exists and is not empty: $OUT" >&2
    exit 64
  fi
fi

# Only the names are printed, never the values. Windows environment names ignore case.
grep_flags=-E
if [ "$windows" = 1 ]; then grep_flags=-iE; fi
bad_env=$(env | LC_ALL=C grep "$grep_flags" '^(RUSTFLAGS|CARGO_ENCODED_RUSTFLAGS|RUSTC|RUSTUP_TOOLCHAIN|RUSTC_WRAPPER|RUSTC_WORKSPACE_WRAPPER|RUSTC_BOOTSTRAP|CARGO_PROFILE_[A-Z0-9_]+|CARGO_TARGET_[A-Z0-9_]+_(RUSTFLAGS|LINKER|RUNNER|AR)|CARGO_UNSTABLE_[A-Z0-9_]+|CARGO_BUILD_[A-Z0-9_]+)=' | grep -iv '^CARGO_BUILD_JOBS=' | cut -d= -f1)
if [ -n "$bad_env" ]; then
  echo "build-programs: these environment settings can change the bytes of the build:" >&2
  printf '  %s\n' $bad_env >&2
  echo "Unset them. There is no switch that skips this check." >&2
  exit 64
fi

# 3. Paths. Cargo reads a relative CARGO_TARGET_DIR from the current folder; make all absolute.
CH=${CARGO_HOME:-$HOME/.cargo}
RH=${RUSTUP_HOME:-$HOME/.rustup}
TD=${CARGO_TARGET_DIR:-$ROOT/target}
for name in CH RH TD; do
  eval "val=\$$name"
  case $val in
    /* | [A-Za-z]:*) ;;
    *) eval "$name=\$ROOT/\$val" ;;
  esac
  eval "val=\$$name"
  case $val in
    *\'* | *=*)
      echo "build-programs: the path of $name holds ' or =, which the flags file cannot carry: $val" >&2
      exit 64
      ;;
  esac
done
case $ROOT in
  *\'* | *=*)
    echo "build-programs: the path of the checkout holds ' or =: $ROOT" >&2
    exit 64
    ;;
esac

# Cargo merges every config file it finds. Only the repository's own may exist.
ch_base=${CH%/}
for f in "$ch_base/config.toml" "$ch_base/config"; do
  if [ -e "$f" ]; then
    echo "build-programs: cargo would read this config file and merge it into the build: $f" >&2
    exit 64
  fi
done
# Walk only the parent folders that cargo itself walks. On Windows Git Bash, ROOT is /d/... (or a
# path under the MSYS root), so walk its Windows path and stop at the drive or UNC share root; do
# not climb past a drive root to /, and never form //.cargo (which MSYS2 treats as a UNC path).
walk_start=$(mixed "$ROOT")
dir=$(dirname "$walk_start")
while [ "$dir" != "$walk_start" ]; do
  base=${dir%/}
  for f in "$base/.cargo/config.toml" "$base/.cargo/config"; do
    if [ -e "$f" ]; then
      echo "build-programs: cargo would read this config file in a parent folder of the checkout: $f" >&2
      exit 64
    fi
  done
  case $dir in
    / | [A-Za-z]: | [A-Za-z]:/) break ;;
    //?*/*)
      rest=${dir#//}
      case $rest in
        */*/*) ;;
        *) break ;;
      esac
      ;;
  esac
  parent=$(dirname "$dir")
  if [ "$parent" = "$dir" ]; then break; fi
  dir=$parent
done
if [ -e "$ROOT/.cargo/config" ]; then
  echo "build-programs: $ROOT/.cargo/config exists; only .cargo/config.toml is allowed" >&2
  exit 64
fi

# 5. Environment.
if [ "$print_config" = 0 ]; then
  if [ -z "${SOURCE_DATE_EPOCH:-}" ]; then
    if ! command -v git >/dev/null 2>&1; then
      echo "build-programs: git is missing and SOURCE_DATE_EPOCH is not set" >&2
      exit 64
    fi
    SOURCE_DATE_EPOCH=$(git -C "$ROOT" log -1 --format=%ct 2>/dev/null) || SOURCE_DATE_EPOCH=
    if [ -z "$SOURCE_DATE_EPOCH" ]; then
      echo "build-programs: git cannot read the commit time (not a git checkout?) and SOURCE_DATE_EPOCH is not set" >&2
      exit 64
    fi
  fi
  export SOURCE_DATE_EPOCH
  export CARGO_INCREMENTAL=0
  if [ "$SET" = macos-universal ]; then
    # Without the deployment target the arm64 minos field changes the bytes.
    export MACOSX_DEPLOYMENT_TARGET=13.0 ZERO_AR_DATE=1
  fi
fi

# 6. The flags file lives in a temporary folder, never in the tree (Linux mounts it read-only).
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cfg=$work/repro.toml
needles=$work/needles
pairs=$work/pairs
: >"$pairs"
: >"$needles"
for pair in "$RH=/rustup" "$CH=/cargo" "$ROOT=/wren" "$TD=/target"; do
  from=${pair%=*}
  to=${pair##*=}
  a=$(native "$from")
  b=$(mixed "$from")
  printf '%s=%s\n' "$a" "$to" >>"$pairs"
  printf '%s\n' "$a" >>"$needles"
  if [ "$b" != "$a" ]; then
    printf '%s=%s\n' "$b" "$to" >>"$pairs"
    printf '%s\n' "$b" >>"$needles"
  fi
done
native "$HOME" >>"$needles"
if [ -n "${GITHUB_WORKSPACE:-}" ]; then printf '%s\n' "$GITHUB_WORKSPACE" >>"$needles"; fi
if [ -n "${RUNNER_TEMP:-}" ]; then printf '%s\n' "$RUNNER_TEMP" >>"$needles"; fi

{
  echo "[target.'cfg(all())']"
  echo "rustflags = ["
  # Shortest FROM first: the last matching remap wins, so the most specific path wins.
  awk -F= '{print length($1) " " $0}' "$pairs" | LC_ALL=C sort -k1,1n -k2 | cut -d' ' -f2- |
    while IFS= read -r line; do
      printf "  '--remap-path-prefix=%s',\n" "$line"
    done
  echo "]"
  echo "[target.'cfg(all(windows, target_env = \"msvc\"))']"
  echo "rustflags = ['-C', 'link-arg=/Brepro']"
  echo "# Fallback (i), only if CI shows debug-directory bytes differing: ['-C', 'link-arg=/Brepro', '-C', 'link-arg=/DEBUG:NONE']"
  echo "# Fallback (ii), only if CARGO_HOME changes the bytes: add '--cfg', 'windows_raw_dylib'"
  echo "[target.'cfg(target_vendor = \"apple\")']"
  echo "rustflags = ['-C', 'link-arg=-Wl,-S']"
} >"$cfg"

# 15. --print-config stops here.
if [ "$print_config" = 1 ]; then
  cat "$cfg"
  echo "# needles"
  cat "$needles"
  exit 0
fi

# 7. Print the flags file to the log.
echo "== flags file"
cat "$cfg"

mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd -P)
TDM=$(mixed "$TD")

# 8. Add a missing target. An installed one is skipped, so the script works offline.
# The cargo call first lets rustup install the pinned toolchain when a fresh runner lacks it.
cargo -V >/dev/null
for t in $TARGETS; do
  rustup target list --installed | grep -qx "$t" || rustup target add "$t"
done

# 9. Build. With --target, the flags do not reach build scripts or proc-macros.
for t in $TARGETS; do
  # shellcheck disable=SC2086
  cargo build --release --locked --target "$t" $PKGS --config "$(mixed "$cfg")"
done

# 10. Copy the programs.
if [ "$SET" = macos-universal ]; then
  mkdir -p "$OUT/thin/aarch64" "$OUT/thin/x86_64"
  cp "$TDM/aarch64-apple-darwin/release/wren" "$OUT/thin/aarch64/wren"
  cp "$TDM/x86_64-apple-darwin/release/wren" "$OUT/thin/x86_64/wren"
  lipo -create "$OUT/thin/aarch64/wren" "$OUT/thin/x86_64/wren" -output "$OUT/wren"
  LIST="wren thin/aarch64/wren thin/x86_64/wren"
else
  LIST=
  for f in $FILES; do
    cp "$TDM/$TARGETS/release/$f" "$OUT/$f"
    LIST="$LIST $f"
  done
fi

# 11. The path scan. A hit fails the build.
# shellcheck disable=SC2086
(cd "$OUT" && sh "$ROOT/packaging/repro/scan-paths.sh" "$needles" $LIST)

# 12. The Windows MSVC programs must not need a Visual C++ runtime DLL.
if [ "$SET" = windows-x86_64 ]; then
  for f in $LIST; do
    pwsh -NoProfile -File "$ROOT/packaging/windows/check-imports.ps1" -Path "$(native "$OUT/$f")"
  done
fi

# 13. Hashes of the programs.
# shellcheck disable=SC2086
sums_write "$OUT" $LIST
cat "$OUT/SHA256SUMS"

# 14. The record of this run. It never fails the build: every command may be missing.
set +e
{
  echo "set: ${SET:-}"
  echo "targets: ${TARGETS:-}"
  echo "SOURCE_DATE_EPOCH: ${SOURCE_DATE_EPOCH:-}"
  if command -v git >/dev/null 2>&1; then
    echo "git HEAD: $(git -C "$ROOT" rev-parse HEAD 2>&1 || echo '(failed: git rev-parse HEAD)')"
  fi
  rustc -vV 2>&1 || echo "(failed: rustc -vV)"
  cargo -V 2>&1 || echo "(failed: cargo -V)"
  echo "== flags file"
  cat "$cfg"
  echo "== environment"
  env | LC_ALL=C grep -E '^(CARGO|RUST)' | LC_ALL=C sort
  echo "ImageOS: ${ImageOS:-}"
  echo "ImageVersion: ${ImageVersion:-}"
  echo "WREN_IMAGE: ${WREN_IMAGE:-}"
  case $SET in
    linux-x86_64)
      echo "ld: $(ld --version 2>&1 | head -1 || echo '(failed: ld --version)')"
      echo "cc: $(cc --version 2>&1 | head -1 || echo '(failed: cc --version)')"
      echo "ldd: $(ldd --version 2>&1 | head -1 || echo '(failed: ldd --version)')"
      echo "debian_version: $(cat /etc/debian_version 2>&1 || echo '(failed: cat /etc/debian_version)')"
      ;;
    macos-universal)
      sw_vers 2>&1 || echo "(failed: sw_vers)"
      echo "xcode-select -p: $(xcode-select -p 2>&1 || echo '(failed: xcode-select -p)')"
      echo "DEVELOPER_DIR: ${DEVELOPER_DIR:-}"
      echo "sdk version: $(xcrun --show-sdk-version 2>&1 || echo '(failed: xcrun --show-sdk-version)')"
      echo "sdk build: $(xcrun --show-sdk-build-version 2>&1 || echo '(failed: xcrun --show-sdk-build-version)')"
      echo "ld -v: $(ld -v 2>&1 || echo '(failed: ld -v)')"
      echo "clang: $(clang --version 2>&1 | head -1 || echo '(failed: clang --version)')"
      echo "MACOSX_DEPLOYMENT_TARGET: ${MACOSX_DEPLOYMENT_TARGET:-}"
      ;;
    windows-*)
      pwsh -NoProfile -File "$ROOT/packaging/repro/toolchain-windows.ps1" 2>&1 || echo "(failed: toolchain-windows.ps1)"
      echo "== V32: .pdb names inside the programs"
      (cd "$OUT" && LC_ALL=C grep -a -o '[A-Za-z0-9_.:/\\-]*\.pdb' $LIST 2>&1 | sort -u)
      ;;
  esac
} >"$OUT/build-info.txt" 2>&1
set -e
echo "build-programs: done. Programs, SHA256SUMS and build-info.txt are in $OUT"
