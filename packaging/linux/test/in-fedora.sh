#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# The Fedora test of the rpm (design 7.3, 5.1, 5.3, 11.3 check 7). Runs inside the Fedora image,
# started by packaging/linux/test/run-tests.sh with these mounts:
#   /src      the repository, read only (the manifest and the shared checks)
#   /dist     the package folders: /dist/<version>/wren-<version>-1.x86_64.unsigned.rpm
#   /reports  the rpmlint output and the test log
# Environment: V_OLD and V_NEW, the two versions (V_NEW must be higher).
#
# The packages are unsigned (signing is step 11), so dnf runs with --nogpgcheck for these local
# files. rpm has no purge: its last removal is the purge step.

set -u

LOG=/reports/fedora-$TAG-test.log
MANIFEST=/src/packaging/linux/test/expected-files.txt
: >"$LOG"
. /etc/os-release
echo "system: $PRETTY_NAME" >>"$LOG"

# The image's dnf.conf sets tsflags=nodocs, and rpm then leaves out the files under /usr/share/doc,
# which would drop /usr/share/doc/wren/copyright. The tests install docs, as a desktop does; the
# nodocs case is a reading of the report, not a test.
dnf() { command dnf --setopt=tsflags= "$@"; }

dnf install -y -q --nogpgcheck desktop-file-utils strace rpmlint bash coreutils diffutils >>"$LOG" 2>&1

say() {
  echo "$*" | tee -a "$LOG"
}

pkg_install() { dnf install -y -q --nogpgcheck "$1" >>"$LOG" 2>&1; }
pkg_upgrade() { dnf install -y -q --nogpgcheck "$1" >>"$LOG" 2>&1; }
pkg_remove() { dnf remove -y -q wren >>"$LOG" 2>&1; }
pkg_reinstall() { rpm -i --replacepkgs --nosignature "$1" >>"$LOG" 2>&1; }
pkg_purge() { dnf remove -y -q wren >>"$LOG" 2>&1; }
pkg_version() { rpm -q --qf '%{VERSION}' wren; }
pkg_files() { rpm -ql wren; }
pkg_prerm_script() { rpm -q --qf '%{PREUN}' wren >/tmp/prerm.sh; }
REMOVE_ARG=0
# rpm passes 1 to %preun on an upgrade (the count of copies left); 2 stands for a second copy.
UPGRADE_ARGS="1 2"

. /src/packaging/linux/test/common.sh

OLD=/dist/$V_OLD/wren-${V_OLD}-1.x86_64.unsigned.rpm
NEW=/dist/$V_NEW/wren-${V_NEW}-1.x86_64.unsigned.rpm

# The image's own setting (tsflags=nodocs) must not drop the licence file either: a system that
# installs without documentation still gets /usr/share/doc/wren/copyright.
say "== install with the image's default setting (nodocs)"
check "install $V_OLD with nodocs" command dnf install -y -q --nogpgcheck "$OLD"
check "the copyright file is there with nodocs" test -s /usr/share/doc/wren/copyright
check "every file is there with nodocs" check_manifest_modes
check "remove after the nodocs install" pkg_remove

run_suite "$V_OLD" "$V_NEW" "$OLD" "$NEW"
run_script_matrix "$NEW"
run_tamper_suite "$OLD" "$NEW"
run_namespace_suite "$NEW"

# rpmlint on the rpm; the messages are kept in the report, none are hidden.
say "== rpmlint on $V_NEW"
rpmlint "$NEW" >/reports/rpmlint-fedora-$TAG.txt 2>&1
say "rpmlint exit $? (report: /reports/rpmlint-fedora-$TAG.txt)"

say "failed checks: $FAILS"
[ "$FAILS" = 0 ]
