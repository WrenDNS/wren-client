#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Runs as root before the files are written (design 7.2). Joined behind lib.sh
# by the build. Arguments of the installer: package, location, target volume.
require_root_target "${3-}"
check_app_slot || {
  log "$APP is not Wren; remove it, then install again"
  exit 1
}
# An upgrade: stop the agent in every session, so KeepAlive cannot start it
# again. A first install finds nothing.
for u in $(sessions); do stop_session "$u"; done
# Then trays started by hand (Finder, open, a terminal): bootout does not reach
# them. A survivor is logged and does not fail the install (design 5.3).
stop_strays
exit 0
