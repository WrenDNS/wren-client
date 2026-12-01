#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Builds the unsigned Linux packages of the wren program: a deb for Ubuntu and an rpm for Fedora
# (design sections 7.3, 8.3 and 12 step 9). Each step runs in a container from a pinned image.
#
#   packaging/linux/build.sh <version>
#
# Environment:
#   WREN_PKG_MAINTAINER   the deb Maintainer and the rpm Packager value. No default: the owner
#                         gives it. Never a real person's name or address in this repository.
#                         One line, with no control character and no percent sign.
#   WREN_PKG_OUT          output folder. Default: <repository>/dist/linux (not in git).
#   WREN_PKG_SKIP_BUILD   1 to reuse the program and icons in <output>/work (no cargo run).
#
# The version has no default: the version policy is the owner's. The packages are unsigned
# (design 8.1, signing is step 11): their file names carry ".unsigned". SOURCE_DATE_EPOCH is the
# commit time of HEAD (design 8.3).

set -euo pipefail

if [ "$#" -ne 1 ]; then
  echo "usage: WREN_PKG_MAINTAINER=... $0 <version>" >&2
  exit 64
fi
VERSION=$1
if ! [[ "$VERSION" =~ ^[0-9]+(\.[0-9]+)*$ ]]; then
  echo "the version must be digits and dots, for example 1.2.3" >&2
  exit 64
fi
: "${WREN_PKG_MAINTAINER:?set WREN_PKG_MAINTAINER to the Maintainer value (the owner gives it)}"
# One line, no control character, no percent sign: the value goes into the deb control file and the
# rpm spec, where a new line is a field of its own and a percent sign starts a macro. The scripts
# that write those files check it again (packaging/linux/inside).
if [ "$(printf '%s' "$WREN_PKG_MAINTAINER" | LC_ALL=C tr -d '[:cntrl:]%')" != "$WREN_PKG_MAINTAINER" ]; then
  echo "WREN_PKG_MAINTAINER must be one line, with no control character and no percent sign" >&2
  exit 64
fi

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
OUT=${WREN_PKG_OUT:-$ROOT/dist/linux}
SKIP=${WREN_PKG_SKIP_BUILD:-0}
SDE=$(git -C "$ROOT" log -1 --format=%ct)
RUST_IMAGE=rust:1.99.0-slim-bookworm
UBUNTU_IMAGE=ubuntu:24.04
FEDORA_IMAGE=fedora:45

# Docker on Windows needs the Windows form of a path; Git Bash would otherwise rewrite it.
dpath() {
  if command -v cygpath >/dev/null 2>&1; then cygpath -m "$1"; else printf '%s' "$1"; fi
}
docker_run() {
  MSYS_NO_PATHCONV=1 docker run --rm "$@"
}

mkdir -p "$OUT/work"

if [ "$SKIP" != 1 ]; then
  rm -rf "$OUT/work"
  mkdir -p "$OUT/work"
  docker_run \
    -e "SOURCE_DATE_EPOCH=$SDE" \
    -v "$(dpath "$ROOT"):/src:ro" \
    -v wren-cargo-registry:/usr/local/cargo/registry \
    -v wren-pkg-target:/target \
    -v "$(dpath "$OUT/work"):/out" \
    -w /src "$RUST_IMAGE" sh /src/packaging/linux/inside/build-binary.sh
fi

DEB_OUT="$OUT/$VERSION"
rm -rf "$DEB_OUT"
mkdir -p "$DEB_OUT"

docker_run \
  -e "VERSION=$VERSION" \
  -e "MAINTAINER=$WREN_PKG_MAINTAINER" \
  -e "SOURCE_DATE_EPOCH=$SDE" \
  -v "$(dpath "$ROOT"):/src:ro" \
  -v "$(dpath "$OUT/work"):/in:ro" \
  -v "$(dpath "$DEB_OUT"):/out" \
  "$UBUNTU_IMAGE" sh /src/packaging/linux/inside/make-deb.sh

docker_run \
  -e "VERSION=$VERSION" \
  -e "MAINTAINER=$WREN_PKG_MAINTAINER" \
  -e "SOURCE_DATE_EPOCH=$SDE" \
  -v "$(dpath "$ROOT"):/src:ro" \
  -v "$(dpath "$OUT/work"):/in:ro" \
  -v "$(dpath "$DEB_OUT"):/out" \
  "$FEDORA_IMAGE" sh /src/packaging/linux/inside/make-rpm.sh

(cd "$DEB_OUT" && sha256sum ./*.deb ./*.rpm > SHA256SUMS)
echo "packages in $DEB_OUT:"
cat "$DEB_OUT/SHA256SUMS"
