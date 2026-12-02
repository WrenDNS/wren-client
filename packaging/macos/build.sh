#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Builds the unsigned macOS package of the wren program (design sections 7.2, 8.3 and 12 step 9).
# It runs on a Mac only. The program is the universal file of the shared build script
# packaging/repro/build-programs.sh, so it gets the same flags as on every other system.
#
#   packaging/macos/build.sh <version>
#
# <version> is X.Y.Z or X.Y.Z.N: plain numbers, no leading zero, at most 9 digits each. There is no
# default. CFBundleShortVersionString is the first three fields, CFBundleVersion and the package
# version are the whole version.
#
# Environment:
#   WREN_PKG_OUT       output folder. Default: <repository>/dist/macos (not in git). It must be
#                      empty or missing.
#   WREN_PKG_PROGRAMS  a folder written by build-programs.sh macos-universal. When it is unset, this
#                      script runs that script into <output>/programs.
#   SOURCE_DATE_EPOCH  the time of every file in the package. Default: the commit time of HEAD.
#
# The script refuses with exit 64 when: the version is bad (checked first), the system is not
# Darwin, the output folder is not empty, the program does not match its SHA256SUMS line, the
# program is not exactly arm64 and x86_64, a slice does not have minimum system 13.0, or the staged
# tree differs from test/expected-files.txt.
#
# The package is unsigned: its file name carries ".unsigned" and it is not a release (design 8.1).
#
# STEP 11 (not here): no signing, no notarisation, no Team ID, no entitlements file.
#   Order then: stage, sign the program, sign the bundle (the uninstall file is already in
#   Resources, so the seal covers it), pkgbuild, sign the package, notarise, staple. No ad-hoc
#   signature goes into the unsigned package.

set -euo pipefail

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
# shellcheck source=packaging/repro/lib.sh
. "$ROOT/packaging/repro/lib.sh"

# The result of gate E0 (does the package change the owner or mode of /Applications?). 0: the
# Bom entry of /Applications stays as pkgbuild writes it. 1: fallback (a), the component says
# overwrite-permissions="false", so the existing folder keeps its owner and mode.
APPLICATIONS_KEEP_PERMISSIONS=0

die() {
  echo "wren-pkg: $*" >&2
  exit 64
}

if [ "$#" -ne 1 ]; then
  echo "usage: $0 <version>" >&2
  exit 64
fi
VERSION=$1
PART='(0|[1-9][0-9]{0,8})'
VERSION_RE="^$PART\\.$PART\\.$PART(\\.$PART)?\$"
[[ "$VERSION" =~ $VERSION_RE ]] || die "bad version"
SHORT=$(printf '%s' "$VERSION" | cut -d. -f1-3)

[ "$(uname -s)" = Darwin ] || die "this script runs on a Mac only"

OUT=${WREN_PKG_OUT:-$ROOT/dist/macos}
if [ -e "$OUT" ]; then
  if [ ! -d "$OUT" ] || [ -n "$(ls -A "$OUT")" ]; then
    die "the output folder is not empty: $OUT"
  fi
fi
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd -P)

if [ -n "${SOURCE_DATE_EPOCH:-}" ]; then
  SDE=$SOURCE_DATE_EPOCH
else
  # The commit must be this checkout's own: git would otherwise find a repository in a parent folder.
  TOP=$(git -C "$ROOT" rev-parse --show-toplevel 2>/dev/null) || die "no SOURCE_DATE_EPOCH and no git commit time"
  [ "$(cd "$TOP" && pwd -P)" = "$(cd "$ROOT" && pwd -P)" ] || die "no SOURCE_DATE_EPOCH, and $ROOT is not the top of a git checkout"
  SDE=$(git -C "$ROOT" log -1 --format=%ct) || die "no SOURCE_DATE_EPOCH and no git commit time"
fi
case $SDE in '' | *[!0-9]*) die "SOURCE_DATE_EPOCH must be digits" ;; esac

if [ -n "${WREN_PKG_PROGRAMS:-}" ]; then
  PROGRAMS=$WREN_PKG_PROGRAMS
else
  PROGRAMS=$OUT/programs
  SOURCE_DATE_EPOCH=$SDE sh "$ROOT/packaging/repro/build-programs.sh" macos-universal "$PROGRAMS"
fi
PROGRAMS=$(cd "$PROGRAMS" && pwd -P) || die "no programs folder"
if [ ! -f "$PROGRAMS/wren" ] || [ ! -f "$PROGRAMS/SHA256SUMS" ]; then
  die "the programs folder has no wren or SHA256SUMS"
