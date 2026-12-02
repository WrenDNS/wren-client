#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Builds the unsigned rpm of the wren program (design sections 7.3 and 8.3). Runs inside the pinned
# Fedora image, started by packaging/linux/build.sh. It holds the same files as the deb.
#
# Environment: VERSION, MAINTAINER (the Packager value, given by the caller), SOURCE_DATE_EPOCH.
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

ARCH=x86_64
SRC=/src/packaging/linux
TOP=/work/rpmbuild
RPM="/out/wren-${VERSION}-1.${ARCH}.unsigned.rpm"

dnf install -y -q rpm-build binutils >/dev/null 2>&1

# The date of the changelog entry is the commit's (SOURCE_DATE_EPOCH), so the bytes do not change.
CHANGE_DATE=$(date -u -d "@${SOURCE_DATE_EPOCH}" '+%a %b %d %Y')

rm -rf /work
mkdir -p "$TOP/BUILD" "$TOP/RPMS" "$TOP/SPECS" "$TOP/SRPMS" "$TOP/BUILDROOT" "$TOP/TMP" "$TOP/SOURCES"

# The libraries the program needs (design 7.3 names libc; the unwinding library is linked too).
# rpm writes the requirements itself from the program's ELF data; this check fails the build if the
# program needs a library outside the list the deb makes.
needed=$(objdump -p /in/wren | awk '$1 == "NEEDED" { print $2 }')
for lib in $needed; do
  case "$lib" in
    libc.so.6 | ld-linux-x86-64.so.2 | libgcc_s.so.1) ;;
    *)
      echo "the program needs a library that no dependency names: $lib" >&2
      exit 1
      ;;
  esac
done

# The spec: the same files as make-deb.sh, the same pre-removal step as the deb prerm (without its
# first line, the shebang), and the same description.
{
  cat <<EOF
%global __os_install_post %{nil}
%global debug_package %{nil}

Name: wren
Version: ${VERSION}
Release: 1
Summary: Shows the WrenXDR monitoring notice on this computer.
License: AGPL-3.0-or-later
Packager: ${MAINTAINER}
Requires: hicolor-icon-theme
BuildArch: ${ARCH}

%description
Shows the WrenXDR monitoring notice on this computer.

%install
rm -rf %{buildroot}
install -D -m 0755 /in/wren %{buildroot}/usr/bin/wren
install -D -m 0644 ${SRC}/payload/wren.desktop %{buildroot}/usr/share/applications/wren.desktop
install -D -m 0644 ${SRC}/payload/autostart-wren.desktop %{buildroot}/etc/xdg/autostart/wren.desktop
EOF
  for side in 16 22 24 32 48 64 128 256; do
    echo "install -D -m 0644 /in/hicolor/${side}x${side}/apps/wren.png %{buildroot}/usr/share/icons/hicolor/${side}x${side}/apps/wren.png"
  done
  cat <<EOF
{
  cat ${SRC}/payload/copyright.head
  echo ' .'
  sed -e 's/\r$//' -e 's/^\$/ ./' -e 's/^/ /' /src/LICENSE
} > /work/copyright
install -D -m 0644 /work/copyright %{buildroot}/usr/share/doc/wren/copyright

%preun
EOF
  sed '1d' "$SRC/payload/pre-removal.sh"
  cat <<EOF

%files
%attr(0755,root,root) /usr/bin/wren
%attr(0644,root,root) /usr/share/applications/wren.desktop
%attr(0644,root,root) /etc/xdg/autostart/wren.desktop
EOF
  for side in 16 22 24 32 48 64 128 256; do
    echo "%attr(0644,root,root) /usr/share/icons/hicolor/${side}x${side}/apps/wren.png"
  done
  cat <<EOF
%dir %attr(0755,root,root) /usr/share/doc/wren
%license %attr(0644,root,root) /usr/share/doc/wren/copyright

%changelog
* ${CHANGE_DATE} ${MAINTAINER} - ${VERSION}-1
- Unsigned package built from the repository at the commit time (packaging/linux/build.sh).
EOF
} > "$TOP/SPECS/wren.spec"

# The commit time is the build time (SOURCE_DATE_EPOCH, read by rpm), and the build host is a fixed
# name, not the container's.
export SOURCE_DATE_EPOCH
rpmbuild -bb --quiet \
  --define "_topdir $TOP" \
  --define "_tmppath $TOP/TMP" \
  --define "_buildhost localhost" \
  --define "use_source_date_epoch_as_buildtime 1" \
  --define "clamp_mtime_to_source_date_epoch 1" \
  --define "_binary_payload w9.zstdio" \
  "$TOP/SPECS/wren.spec"

built="$TOP/RPMS/${ARCH}/wren-${VERSION}-1.${ARCH}.rpm"
cp "$built" "$RPM"
echo "built $RPM"
echo "rpmbuild: $(rpmbuild --version)"

# A package that names a path of the build machine fails the build (design 8.3). The scan reads the
# unpacked files (the payload is compressed) and the header fields that rpm fills from the build
# host. /needles is the list build.sh made. rpm2archive -n writes the files as a tar stream without
# compression.
check="$(mktemp -d)"
mkdir "$check/x"
rpm2archive -n <"$RPM" | tar -x -C "$check/x"
rpm -qp --qf '%{PACKAGER}\n%{BUILDHOST}\n%{SOURCERPM}\n' "$RPM" >"$check/header.txt"
rpm -qp --changelog "$RPM" >>"$check/header.txt"
[ -s "$check/x/usr/bin/wren" ] || { echo "the unpacked package has no /usr/bin/wren" >&2; exit 1; }
find "$check/x" -type f -exec sh /src/packaging/repro/scan-paths.sh /needles {} +
sh /src/packaging/repro/scan-paths.sh /needles "$check/header.txt"
rm -rf "$check"
echo "the package holds no path of the build machine"
