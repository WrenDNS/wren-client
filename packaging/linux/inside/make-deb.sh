#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Builds the unsigned deb of the wren program (design sections 7.3 and 8.3). Runs inside the pinned
# Ubuntu image, started by packaging/linux/build.sh.
#
# Environment: VERSION, MAINTAINER (the Maintainer value, given by the caller), SOURCE_DATE_EPOCH.
# Mounts: /src (the repository, read only), /in (the program and the icons), /out (the output),
# /needles (the paths of the build machine, one per line, read only; the package scan reads it).

set -eu

: "${VERSION:?set VERSION}" "${MAINTAINER:?set MAINTAINER}" "${SOURCE_DATE_EPOCH:?set SOURCE_DATE_EPOCH}"

# The value is written into the package's own description of itself (the deb control file, the rpm
# spec). A new line there would be a field of its own, and a percent sign starts an rpm macro, which
# can run a command. So the value is one line of printing characters with no percent sign.
if [ "$(printf '%s' "$MAINTAINER" | LC_ALL=C tr -d '[:cntrl:]%')" != "$MAINTAINER" ]; then
  echo "the maintainer value must be one line, with no control character and no percent sign" >&2
  exit 64
fi
case "$VERSION" in
  *[!0-9.]* | .* | *. | *..*)
    echo "the version must be digits and dots, for example 1.2.3" >&2
    exit 64
    ;;
esac

ARCH=amd64
SRC=/src/packaging/linux
STAGE=/work/stage
DEB="/out/wren_${VERSION}_${ARCH}.unsigned.deb"

apt-get update -qq >/dev/null
apt-get install -y -qq --no-install-recommends binutils >/dev/null

rm -rf /work
mkdir -p "$STAGE/DEBIAN" "$STAGE/usr/bin" "$STAGE/usr/share/applications" \
  "$STAGE/etc/xdg/autostart" "$STAGE/usr/share/doc/wren"

# The program needs the C library and the unwinding library that Rust links on this target (design
# 7.3 names libc; the check finds libgcc_s as well). Anything else fails the build. The package names
# the oldest glibc the program needs: the highest GLIBC_ symbol version it uses.
needed=$(objdump -p /in/wren | awk '$1 == "NEEDED" { print $2 }')
extra_depends=""
for lib in $needed; do
  case "$lib" in
    libc.so.6 | ld-linux-x86-64.so.2) ;;
    libgcc_s.so.1) extra_depends=", libgcc-s1" ;;
    *)
      echo "the program needs a library that no dependency names: $lib" >&2
      exit 1
      ;;
  esac
done
glibc=$(objdump -T /in/wren | grep -o 'GLIBC_[0-9][0-9.]*' | sort -uV | tail -n 1 | sed 's/^GLIBC_//')

install -m 0755 /in/wren "$STAGE/usr/bin/wren"
install -m 0644 "$SRC/payload/wren.desktop" "$STAGE/usr/share/applications/wren.desktop"
install -m 0644 "$SRC/payload/autostart-wren.desktop" "$STAGE/etc/xdg/autostart/wren.desktop"
for side in 16 22 24 32 48 64 128 256; do
  dir="$STAGE/usr/share/icons/hicolor/${side}x${side}/apps"
  mkdir -p "$dir"
  install -m 0644 "/in/hicolor/${side}x${side}/apps/wren.png" "$dir/wren.png"
done

# The copyright file: the DEP-5 header, then the licence text of the repository (design 7.3).
{
  cat "$SRC/payload/copyright.head"
  echo ' .'
  sed -e 's/\r$//' -e 's/^$/ ./' -e 's/^/ /' /src/LICENSE
} > "$STAGE/usr/share/doc/wren/copyright"
chmod 0644 "$STAGE/usr/share/doc/wren/copyright"

# The pre-removal step (design 7.3). No other script: nothing starts, nothing is set up.
install -m 0755 "$SRC/payload/pre-removal.sh" "$STAGE/DEBIAN/prerm"

installed_kib=$(du -sk --exclude=DEBIAN "$STAGE" | cut -f1)
cat > "$STAGE/DEBIAN/control" <<EOF
Package: wren
Version: ${VERSION}
Architecture: ${ARCH}
Maintainer: ${MAINTAINER}
Installed-Size: ${installed_kib}
Depends: libc6 (>= ${glibc})${extra_depends}, hicolor-icon-theme
Section: utils
Priority: optional
Description: Shows the WrenXDR monitoring notice on this computer.
EOF
chmod 0644 "$STAGE/DEBIAN/control"

# The same bytes for the same commit: every entry carries the commit time, and the directories
# and files have fixed modes and owners (--root-owner-group).
find "$STAGE" -type d -exec chmod 0755 {} +
find "$STAGE" -exec touch -h -d "@${SOURCE_DATE_EPOCH}" {} +

dpkg-deb --root-owner-group -Zxz --build "$STAGE" "$DEB" >/dev/null
echo "built $DEB"
echo "dpkg-deb: $(dpkg-deb --version | head -n 1)"

# A package that names a path of the build machine fails the build (design 8.3). The scan reads the
# files inside the package, not the package: the xz layer hides their bytes. /needles is the list
# build.sh made.
check="$(mktemp -d)"
dpkg-deb -R "$DEB" "$check/x"
[ -s "$check/x/usr/bin/wren" ] || { echo "the unpacked package has no /usr/bin/wren" >&2; exit 1; }
find "$check/x" -type f -exec sh /src/packaging/repro/scan-paths.sh /needles {} +
rm -rf "$check"
echo "the package holds no path of the build machine"
