#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Writes the CycloneDX SBOMs of the shipped programs and a SHA256SUMS for them (design 8.4,
# build step 10).
#
#   packaging/repro/make-sbom.sh <out-dir>
#
# One SBOM per shipped program and target: the wren program for four targets, and the MSI
# custom-action DLL for Windows only. The files are CycloneDX 1.5 JSON, made by cargo-cyclonedx
# 0.5.10. The tool writes its files beside the Cargo.toml files; this script moves nothing out
# of the tree but the SBOMs it keeps, and removes the rest.
#
# Environment:
#   SOURCE_DATE_EPOCH  build time written into the files. Default: the commit time of HEAD.
#                      With it set, the tool writes no serial number, so two runs give the
#                      same bytes.
#   WREN_SBOM_TOOLS    folder for the pinned cargo-cyclonedx. Default: $RUNNER_TEMP (or target/
#                      under the repository) plus /cargo-cyclonedx-0.5.10. It is installed once
#                      and reused.
#   CI                 when set (GitHub Actions sets it), git and python3 are required. Elsewhere
#                      a missing one skips its check with a note.
#
# Why the checkout path is cut: the tool writes the absolute path of the workspace into the
# "bom-ref" and "dependsOn" fields of the workspace crates. The sed below keeps only the part
# from crates/ or tools/ on. Registry crates carry no path, so they are not changed.
#
# The script fails when a check fails. It never writes a half-made SHA256SUMS.
# Uses cargo, sed, find, grep and sort, plus git and python3 for their checks.

set -eu

fail() {
  echo "make-sbom: $*" >&2
  exit 1
}

# need <command> <what> : true when the command exists. Without it, CI stops and a local run
# skips <what> with a note.
need() {
  if command -v "$1" >/dev/null 2>&1; then
    return 0
  fi
  if [ -n "${CI:-}" ]; then
    fail "$1 is required in CI"
  fi
  echo "make-sbom: note: $1 not found, $2 skipped" >&2
  return 1
}

if [ "$#" -ne 1 ]; then
  echo "usage: $0 <out-dir>" >&2
  exit 64
fi
mkdir -p "$1"
OUT=$(cd "$1" && pwd)
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
cd "$ROOT"

# The commit time keeps the output the same on every run of the same commit.
if [ -z "${SOURCE_DATE_EPOCH:-}" ]; then
  need git "the commit time" || fail "set SOURCE_DATE_EPOCH, git is not available"
  SOURCE_DATE_EPOCH=$(git log -1 --format=%ct)
fi
export SOURCE_DATE_EPOCH

# Refuse to start with SBOM files already in the tree. The cleanup below would delete them.
stale=$(find crates tools \( -name '*.cdx.json' -o -name '*.cdx.xml' \) -print)
if [ -n "$stale" ]; then
  echo "$stale" >&2
  fail "remove these SBOM files from the tree first"
fi

# From here on the cleanup runs at exit. It removes only the files this run makes.
work=$(mktemp -d) || fail "cannot make a temporary folder"
trap 'rm -rf "$work"; find crates tools \( -name "*.cdx.json" -o -name "*.cdx.xml" \) -delete' EXIT

# The pinned tool. A version without an operator installs exactly that version.
TOOLS=${WREN_SBOM_TOOLS:-${RUNNER_TEMP:-$ROOT/target}/cargo-cyclonedx-0.5.10}
if ! "$TOOLS/bin/cargo-cyclonedx" cyclonedx --version 2>/dev/null | grep -q '0\.5\.10'; then
  cargo install cargo-cyclonedx --version 0.5.10 --locked --root "$TOOLS"
fi
PATH="$TOOLS/bin:$PATH"
export PATH

# Rewrites the checkout path in one SBOM. The output is a new file, so the input stays as made.
cut_path() {
  sed -E 's,path\+file://[^"#]*/(crates|tools)/,path+file:///\1/,g' "$1" >"$2"
}

for t in x86_64-unknown-linux-gnu x86_64-pc-windows-msvc aarch64-apple-darwin x86_64-apple-darwin; do
  cargo cyclonedx -q --format json --spec-version 1.5 --describe binaries --target "$t" --target-in-filename
  cut_path "crates/wren/wren_bin_$t.cdx.json" "$OUT/wren_$t.cdx.json"
  if [ "$t" = x86_64-pc-windows-msvc ]; then
    cut_path "crates/wren-msi-ca/wren_msi_ca_cdylib_$t.cdx.json" "$OUT/wren-msi-ca_$t.cdx.json"
  fi
  find crates tools -name '*.cdx.json' -delete
done

FILES="wren_x86_64-unknown-linux-gnu.cdx.json wren_x86_64-pc-windows-msvc.cdx.json wren-msi-ca_x86_64-pc-windows-msvc.cdx.json wren_aarch64-apple-darwin.cdx.json wren_x86_64-apple-darwin.cdx.json"

# Checks. Each one fails the script.
for f in $FILES; do
  [ -s "$OUT/$f" ] || fail "$f is missing or empty"
done

if need python3 "the JSON check"; then
  for f in $FILES; do
    python3 -m json.tool "$OUT/$f" >/dev/null || fail "$f is not valid JSON"
  done
fi

# The test-only crate must not reach a shipped SBOM. grep exits 1 when nothing matches.
for f in $FILES; do
  rc=0
  grep -q testwriter "$OUT/$f" || rc=$?
  [ "$rc" -eq 1 ] || fail "$f names testwriter, or grep failed"
done

# The build machine's own paths. The needle file holds the checkout, the home folder and the
# cargo home. A home folder of fewer than 5 characters is dropped by scan-paths.sh, as designed.
{
  printf '%s\n' "$ROOT"
  printf '%s\n' "${HOME:-}"
  printf '%s\n' "${CARGO_HOME:-${HOME:-}/.cargo}"
} >"$work/needles"
set --
for f in $FILES; do
  set -- "$@" "$OUT/$f"
done
sh "$ROOT/packaging/repro/scan-paths.sh" "$work/needles" "$@" || fail "an SBOM holds a path of the build machine"

# The tool must not change the tree (it may rewrite Cargo.lock, since it has no --locked).
if need git "the clean-tree check"; then
  changed=$(git -C "$ROOT" status --porcelain)
  if [ -n "$changed" ]; then
    echo "$changed" >&2
    fail "the tree changed while the SBOMs were made"
  fi
fi

. "$ROOT/packaging/repro/lib.sh"
sums_write "$OUT" $FILES || fail "cannot write SHA256SUMS"
echo "make-sbom: wrote the SBOMs and SHA256SUMS to $OUT"
