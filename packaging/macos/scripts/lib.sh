#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Prologue of the three root scripts: the build joins this file and one body
# (preinstall, postinstall or uninstall) into one self-contained script
# (design 7.2). Runs as root from an installer with a minimal environment, so:
# every tool is called by absolute path, the IFS is fixed, and no value from
# the environment is used as a path. POSIX sh only: /bin/sh is bash in POSIX
# mode on macOS, and this must pass dash -n.

# The awk programs are in single quotes on purpose (SC2016). The bodies use
# the constants and the functions of this file, so a joined script or a lone
# file looks unused to shellcheck (SC2034, SC2329).
# shellcheck disable=SC2016,SC2034,SC2329

PATH=/usr/bin:/bin:/usr/sbin:/sbin; export PATH
LC_ALL=C; export LC_ALL
IFS=$(printf ' \t\n_')
IFS=${IFS%_}
umask 022
unset ENV BASH_ENV CDPATH
# No file name expansion: every unquoted expansion here is a list of numbers or
# of fixed paths, and a pattern in one must not match a file.
set -f
set -u

# The tests replace everything between the next two marker lines.
# --- constants ---
LABEL=com.wrendns.wren
BUNDLE_ID=com.wrendns.wren
PKGID=com.wrendns.wren.pkg
APP=/Applications/Wren.app
PROG=$APP/Contents/MacOS/wren
PLIST=/Library/LaunchAgents/com.wrendns.wren.plist
OWNER_UID=0
PARENTS="/Library/LaunchAgents /Library /"
PARENT_UID=0
LOGINWINDOW=/System/Library/CoreServices/loginwindow.app/Contents/MacOS/loginwindow
LAUNCHCTL=/bin/launchctl
PS=/bin/ps
LSOF=/usr/sbin/lsof
STAT=/usr/bin/stat
LS=/bin/ls
KILL=/bin/kill
SLEEP=/bin/sleep
AWK=/usr/bin/awk
SORT=/usr/bin/sort
PLUTIL=/usr/bin/plutil
RM=/bin/rm
PKGUTIL=/usr/sbin/pkgutil
ID=/usr/bin/id
FIND=/usr/bin/find
GREP=/usr/bin/grep
# --- end constants ---

# One line, on stdout. The installer writes it to its own log.
log() { printf 'wren: %s\n' "$*"; }

# A uid for a launchctl argument: digits only, no leading zero, not root.
valid_uid() {
  case $1 in
    '' | *[!0-9]* | 0*) return 1 ;;
  esac
  return 0
}

# Every uid with a signed-in GUI session, a switched-away one too: each has its
# own loginwindow process. The command name is the last column, so ps does not
# cut it. A process that fakes its name can only add its own uid, which is
# harmless (design 5.3).
gui_uids() {
  "$PS" -axww -o uid=,comm= 2>/dev/null | "$AWK" -v lw="$LOGINWINDOW" '
    $1 ~ /^[0-9]+$/ {
      u = $1
      sub(/^[ \t]*[0-9]+[ \t]+/, "")
      if ($0 == lw) print u
    }' | "$SORT" -un | while read -r u; do
    valid_uid "$u" || continue
    if "$LAUNCHCTL" print "gui/$u" >/dev/null 2>&1; then printf '%s\n' "$u"; fi
  done
}

# "pid uid" for each process whose program file is exactly PROG. The name of a
# process (argv[0]) can be faked by anyone, so it is never used. One lsof call
# lists the text files of every process; the first one of a process is its
# program file. A pid is a number above 1, so a kill never reaches a process
# group or launchd.
tray_pids() {
  "$LSOF" -nP -w -d txt -Fpun 2>/dev/null | "$AWK" -v p="$PROG" '
    /^p/ { pid = substr($0, 2); uid = ""; seen = 0; next }
    /^u/ { uid = substr($0, 2); next }
    /^n/ {
      if (!seen) {
        seen = 1
        if (substr($0, 2) == p && pid ~ /^[1-9][0-9]*$/ && pid != "1" && uid ~ /^[0-9]+$/) print pid, uid
      }
    }'
}

# Only the pids of tray_pids.
tray_pid_list() { tray_pids | "$AWK" '{ print $1 }'; }

# Wait up to 10 s until no tray of the uid is left. Never fails.
wait_session_clear() {
  n=0
  while [ "$n" -lt 10 ]; do
    if ! tray_pids | "$AWK" -v u="$1" '$2 == u { f = 1 } END { exit !f }'; then
      return 0
    fi
    "$SLEEP" 1
    n=$((n + 1))
  done
  log "a process of session $1 still runs the program"
  return 0
}

# Stop the agent in one session. Exit 0 means removed; 3 (no such process), 36
# (in progress) and 113 (not loaded) are fine. Any other code is logged.
stop_session() {
  valid_uid "$1" || { log "bad session id: refused"; return 0; }
  "$LAUNCHCTL" bootout "gui/$1/$LABEL" >/dev/null 2>&1
  rc=$?
  case $rc in
    0 | 3 | 36 | 113) ;;
    *) log "bootout in session $1 returned $rc" ;;
  esac
  wait_session_clear "$1"
  return 0
}

# The sessions to stop: the GUI sessions, and the owner of every process that
# runs the program. Booting out first keeps KeepAlive from starting it again
# after a signal.
sessions() {
  {
    gui_uids
    tray_pids | "$AWK" '{ print $2 }' | while read -r u; do
      valid_uid "$u" && printf '%s\n' "$u"
    done
  } | "$SORT" -un
}

