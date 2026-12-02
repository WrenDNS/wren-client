#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Runs as root after the files are written (design 5.1, 7.2). Joined behind
# lib.sh by the build. Arguments of the installer: package, location, target
# volume.
require_root_target "${3-}"
if ! { check_tree && check_plist; }; then
  # Without this, launchd would load the file at the next sign-in anyway.
  "$RM" -f "$PLIST"
  log "the installed program failed the check of design 7.2; the launch agent was removed"
  exit 1
fi
# Every signed-in user gets the agent now; users who sign in later get it at
# sign-in. A failed load is logged and does not fail the install. A user who
# switched Wren off keeps the switch.
for u in $(gui_uids); do
  stop_session "$u"
  "$LAUNCHCTL" bootstrap gui/"$u" "$PLIST" >/dev/null 2>&1
  rc=$?
  [ "$rc" -eq 0 ] || log "bootstrap in session $u returned $rc"
done
exit 0
