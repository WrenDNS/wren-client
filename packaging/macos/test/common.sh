#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Helpers shared by the modes of run-tests.sh (design 7.2, 11.3). This file is sourced, not run.
# POSIX sh. Every check prints one line: PASS, FAIL, SKIP or NOTE, then its name and a detail.
# The summary is "checks N, failed N, skipped N, notes N", then the FAILED, SKIPPED and NOTE
# lines. Exit codes of the runner: 0 pass, 1 a check failed, 64 usage, 77 a guard refused.

CHECKS=0
FAILED=0
SKIPPED=0
NOTES=0
FAILED_LINES=
SKIPPED_LINES=
NOTE_LINES=
NL='
'

pass() {
  CHECKS=$((CHECKS + 1))
  printf 'PASS %s: %s\n' "$1" "$2"
}

fail() {
  CHECKS=$((CHECKS + 1))
  FAILED=$((FAILED + 1))
  printf 'FAIL %s: %s\n' "$1" "$2"
  FAILED_LINES="$FAILED_LINES$NL  FAIL $1: $2"
}

skip() {
  CHECKS=$((CHECKS + 1))
  SKIPPED=$((SKIPPED + 1))
  printf 'SKIP %s: %s\n' "$1" "$2"
  SKIPPED_LINES="$SKIPPED_LINES$NL  SKIP $1: $2"
}

note() {
  NOTES=$((NOTES + 1))
  printf 'NOTE %s: %s\n' "$1" "$2"
  NOTE_LINES="$NOTE_LINES$NL  NOTE $1: $2"
}

# check NAME DETAIL COMMAND...: PASS when the command succeeds, FAIL otherwise. The output of the
# command is kept in $WORK/check.out and shown after a FAIL.
check() {
  c_name=$1
  c_detail=$2
  shift 2
  if "$@" >"$WORK/check.out" 2>&1; then
    pass "$c_name" "$c_detail"
  else
    fail "$c_name" "$c_detail"
    sed 's/^/    /' "$WORK/check.out" | head -n 20
  fi
}

# The summary and the exit code of a mode.
summary() {
  printf 'checks %s, failed %s, skipped %s, notes %s\n' "$CHECKS" "$FAILED" "$SKIPPED" "$NOTES"
  if [ -n "$FAILED_LINES" ]; then printf 'FAILED:%s\n' "$FAILED_LINES"; fi
  if [ -n "$SKIPPED_LINES" ]; then printf 'SKIPPED:%s\n' "$SKIPPED_LINES"; fi
  if [ -n "$NOTE_LINES" ]; then printf 'NOTES:%s\n' "$NOTE_LINES"; fi
  [ "$FAILED" -eq 0 ]
}

# run_limited SECS COMMAND...: macOS has no timeout. A watchdog ends the command with TERM and, a
# second later, KILL. The exit code is the command's own.
run_limited() {
  rl_secs=$1
  shift
  "$@" &
  rl_pid=$!
  (
    rl_n=0
    while [ "$rl_n" -lt "$rl_secs" ]; do
      kill -0 "$rl_pid" 2>/dev/null || exit 0
      sleep 1
      rl_n=$((rl_n + 1))
    done
    kill -TERM "$rl_pid" 2>/dev/null
    sleep 1
    kill -KILL "$rl_pid" 2>/dev/null
  ) >/dev/null 2>&1 &
  rl_wd=$!
  wait "$rl_pid"
  rl_rc=$?
  kill "$rl_wd" 2>/dev/null
  wait "$rl_wd" 2>/dev/null
  return "$rl_rc"
}

# A work folder: a canonical path (no link in it), mode 0700, removed when the runner ends.
# make_work PARENT. Sets WORK.
make_work() {
  mw_tmp=$(mktemp -d "$1/wren-pkg-tests.XXXXXX") || return 1
  WORK=$(cd "$mw_tmp" && pwd -P) || return 1
  chmod 700 "$WORK" || return 1
  trap 'cleanup_work' EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM
}

cleanup_work() {
  if [ -n "${WORK:-}" ] && [ -d "$WORK" ]; then
    chmod -R u+rwX "$WORK" 2>/dev/null
    rm -rf "$WORK"
  fi
}

# The lines of a file without comment lines and empty lines.
no_comments() {
  grep -v '^[[:space:]]*#' "$1" | grep -v '^[[:space:]]*$'
}

# xml_attr FILE OPENING ATTRIBUTE: the value of an attribute in the first opening tag that begins
# with OPENING (for example '<pkg-info'). Prints nothing when there is none.
xml_attr() {
  grep -o "$2[^>]*>" "$1" | head -n 1 | sed -n "s/.* $3=\"\\([^\"]*\\)\".*/\\1/p"
}

# The Bom as "mode owner:group path", the form of test/expected-files.txt. lsbom prints the mode as
# ls does, so it is turned back into octal; a set-id or sticky bit makes a four-digit mode.
bom_list() {
  lsbom -p MUGsf "$1" | awk -F '\t' '
    function oct(s,   r, w, x) {
      r = (substr(s, 1, 1) == "r") ? 4 : 0
      w = (substr(s, 2, 1) == "w") ? 2 : 0
      x = (substr(s, 3, 1) ~ /[xsStT]/ && substr(s, 3, 1) !~ /[ST]/) ? 1 : 0
      return r + w + x
    }
    {
      m = $1
      gsub(/[ \t]/, "", m)
      sp = 0
      if (substr(m, 4, 1) ~ /[sS]/) sp += 4
      if (substr(m, 7, 1) ~ /[sS]/) sp += 2
      if (substr(m, 10, 1) ~ /[tT]/) sp += 1
      mode = oct(substr(m, 2, 3)) "" oct(substr(m, 5, 3)) "" oct(substr(m, 8, 3))
      if (sp) mode = sp mode
      if (substr(m, 1, 1) == "l") mode = "link-" mode
      print mode " " $2 ":" $3 " " $NF
    }'
}