# Stop the processes that run the program and that launchd does not own
# (started by hand): TERM, 10 s, KILL, 5 s. A survivor is logged. It returns 0
# always, so a standard user cannot veto an upgrade or an uninstall.
stop_strays() {
  pids=$(tray_pid_list)
  [ -n "$pids" ] || return 0
  for p in $pids; do "$KILL" -TERM "$p" 2>/dev/null; done
  n=0
  while [ "$n" -lt 10 ]; do
    [ -z "$(tray_pid_list)" ] && return 0
    "$SLEEP" 1
    n=$((n + 1))
  done
  for p in $(tray_pid_list); do "$KILL" -KILL "$p" 2>/dev/null; done
  n=0
  while [ "$n" -lt 5 ]; do
    [ -z "$(tray_pid_list)" ] && return 0
    "$SLEEP" 1
    n=$((n + 1))
  done
  for p in $(tray_pid_list); do log "process $p still runs the program"; done
  return 0
}

# One path: of the given kind, owned by the given uid, no write for group or
# others, no set-id or sticky bit, no access-list entry. Arguments: path, kind
# (Regular File or Directory), uid.
check_node() {
  st=$("$STAT" -f '%u:%Mp%Lp:%HT' "$1" 2>/dev/null) || { log "check: a required path is missing"; return 1; }
  cn_uid=${st%%:*}
  rest=${st#*:}
  mode=${rest%%:*}
  kind=${rest#*:}
  [ "$kind" = "$2" ] || { log "check: a path is not a $2"; return 1; }
  [ "$cn_uid" = "$3" ] || { log "check: a path has the wrong owner"; return 1; }
  case $mode in
    0[0-7][0-7][0-7]) ;;
    *) log "check: a path has a set-id or sticky bit"; return 1 ;;
  esac
  m=${mode#0}
  g=${m#?}
  g=${g%?}
  o=${m#??}
  case $g$o in
    *[2367]*) log "check: a path is writable by group or others"; return 1 ;;
  esac
  if "$LS" -lde "$1" 2>/dev/null | "$GREP" '^ *[0-9][0-9]*: ' >/dev/null 2>&1; then
    log "check: a path has an access-list entry"
    return 1
  fi
  return 0
}

# Design 7.2: every node under the bundle is a folder or a regular file owned by
# the owner uid, with no write for group or others and no set-id or sticky bit;
# the program and the launch-agent file are checked on their own; the parents of
# the launch-agent file are root's folders. The folder that holds the bundle is
# not checked: administrators may rename there. There is no link-count check: a
# standard user can hard-link the program, and the check would then let them
# make the postinstall remove the file for everyone.
check_tree() {
  bad=$("$FIND" "$APP" \( -type l -o \( ! -type f ! -type d \) -o ! -user "$OWNER_UID" \
    -o -perm -g+w -o -perm -o+w -o -perm -4000 -o -perm -2000 -o -perm -1000 \) -print 2>&1) || {
    log "check: the program folder cannot be read"
    return 1
  }
  [ -z "$bad" ] || { log "check: a node of the program folder is a link, not root's, writable or set-id"; return 1; }
  acl=$("$LS" -leRA "$APP" 2>&1) || { log "check: the program folder cannot be listed"; return 1; }
  if printf '%s\n' "$acl" | "$GREP" '^ *[0-9][0-9]*: ' >/dev/null 2>&1; then
    log "check: a node of the program folder has an access-list entry"
    return 1
  fi
  check_node "$PROG" "Regular File" "$OWNER_UID" || return 1
  check_node "$PLIST" "Regular File" "$OWNER_UID" || return 1
  for d in $PARENTS; do
    check_node "$d" Directory "$PARENT_UID" || return 1
  done
  return 0
}

# The launch-agent file says what design 5.1 says: label, program and --tray.
check_plist() {
  "$PLUTIL" -lint "$PLIST" >/dev/null 2>&1 || { log "check: the launch agent file is not valid"; return 1; }
  v=$("$PLUTIL" -extract Label raw -o - "$PLIST" 2>/dev/null) || v=
  [ "$v" = "$LABEL" ] || { log "check: the launch agent label is wrong"; return 1; }
  v=$("$PLUTIL" -extract ProgramArguments.0 raw -o - "$PLIST" 2>/dev/null) || v=
  [ "$v" = "$PROG" ] || { log "check: the launch agent program is wrong"; return 1; }
  v=$("$PLUTIL" -extract ProgramArguments.1 raw -o - "$PLIST" 2>/dev/null) || v=
  [ "$v" = "--tray" ] || { log "check: the launch agent argument is wrong"; return 1; }
  return 0
}

# Root, and the target volume is the system volume. The argument is the third
# installer argument.
require_root_target() {
  [ "$("$ID" -u)" = 0 ] || { log "not root: refused"; exit 1; }
  [ "$1" = / ] || { log "the target volume is not the system volume: refused"; exit 1; }
}

# The bundle path is free, or holds this program. A link, or a bundle with
# another identifier, fails. Only an administrator can create such a state.
check_app_slot() {
  if [ -L "$APP" ]; then log "$APP is a link"; return 1; fi
  if [ -e "$APP" ]; then
    id=$("$PLUTIL" -extract CFBundleIdentifier raw -o - "$APP/Contents/Info.plist" 2>/dev/null) || id=
    [ "$id" = "$BUNDLE_ID" ] || { log "$APP has another identifier"; return 1; }
  fi
  return 0
}
