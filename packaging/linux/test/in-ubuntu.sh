#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# The Ubuntu test of the deb (design 7.3, 5.1, 5.3, 11.3 check 7). Runs inside the Ubuntu image,
# started by packaging/linux/test/run-tests.sh with these mounts:
#   /src      the repository, read only (the manifest and the shared checks)
#   /dist     the package folders: /dist/<version>/wren_<version>_amd64.unsigned.deb
#   /reports  the lintian output and the test log
# Environment: V_OLD and V_NEW, the two versions (V_NEW must be higher).

set -u

LOG=/reports/ubuntu-$TAG-test.log
MANIFEST=/src/packaging/linux/test/expected-files.txt
: >"$LOG"
. /etc/os-release
echo "system: $PRETTY_NAME" >>"$LOG"

# The tools of the checks: desktop-file-validate, strace, lintian (design 11.3 and the packaging
# checks). Ubuntu's base image has none of them.
apt-get update -qq >>"$LOG" 2>&1
apt-get install -y -qq --no-install-recommends desktop-file-utils strace lintian bash coreutils diffutils >>"$LOG" 2>&1

pkg_install() { apt-get install -y -qq --no-install-recommends "$1" >>"$LOG" 2>&1; }
pkg_upgrade() { apt-get install -y -qq --no-install-recommends "$1" >>"$LOG" 2>&1; }
pkg_remove() { apt-get remove -y -qq wren >>"$LOG" 2>&1; }
pkg_reinstall() { apt-get install -y -qq --reinstall --no-install-recommends "$1" >>"$LOG" 2>&1; }
pkg_purge() { apt-get purge -y -qq wren >>"$LOG" 2>&1; }
pkg_version() {
  dpkg-query -W -f='${Status} ${Version}' wren 2>/dev/null | grep -q '^install ok installed ' &&
    dpkg-query -W -f='${Version}' wren
}
pkg_files() { dpkg -L wren; }
pkg_prerm_script() { cp /var/lib/dpkg/info/wren.prerm /tmp/prerm.sh; }
REMOVE_ARG=remove
# dpkg's calls of prerm that are not a removal: upgrade, failed-upgrade, deconfigure (the abort
# cases call postrm, not prerm); arguments joined with commas.
UPGRADE_ARGS="upgrade,0.0.2 failed-upgrade,0.0.2 deconfigure,in-favour,other,1.0 abort-upgrade,0.0.2"

. /src/packaging/linux/test/common.sh

OLD=/dist/$V_OLD/wren_${V_OLD}_amd64.unsigned.deb
NEW=/dist/$V_NEW/wren_${V_NEW}_amd64.unsigned.deb

run_suite "$V_OLD" "$V_NEW" "$OLD" "$NEW"
run_script_matrix "$NEW"
run_tamper_suite "$OLD" "$NEW"
run_namespace_suite "$NEW"

# lintian on the deb (design 12 step 9; the messages are kept in the report, none are hidden).
say "== lintian on $V_NEW"
lintian --tag-display-limit 0 "$NEW" >/reports/lintian-ubuntu-$TAG.txt 2>&1
say "lintian exit $? (report: /reports/lintian-ubuntu-$TAG.txt)"

say "failed checks: $FAILS"
[ "$FAILS" = 0 ]
