#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Builds the unsigned Linux packages of the wren program: a deb for Ubuntu and an rpm for Fedora
# (design sections 7.3, 8.3 and 12 step 9). Each step runs in a container from an image that
# packaging/linux/images.env pins by digest. The program is built by the shared script
# packaging/repro/build-programs.sh, so it gets the same flags as on every other system.
#
#   packaging/linux/build.sh <version>
#
# Environment:
#   WREN_PKG_MAINTAINER   the deb Maintainer and the rpm Packager value. No default: the owner
#                         gives it. Never a real person's name or address in this repository.
#                         One line, with no control character and no percent sign.
#   WREN_PKG_OUT          output folder. Default: <repository>/dist/linux (not in git).
#   WREN_PKG_SKIP_BUILD   1 to reuse the program and icons in <output>/work (no cargo run).
#   WREN_PKG_TARGET_VOLUME     Docker volume of cargo's target folder. Default: wren-pkg-target.
#   WREN_PKG_INNER_TARGET      where that volume is mounted in the container. Default: /wren-target.
#   WREN_PKG_INNER_CARGO_HOME  CARGO_HOME in the container; the registry volume is mounted at
#                              <it>/registry. Default: /usr/local/cargo.
#
# The last three settings exist for the reproducibility test: a second build with other volume
# and folder names must give the same bytes. An inner path must be absolute, hold no quote, equals
# sign or space, and differ from /wren-src. The build refuses any other value (exit 64). Pick
# names that are not a prefix of another path: "/src" would match the remapped
# "/cargo/registry/src/...".
#
# The version has no default: the version policy is the owner's. The packages are unsigned
# (design 8.1, signing is step 11): their file names carry ".unsigned". SOURCE_DATE_EPOCH is the
# commit time of HEAD (design 8.3).

set -euo pipefail

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
# shellcheck source=packaging/linux/images.env
. "$ROOT/packaging/linux/images.env"
# shellcheck source=packaging/repro/lib.sh
. "$ROOT/packaging/repro/lib.sh"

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

OUT=${WREN_PKG_OUT:-$ROOT/dist/linux}
SKIP=${WREN_PKG_SKIP_BUILD:-0}
SDE=$(git -C "$ROOT" log -1 --format=%ct)
TARGET_VOLUME=${WREN_PKG_TARGET_VOLUME:-wren-pkg-target}
INNER_TARGET=${WREN_PKG_INNER_TARGET:-/wren-target}
INNER_CARGO_HOME=${WREN_PKG_INNER_CARGO_HOME:-/usr/local/cargo}

# An image without a digest could change under the build. Refuse it, whatever set the value.
for image in "$RUST_IMAGE" "$UBUNTU_IMAGE" "$FEDORA_IMAGE"; do
  if ! printf '%s\n' "$image" | grep -Eq '@sha256:[0-9a-f]{64}$'; then
    echo "image without a sha256 digest: $image" >&2
    exit 64
  fi
done

# The inner paths go into the remap flags, which cargo reads as "from=to" text, and into the
# needle list of the path scan. So they must be plain absolute paths, and /wren-src is the
# source mount.
check_inner() {
  case $2 in
    /wren-src | /wren-src/* | /out | /out/* | /usr/local/rustup | /usr/local/rustup/*) ;;
    /*)
      # A path under 5 characters would be dropped from the scan, so a failed remap would pass.
      # A colon would be read by docker as mount options.
      case $2 in
        *\'* | *=* | *' '* | *:*) ;;
        ?? | ??? | ???? | ?) ;;
        *) return 0 ;;
      esac
      ;;
  esac
  echo "$1 must be an absolute path of 5 or more characters with no quote, equals sign, space or colon, and not /wren-src, /out or /usr/local/rustup" >&2
  exit 64
}
check_inner WREN_PKG_INNER_TARGET "$INNER_TARGET"
check_inner WREN_PKG_INNER_CARGO_HOME "$INNER_CARGO_HOME"
# The two folders must not be the same or inside each other: the volumes would overlap.
case "$INNER_TARGET/" in
  "$INNER_CARGO_HOME/"*)
    echo "WREN_PKG_INNER_TARGET and WREN_PKG_INNER_CARGO_HOME must not be nested" >&2
    exit 64
    ;;
esac
case "$INNER_CARGO_HOME/" in
  "$INNER_TARGET/"*)
    echo "WREN_PKG_INNER_TARGET and WREN_PKG_INNER_CARGO_HOME must not be nested" >&2
    exit 64
    ;;
esac

# Docker on Windows needs the Windows form of a path; Git Bash would otherwise rewrite it.
dpath() {
  if command -v cygpath >/dev/null 2>&1; then cygpath -m "$1"; else printf '%s' "$1"; fi
}
docker_run() {
  MSYS_NO_PATHCONV=1 docker run --rm "$@"
}

mkdir -p "$OUT/work"

# The needle file lists the paths of this machine that must not appear in a package: the checkout,
# the output folder and the home folder, each in its native and its Windows form. The deb and rpm
# containers read it at /needles and scan the unpacked packages with it.
NEEDLES=$(mktemp)
trap 'rm -f "$NEEDLES"' EXIT
for path in "$ROOT" "$OUT" "$HOME"; do
  # dpath prints no newline, so both lines are written by one printf.
  printf '%s\n' "$path" "$(dpath "$path")" >>"$NEEDLES"
done

if [ "$SKIP" != 1 ]; then
  rm -rf "$OUT/work"
  mkdir -p "$OUT/work"
  # The source is at /wren-src, read only. The shared script remaps that path, the cargo home and
  # the target folder out of the program. The names of the inner paths must not change the bytes;
  # the reproducibility test proves that with other names.
  docker_run \
    -e "SOURCE_DATE_EPOCH=$SDE" \
    -e "WREN_IMAGE=$RUST_IMAGE" \
    -e "CARGO_HOME=$INNER_CARGO_HOME" \
    -e "CARGO_TARGET_DIR=$INNER_TARGET" \
    -v "$(dpath "$ROOT"):/wren-src:ro" \
    -v "wren-cargo-registry:$INNER_CARGO_HOME/registry" \
    -v "$TARGET_VOLUME:$INNER_TARGET" \
    -v "$(dpath "$OUT/work"):/out" \
    -w /wren-src "$RUST_IMAGE" sh /wren-src/packaging/linux/inside/build-binary.sh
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
  -v "$(dpath "$NEEDLES"):/needles:ro" \
  "$UBUNTU_IMAGE" sh /src/packaging/linux/inside/make-deb.sh

docker_run \
  -e "VERSION=$VERSION" \
  -e "MAINTAINER=$WREN_PKG_MAINTAINER" \
  -e "SOURCE_DATE_EPOCH=$SDE" \
  -v "$(dpath "$ROOT"):/src:ro" \
  -v "$(dpath "$OUT/work"):/in:ro" \
  -v "$(dpath "$DEB_OUT"):/out" \
  -v "$(dpath "$NEEDLES"):/needles:ro" \
  "$FEDORA_IMAGE" sh /src/packaging/linux/inside/make-rpm.sh

# sums_write (packaging/repro/lib.sh) writes the same text on every system.
sums_write "$DEB_OUT" "wren_${VERSION}_amd64.unsigned.deb" "wren-${VERSION}-1.x86_64.unsigned.rpm"
echo "packages in $DEB_OUT:"
cat "$DEB_OUT/SHA256SUMS"