fi

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
STAGE=$WORK/root
SCRIPTS=$WORK/scripts
APP=$STAGE/Applications/Wren.app
MAC=$ROOT/packaging/macos

# The program must be the one the shared build made, byte for byte. The checks read a private
# copy, and that copy goes into the package, so the file cannot change between check and use.
WANT=$(awk '$2 == "wren" { print $1 }' "$PROGRAMS/SHA256SUMS")
if [ "$(printf '%s\n' "$WANT" | wc -l | tr -d ' ')" != 1 ] || [ "${#WANT}" -ne 64 ]; then
  die "no single wren line in SHA256SUMS"
fi
PROGRAM=$WORK/wren
cp "$PROGRAMS/wren" "$PROGRAM"
HAVE=$(hash_of "$PROGRAM") || die "cannot hash the program"
[ "$HAVE" = "$WANT" ] || die "the program hash does not match SHA256SUMS"

ARCHS=$(lipo -archs "$PROGRAM" | tr ' ' '\n' | LC_ALL=C sort | tr '\n' ' ')
[ "$ARCHS" = "arm64 x86_64 " ] || die "the program must have exactly arm64 and x86_64, not: $ARCHS"
for arch in arm64 x86_64; do
  MINOS=$(otool -arch "$arch" -l "$PROGRAM" | awk '
    $1 == "cmd" && $2 == "LC_BUILD_VERSION" { b = 1; next }
    $1 == "cmd" && $2 == "LC_VERSION_MIN_MACOSX" { v = 1; next }
    b && $1 == "minos" { print $2; b = 0 }
    v && $1 == "version" { print $2; v = 0 }')
  [ "$MINOS" = 13.0 ] || die "the $arch slice has minimum system '$MINOS', not 13.0"
done

# The icon: both tools are built from source with rustc, and no OS tool draws anything.
rustc --edition 2024 -O -o "$WORK/make-icons" "$ROOT/packaging/linux/tools/make-icons.rs"
"$WORK/make-icons" "$WORK/icons"
rustc --edition 2024 -O -o "$WORK/make-icns" "$MAC/tools/make-icns.rs"

# Stage the tree. install -m sets every mode, so the umask does not matter.
install -d -m 0755 "$STAGE" "$STAGE/Applications" "$APP" "$APP/Contents" "$APP/Contents/MacOS" \
  "$APP/Contents/Resources" "$STAGE/Library" "$STAGE/Library/LaunchAgents" "$SCRIPTS"
sed -e "s/@SHORT_VERSION@/$SHORT/" -e "s/@BUNDLE_VERSION@/$VERSION/" "$MAC/payload/Info.plist" >"$WORK/Info.plist"
install -m 0644 "$WORK/Info.plist" "$APP/Contents/Info.plist"
install -m 0755 "$PROGRAM" "$APP/Contents/MacOS/wren"
"$WORK/make-icns" "$WORK/icons" "$WORK/Wren.icns"
install -m 0644 "$WORK/Wren.icns" "$APP/Contents/Resources/Wren.icns"
install -m 0644 "$ROOT/LICENSE" "$APP/Contents/Resources/LICENSE"
install -m 0644 "$MAC/payload/com.wrendns.wren.plist" "$STAGE/Library/LaunchAgents/com.wrendns.wren.plist"

plutil -lint "$APP/Contents/Info.plist" >/dev/null
plutil -lint "$STAGE/Library/LaunchAgents/com.wrendns.wren.plist" >/dev/null
[ "$(plutil -extract CFBundleIdentifier raw "$APP/Contents/Info.plist")" = com.wrendns.wren ] || die "bad bundle identifier"
[ "$(plutil -extract CFBundleShortVersionString raw "$APP/Contents/Info.plist")" = "$SHORT" ] || die "bad short version"
[ "$(plutil -extract CFBundleVersion raw "$APP/Contents/Info.plist")" = "$VERSION" ] || die "bad bundle version"

# Each root script is one self-contained file: the shared prologue and one body.
cat "$MAC/scripts/lib.sh" "$MAC/scripts/preinstall.sh" >"$SCRIPTS/preinstall"
cat "$MAC/scripts/lib.sh" "$MAC/scripts/postinstall.sh" >"$SCRIPTS/postinstall"
cat "$MAC/scripts/lib.sh" "$MAC/scripts/uninstall.sh" >"$WORK/uninstall"
chmod 0755 "$SCRIPTS/preinstall" "$SCRIPTS/postinstall"
install -m 0755 "$WORK/uninstall" "$APP/Contents/Resources/uninstall"
for f in "$SCRIPTS/preinstall" "$SCRIPTS/postinstall" "$APP/Contents/Resources/uninstall"; do
  sh -n "$f" || die "a script has a syntax error: $f"
done

# The staged tree must be exactly the list. Owners are not compared here (the builder is not root;
# pkgbuild --ownership recommended writes root:wheel, and the content test reads the Bom).
(cd "$STAGE" && find . -exec stat -f '%Lp %N' {} + | LC_ALL=C sort -k2) >"$WORK/staged.txt"
grep -v '^#' "$MAC/test/expected-files.txt" | awk '{ print $1 " " $3 }' | LC_ALL=C sort -k2 >"$WORK/expected.txt"
if ! diff "$WORK/expected.txt" "$WORK/staged.txt" >"$WORK/tree.diff"; then
  cat "$WORK/tree.diff" >&2
  die "the staged tree differs from test/expected-files.txt"
fi

# Every file gets the commit time, and no extended attribute goes into the package. TZ=UTC0 is
# needed: touch -t reads local time, and the Bom must not depend on the zone.
xattr -cr "$STAGE" "$SCRIPTS"
STAMP=$(TZ=UTC0 date -u -r "$SDE" +%Y%m%d%H%M.%S)
find "$STAGE" "$SCRIPTS" -exec env TZ=UTC0 touch -h -t "$STAMP" {} +

pkgbuild --root "$STAGE" --component-plist "$MAC/component.plist" --scripts "$SCRIPTS" \
  --identifier com.wrendns.wren.pkg --version "$VERSION" --install-location / \
  --ownership recommended --min-os-version 13.0 --compression latest --quiet "$WORK/wren-component.pkg"

if [ "$APPLICATIONS_KEEP_PERMISSIONS" = 1 ]; then
  pkgutil --expand "$WORK/wren-component.pkg" "$WORK/cx"
  grep -q 'overwrite-permissions="true"' "$WORK/cx/PackageInfo" || die "PackageInfo has no overwrite-permissions=\"true\" to change"
  sed 's/overwrite-permissions="true"/overwrite-permissions="false"/' "$WORK/cx/PackageInfo" >"$WORK/cx/PackageInfo.new"
  mv "$WORK/cx/PackageInfo.new" "$WORK/cx/PackageInfo"
  rm -f "$WORK/wren-component.pkg"
  pkgutil --flatten "$WORK/cx" "$WORK/wren-component.pkg"
  pkgutil --expand "$WORK/wren-component.pkg" "$WORK/cx-check"
  grep -q 'overwrite-permissions="false"' "$WORK/cx-check/PackageInfo" || die "the flattened component does not keep permissions"
  if grep -q 'overwrite-permissions="true"' "$WORK/cx-check/PackageInfo"; then
    die "the flattened component still overwrites permissions"
  fi
  rm -rf "$WORK/cx" "$WORK/cx-check"
fi

sed "s/@VERSION@/$VERSION/" "$MAC/distribution.xml" >"$WORK/distribution.xml"
PKG=wren-$VERSION.unsigned.pkg
productbuild --quiet --distribution "$WORK/distribution.xml" --package-path "$WORK" "$OUT/$PKG"

# No path of this machine may be in the payload or in the package. The needles are the checkout,
# the output, the work folder and the home folder.
# scan-paths.sh prints its findings on stdout, so they are kept and shown when it fails, and a
# package that holds such a path is removed.
printf '%s\n' "$ROOT" "$OUT" "$WORK" "$HOME" >"$WORK/needles"
scan() {
  if ! find "$1" -type f -exec sh "$ROOT/packaging/repro/scan-paths.sh" "$WORK/needles" {} + >"$WORK/scan.txt"; then
    grep -v '^clean: ' "$WORK/scan.txt" >&2 || true
    rm -f "$OUT/$PKG"
    echo "wren-pkg: a path of this machine is in $2" >&2
    exit 1
  fi
}
scan "$STAGE" "the staged files"
pkgutil --expand-full "$OUT/$PKG" "$WORK/expanded"
scan "$WORK/expanded" "the package"

sums_write "$OUT" "$PKG"
cp "$PROGRAMS/SHA256SUMS" "$OUT/programs-SHA256SUMS.txt"

echo "wren-pkg: $OUT/$PKG"
cat "$OUT/SHA256SUMS"
echo "UNSIGNED: not a release (design 8.1); signing is step 11"
