#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# The pre-removal step of the Wren Linux packages (design 7.3). The deb prerm script is this file
# as it is. The rpm %preun scriptlet is this file without its first line (packaging/linux/inside/
# make-rpm.sh), so the two packages run the same code.
#
# The package manager passes the action as the first argument: "remove" for deb (dpkg also passes
# it on a purge), "0" for rpm when the last copy goes. On an upgrade ("upgrade" for deb, "1" for rpm)
# nothing runs, so a running tray keeps its program until the next sign-in (design 7.3).
#
# On a real removal SIGTERM goes to every process whose program is /usr/bin/wren. The program is
# read from /proc/<pid>/exe, never matched by name. When the package replaced the program while
# it ran, the kernel shows the old file as "/usr/bin/wren (deleted)": that process is the same
# program and gets the signal too.
#
# The path alone does not name the installed program: a process in another mount namespace (a
# container, a sandbox, a namespace an ordinary user made) has a /usr/bin/wren of its own, which
# can be any file, and its link reads the same from here. So the signal goes only to a process in
# this script's own mount namespace, where /usr/bin is the folder the package wrote. When a
# namespace cannot be read, that process gets no signal.

set -e

case "$1" in
  remove | 0)
    own=$(readlink /proc/self/ns/mnt 2>/dev/null) || own=
    if [ -n "$own" ]; then
      for link in /proc/[0-9]*/exe; do
        program=$(readlink "$link" 2>/dev/null) || continue
        case "$program" in
          /usr/bin/wren | "/usr/bin/wren (deleted)")
            process=${link%/exe}
            space=$(readlink "$process/ns/mnt" 2>/dev/null) || continue
            if [ "$space" = "$own" ]; then
              kill -TERM "${process#/proc/}" 2>/dev/null || true
            fi
            ;;
        esac
      done
    fi
    ;;
esac

exit 0
