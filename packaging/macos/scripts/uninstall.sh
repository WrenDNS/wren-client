#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Installed as Contents/Resources/uninstall of the bundle, joined behind lib.sh
# by the build (design 7.2). Run it as root, never with the caller's
# environment kept. Arguments: none, or --dry-run, which needs no root and
# changes nothing.
#
# It leaves the per-user folders, the Login Items record, a user's disable
# setting and the notification permissions. Never re-enable the agent.

main() {
  dry=0
  case $# in
    0) ;;
    1)
      if [ "$1" = "--dry-run" ]; then
        dry=1
      else
        printf 'usage: uninstall [--dry-run]\n' >&2
        return 64
      fi
      ;;
    *)
      printf 'usage: uninstall [--dry-run]\n' >&2
      return 64
      ;;
  esac

  if [ "$dry" -eq 1 ]; then
    for u in $(sessions); do printf 'bootout gui/%s/%s\n' "$u" "$LABEL"; done
    for p in $(tray_pid_list); do printf 'stop %s\n' "$p"; done
    printf 'remove %s\n' "$PLIST"
    printf 'remove %s\n' "$APP"
    printf 'forget %s\n' "$PKGID"
    return 0
  fi

  if [ "$("$ID" -u)" != 0 ]; then
    log "run this with sudo"
    return 77
  fi

  # The file first, so nothing loads the agent again.
  "$RM" -f "$PLIST"
  for u in $(sessions); do stop_session "$u"; done
  stop_strays
  # A removed program cannot start again, and a running process keeps its file.
  if [ -L "$APP" ]; then
    "$RM" -f "$APP"
  elif [ -e "$APP" ]; then
    "$RM" -rf "$APP"
  fi
  "$PKGUTIL" --forget "$PKGID" >/dev/null 2>&1
  return 0
}

main "$@"
exit $?
