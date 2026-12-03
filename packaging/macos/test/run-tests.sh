#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests of the macOS package (design 7.2, 11.3). Three modes:
#
#   run-tests.sh scripts
#       Linux or a Mac, no root. Syntax of every shell file (sh -n, dash -n, shellcheck), the greps of
#       the root scripts, the version check of build.sh, the rules for the workflow file.
#   run-tests.sh content --pkg F --version V --programs DIR [--pkg-same F] [--pkg-next F --version-next V]
#                        [--signature none|adhoc|developer-id] [--team-id T] [--pkg-unsigned F]
#       A Mac, no root, nothing written outside its work folder. Opens the package and checks every
#       part of it, and runs the joined scripts against stubs in the work folder. With --signature
#       adhoc or developer-id the package is one that sign.sh made: the checks of the signature
#       replace the program hash check, and --pkg-unsigned names the unsigned package it was made from
#       (check C20). --team-id is the Team ID of a developer-id package.
#   run-tests.sh install --i-am-on-a-test-machine --pkg-a F --pkg-a1 F --pkg-b F --version-a V
#       --version-a1 V --version-b V --programs DIR [--no-gui-ok] [--with-status-file] [--std-user]
#       ONLY on a disposable macOS test machine, as root, after the owner's yes. It really installs.
#
# Each check prints "PASS|FAIL|SKIP|NOTE name: detail". The summary line is "checks N, failed N,
# skipped N, notes N". Exit codes: 0 pass, 1 a check failed, 64 usage, 77 a guard refused.
# POSIX sh.

set -u
HERE=$(cd "$(dirname "$0")" && pwd -P)
MAC=$(cd "$HERE/.." && pwd -P)
ROOT=$(cd "$MAC/../.." && pwd -P)
# shellcheck source=packaging/macos/test/common.sh
. "$HERE/common.sh"

LABEL=com.wrendns.wren
PKGID=com.wrendns.wren.pkg
APP_PATH=/Applications/Wren.app
PLIST_PATH=/Library/LaunchAgents/com.wrendns.wren.plist
LW=/System/Library/CoreServices/loginwindow.app/Contents/MacOS/loginwindow

usage() {
  cat >&2 <<'EOF'
usage: run-tests.sh scripts
       run-tests.sh content --pkg F --version V --programs DIR [--pkg-same F] [--pkg-next F --version-next V]
                            [--signature none|adhoc|developer-id] [--team-id T] [--pkg-unsigned F]
       run-tests.sh install --i-am-on-a-test-machine --pkg-a F --pkg-a1 F --pkg-b F
                            --version-a V --version-a1 V --version-b V --programs DIR
                            [--no-gui-ok] [--with-status-file] [--std-user]
EOF
  exit 64
}

# --- helpers used by more than one mode ---

# The three root scripts as the build joins them, in the folder given.
join_scripts() {
  mkdir -p "$1" || return 1
  cat "$MAC/scripts/lib.sh" "$MAC/scripts/preinstall.sh" >"$1/preinstall" &&
    cat "$MAC/scripts/lib.sh" "$MAC/scripts/postinstall.sh" >"$1/postinstall" &&
    cat "$MAC/scripts/lib.sh" "$MAC/scripts/uninstall.sh" >"$1/uninstall"
}

# The lines of a file that are not comments.
code_lines() {
  grep -v '^[[:space:]]*#' "$1"
}

# --- C07: greps of the root scripts ---

# Reports the lines of the stripped files that match. Arguments: name, then an ERE.
c07_forbid() {
  cf_name=$1
  cf_re=$2
  if grep -nE -e "$cf_re" "$WORK/c07"/* >"$WORK/c07.hit" 2>/dev/null; then
    fail "C07" "$cf_name appears: $(head -n 3 "$WORK/c07.hit" | tr '\n' ' ')"
  else
    pass "C07" "no $cf_name"
  fi
}

# A tool called by a bare name instead of its absolute path, outside the constants block.
c07_bare_tools() {
  cb_re='(^|[|;&({]|then|do|else|\$\()[[:space:]]*(launchctl|ps|lsof|stat|ls|kill|sleep|awk|sort|plutil|rm|pkgutil|id|find|grep|sed|cat|cp|mv|chmod|chown|uniq|tr|cut|head|tail|xargs|dscl|test)([[:space:]]|$)'
  cb_bad=
  for cb_f in "$WORK/c07"/*; do
    awk '/^# --- constants ---$/ { skip = 1 } !skip { print } /^# --- end constants ---$/ { skip = 0 }' "$cb_f" |
      grep -nE -e "$cb_re" >"$WORK/c07.hit" 2>/dev/null && cb_bad="$cb_bad $(basename "$cb_f"): $(head -n 2 "$WORK/c07.hit" | tr '\n' ' ')"
  done
  if [ -n "$cb_bad" ]; then
    fail "C07" "a tool is called by a bare name:$cb_bad"
  else
    pass "C07" "every tool is called by an absolute path (a constant)"
  fi
  cb_rel=$(sed -n '/^# --- constants ---$/,/^# --- end constants ---$/p' "$MAC/scripts/lib.sh" |
    grep -E '^(LAUNCHCTL|PS|LSOF|STAT|LS|KILL|SLEEP|AWK|SORT|PLUTIL|RM|PKGUTIL|ID|FIND|GREP|LOGINWINDOW|APP|PLIST)=' | grep -vE '^[A-Z]+=/')
  if [ -n "$cb_rel" ]; then
    fail "C07" "a tool constant is not an absolute path: $cb_rel"
  else
    pass "C07" "every tool constant is an absolute path"
  fi
}

# $1 and $2 belong to the functions: outside a function, a script never reads its own arguments
# (the installer's $1 and $2 are not used; only $3 is). Prints the offending lines.
c07_positional() {
  awk '
    /^[A-Za-z_][A-Za-z_0-9]*\(\) *\{/ { infn = 1 }
    { if (!infn && $0 ~ /\$\{?[12]([^0-9]|$)/) { print NR ": " $0; bad = 1 } }
    /^[A-Za-z_][A-Za-z_0-9]*\(\) *\{.*\}[ \t]*$/ { infn = 0 }
    /^\}/ { infn = 0 }
    END { exit bad }' "$1"
}

c07_greps() {
  mkdir -p "$WORK/c07" || return 1
  for c_f in lib preinstall postinstall uninstall; do
    code_lines "$MAC/scripts/$c_f.sh" >"$WORK/c07/$c_f"
  done
  # The postinstall bootstraps only after the check.
  c_chk=$(grep -n 'check_tree' "$MAC/scripts/postinstall.sh" | head -n 1 | cut -d: -f1)
  c_boot=$(grep -n 'bootstrap gui/' "$MAC/scripts/postinstall.sh" | head -n 1 | cut -d: -f1)
  if [ -n "$c_chk" ] && [ -n "$c_boot" ] && [ "$c_chk" -lt "$c_boot" ]; then
    pass "C07" "postinstall has bootstrap gui/ after the check"
  else
    fail "C07" "postinstall has no bootstrap gui/ after check_tree (check line '$c_chk', bootstrap line '$c_boot')"
  fi
  # lib.sh holds bootout for all three, so the joined files always match: the check is on the
  # function in lib.sh and on the call of it in each body (a dry-run line is not a call).
  # shellcheck disable=SC2016
  if sed -n '/^stop_session() {$/,/^}$/p' "$WORK/c07/lib" | grep -q '"\$LAUNCHCTL" bootout "gui/'; then
    pass "C07" "stop_session in lib.sh runs launchctl bootout"
  else
    fail "C07" "stop_session in lib.sh does not run launchctl bootout"
  fi
  for c_f in preinstall postinstall uninstall; do
    if grep -qE '(^|[^A-Za-z_])stop_session "\$' "$WORK/c07/$c_f"; then
      pass "C07" "$c_f has bootout (it calls stop_session)"
    else
      fail "C07" "$c_f has no bootout (no call of stop_session)"
    fi
  done
  if grep -q 'lsof' "$MAC/scripts/lib.sh" && grep -q 'LC_ALL=C' "$MAC/scripts/lib.sh"; then
    pass "C07" "lib.sh has lsof and LC_ALL=C"
  else
    fail "C07" "lib.sh lacks lsof or LC_ALL=C"
  fi
  if grep -q '^set -u$' "$MAC/scripts/lib.sh"; then
    pass "C07" "set -u is present"
  else
    fail "C07" "set -u is missing in lib.sh"
  fi
  # The one line that tells a user to use sudo is not a call of sudo.
  if grep -n 'sudo' "$WORK/c07"/* | grep -v 'run this with sudo' >"$WORK/c07.hit"; then
    fail "C07" "sudo appears: $(head -n 3 "$WORK/c07.hit" | tr '\n' ' ')"
  else
    pass "C07" "no sudo (the message 'run this with sudo' is exempt)"
  fi
  c07_forbid "curl" 'curl'
  c07_forbid "/tmp" '/tmp'
  c07_forbid "rm -rf of a variable without a constant" 'rm -rf \$'
  # The scripts call rm through "$RM", which the pattern above does not see. The one recursive
  # rm allowed is of the constant bundle path.
  # shellcheck disable=SC2016
  if grep -nE '(rm|\$\{?RM\}?"?)[[:space:]]+-[A-Za-z]*[rR]' "$WORK/c07"/* | grep -vE ':[[:space:]]*"\$RM" -rf "\$APP"$' >"$WORK/c07.hit"; then
    fail "C07" "a recursive rm of another path: $(head -n 3 "$WORK/c07.hit" | tr '\n' ' ')"
  else
    pass "C07" "the only recursive rm is of the constant \$APP"
  fi
  c07_forbid "launchctl enable or load" 'launchctl (enable|load)|LAUNCHCTL"? +(enable|load)'
  c07_forbid "a caller's variable" '\$\{?(HOME|TMPDIR|USER|LOGNAME)([^A-Za-z0-9_]|$)|SUDO_|INSTALLER_TEMP|PACKAGE_PATH'
  c_pos=
  for c_f in lib preinstall postinstall uninstall; do
    if ! c_out=$(c07_positional "$WORK/c07/$c_f"); then c_pos="$c_pos $c_f: $c_out"; fi
  done
  if [ -n "$c_pos" ]; then
    fail "C07" "\$1 or \$2 used outside a function:$c_pos"
  else
    pass "C07" "no \$1 or \$2 outside a function (lib, preinstall, postinstall, uninstall)"
  fi
  c07_bare_tools
}

# --- scripts mode ---

# One syntax tool over a list of files. A missing tool is a FAIL.
syntax_group() {
  sg_name=$1
  sg_tool=$2
  shift 2
  if ! command -v "$sg_tool" >/dev/null 2>&1; then
    fail "$sg_name" "$sg_tool is not installed"
    return
  fi
  sg_bad=
  for sg_f in "$@"; do
    if [ "$sg_tool" = shellcheck ]; then
      # From the repository root, so the "source=" paths resolve. SC2317 (info) is off: a joined
      # script defines functions that its body does not call.
      (cd "$ROOT" && shellcheck -s sh -x -e SC2317 "$sg_f") >"$WORK/sg.out" 2>&1
    else
      "$sg_tool" -n "$sg_f" >"$WORK/sg.out" 2>&1
    fi || {
      sg_bad="$sg_bad $(basename "$sg_f")"
      sed 's/^/    /' "$WORK/sg.out" | head -n 20
    }
  done
  if [ -n "$sg_bad" ]; then fail "$sg_name" "$sg_tool fails on:$sg_bad"; else pass "$sg_name" "$sg_tool ok on $# files"; fi
}

# C16: build.sh checks the version first, and refuses a bad one with exit 64 and "bad version".
c16() {
  for c16_v in 01.1.0 1.2.3.4.5 1.0 1234567890.0.0 ''; do
    c16_msg=$(WREN_PKG_OUT="$WORK/c16-out" bash "$MAC/build.sh" "$c16_v" 2>&1 >/dev/null)
    c16_rc=$?
    case $c16_msg in
      *"bad version"*) c16_ok=1 ;;
      *) c16_ok=0 ;;
    esac
    if [ "$c16_rc" -eq 64 ] && [ "$c16_ok" -eq 1 ]; then
      pass "C16" "build.sh refuses version '$c16_v' with 64 and 'bad version'"
    else
      fail "C16" "build.sh with version '$c16_v': exit $c16_rc, message '$c16_msg'"
    fi
  done
  bash "$MAC/build.sh" >/dev/null 2>&1
  if [ $? -eq 64 ]; then pass "C16" "build.sh with no version exits 64"; else fail "C16" "build.sh with no version did not exit 64"; fi
  if [ "$(uname -s)" = Darwin ]; then
    skip "C16" "the accepted versions are only tried off a Mac (on a Mac build.sh would build)"
    return
  fi
  for c16_v in 0.1.0 0.1.0.7 0.0.0.0; do
    c16_msg=$(WREN_PKG_OUT="$WORK/c16-out" bash "$MAC/build.sh" "$c16_v" 2>&1 >/dev/null)
    c16_rc=$?
    case $c16_msg in
      *"bad version"*) c16_ok=0 ;;
      *"Mac only"*) c16_ok=1 ;;
      *) c16_ok=0 ;;
    esac
    if [ "$c16_rc" -eq 64 ] && [ "$c16_ok" -eq 1 ]; then
      pass "C16" "build.sh takes version '$c16_v' and then refuses a system that is not a Mac (64)"
    else
      fail "C16" "build.sh with version '$c16_v': exit $c16_rc, message '$c16_msg'"
    fi
  done
  if [ -e "$WORK/c16-out" ]; then
    fail "C16" "a refusing build.sh created its output folder"
  else
    pass "C16" "a refusing build.sh created nothing"
  fi
}

# C17: the workflow reads no event text, and no run block holds an expression.
c17() {
  c17_f=$ROOT/.github/workflows/macos-pkg.yml
  if [ ! -f "$c17_f" ]; then
    skip "C17" "macos-pkg.yml is not in the tree yet"
    return
  fi
  c17_check "$c17_f"
}

c17_check() {
  if grep -nE '\$\{\{[[:space:]]*github\.(event|head_ref)' "$1" >"$WORK/c17.hit"; then
    fail "C17" "the workflow reads github.event or github.head_ref: $(head -n 2 "$WORK/c17.hit" | tr '\n' ' ')"
  else
    pass "C17" "no github.event and no github.head_ref"
  fi
  # A run: value is a single line or a block (| or >) of lines indented deeper than the key.
  if awk '
    function indent(s,   t) { t = s; sub(/[^ ].*$/, "", t); return length(t) }
    {
      line = $0
      if (inrun) {
        if (line ~ /^[ \t]*$/) next
        if (indent(line) > runind) {
          if (line ~ /\$\{\{/) { print NR ": " line; bad = 1 }
          next
        }
        inrun = 0
      }
      if (line ~ /^[ \t-]*run:/) {
        t = line
        sub(/^[ \t-]*/, "", t)
        runind = indent(line) + (line ~ /^[ \t]*-/ ? 2 : 0)
        rest = t
        sub(/^run:[ \t]*/, "", rest)
        if (rest == "|" || rest == ">" || rest ~ /^[|>][-+0-9]*$/) { inrun = 1 }
        else if (rest ~ /\$\{\{/) { print NR ": " line; bad = 1 }
      }
    }
    END { exit bad }' "$1" >"$WORK/c17.hit"; then
    pass "C17" "no expression inside a run block"
  else
    fail "C17" "an expression is inside a run block: $(head -n 2 "$WORK/c17.hit" | tr '\n' ' ')"
  fi
}

mode_scripts() {
  [ "$#" -eq 0 ] || usage
  make_work "${RUNNER_TEMP:-${TMPDIR:-/tmp}}" || { echo "run-tests: no work folder" >&2; exit 1; }
  join_scripts "$WORK/join" || { echo "run-tests: cannot join the scripts" >&2; exit 1; }
  set -- "$MAC"/scripts/*.sh
  for st_t in sh dash; do syntax_group "syntax" "$st_t" "$@"; done
  syntax_group "syntax" shellcheck "$@"
  set -- "$WORK/join/preinstall" "$WORK/join/postinstall" "$WORK/join/uninstall"
  for st_t in sh dash; do syntax_group "syntax-joined" "$st_t" "$@"; done
  syntax_group "syntax-joined" shellcheck "$@"
  set -- "$HERE"/*.sh
  for st_t in sh dash; do syntax_group "syntax-tests" "$st_t" "$@"; done
  syntax_group "syntax-tests" shellcheck "$@"
  if command -v bash >/dev/null 2>&1; then
    check "syntax-build" "bash -n build.sh" bash -n "$MAC/build.sh"
  else
    fail "syntax-build" "bash is not installed"
  fi
  if command -v shellcheck >/dev/null 2>&1; then
    check "syntax-build" "shellcheck -s bash build.sh" sh -c "cd '$ROOT' && shellcheck -s bash -x '$MAC/build.sh'"
  else
    fail "syntax-build" "shellcheck is not installed"
  fi
  for st_f in sign.sh lib-pkg.sh; do
    if command -v bash >/dev/null 2>&1; then
      check "syntax-sign" "bash -n $st_f" bash -n "$MAC/$st_f"
    else
      fail "syntax-sign" "bash is not installed"
    fi
    if command -v shellcheck >/dev/null 2>&1; then
      check "syntax-sign" "shellcheck -s bash $st_f" sh -c "cd '$ROOT' && shellcheck -s bash -x '$MAC/$st_f'"
    else
      fail "syntax-sign" "shellcheck is not installed"
    fi
  done
  c07_greps
  c16
  c17
  c18
  c19
  summary
}

# C18: greps of sign.sh (design 8.2, 8.5, 8.6): what the signing call has and has not, and where the
# notary key may appear.
c18() {
  code_lines "$MAC/sign.sh" >"$WORK/c18.sh"
  # shellcheck disable=SC2016
  c18_n=$(grep -cF '"$CODESIGN" --sign' "$WORK/c18.sh")
  # shellcheck disable=SC2016
  c18_l=$(grep -F '"$CODESIGN" --sign' "$WORK/c18.sh" | head -n 1)
  if [ "$c18_n" -eq 1 ]; then pass "C18" "one codesign --sign line"; else fail "C18" "$c18_n codesign --sign lines"; fi
  case $c18_l in
    *"--timestamp --options runtime --identifier com.wrendns.wren"*) pass "C18" "the codesign --sign line has --timestamp --options runtime --identifier com.wrendns.wren" ;;
    *) fail "C18" "the codesign --sign line lacks --timestamp --options runtime --identifier com.wrendns.wren: $c18_l" ;;
  esac
  if printf '%s\n' "$c18_l" | grep -qE -e '--deep|--force|--entitlements|--keychain'; then
    fail "C18" "the codesign --sign line has --deep, --force, --entitlements or --keychain"
  else
    pass "C18" "the codesign --sign line has no --deep, --force, --entitlements or --keychain"
  fi
  # shellcheck disable=SC2016
  c18_p=$(grep -F '"$PRODUCTSIGN" --sign' "$WORK/c18.sh")
  case $c18_p in
    *--timestamp*) pass "C18" "the productsign line has --timestamp" ;;
    *) fail "C18" "the productsign line has no --timestamp" ;;
  esac
  # The notary key: only these uses. Its file is never opened, copied, hashed or printed.
  # shellcheck disable=SC2016
  c18_ok='^[[:space:]]*NOTARY_KEY=|\[ -f "\$NOTARY_KEY" \]|\[ -r "\$NOTARY_KEY" \]|case \$NOTARY_KEY in \*\.p8\)|dirname "\$NOTARY_KEY"|basename "\$NOTARY_KEY"|--key "\$NOTARY_KEY"|\$\{WREN_NOTARY_KEY:-\}'
  c18_bad=$(grep -E 'NOTARY_KEY([^_A-Za-z]|$)' "$WORK/c18.sh" | grep -vE -e "$c18_ok")
  if [ -z "$c18_bad" ]; then pass "C18" "the notary key variable appears only in its assignment, -f and -r tests, the *.p8 case, the folder tests and --key"; else fail "C18" "the notary key variable is used in: $c18_bad"; fi
  c18_bad=$(grep -E 'NOTARY_KEY([^_A-Za-z]|$)' "$WORK/c18.sh" | grep -E '(^|[^A-Za-z_])(cat|cp|mv|head|tail|base64|openssl|xxd|od|hash_of|shasum|sha256sum|echo|printf)([^A-Za-z_]|$)|<')
  if [ -z "$c18_bad" ]; then pass "C18" "no cat, cp, head, base64, openssl, hash or redirect on the notary key"; else fail "C18" "the notary key meets a reading tool: $c18_bad"; fi
  if grep -nE -e 'store-credentials|find-identity|sudo|curl|--keychain|/Users/|/Volumes/|set -x' "$WORK/c18.sh" >"$WORK/c18.hit"; then
    fail "C18" "forbidden text in sign.sh: $(head -n 3 "$WORK/c18.hit" | tr '\n' ' ')"
  else
    pass "C18" "no store-credentials, find-identity, sudo, curl, --keychain, /Users/, /Volumes/ or set -x"
  fi
  if grep -nE 'Developer ID[^"]*\([A-Z0-9]{10}\)' "$WORK/c18.sh" >"$WORK/c18.hit"; then
    fail "C18" "a Team ID-like literal follows Developer ID: $(head -n 2 "$WORK/c18.hit" | tr '\n' ' ')"
  else
    pass "C18" "no Team ID-like literal after Developer ID"
  fi
}

# C19: sign.sh refuses bad arguments and environment with exit 64 and a message about the cause,
# before the system check, so this runs off a Mac too. No refusal creates the output folder.
c19_run() {
  bash "$MAC/sign.sh" "$@" >"$WORK/c19.out" 2>&1
  echo $? >"$WORK/c19.rc"
}
c19_check() { # NAME WANT_TEXT
  c19_rc=$(cat "$WORK/c19.rc")
  c19_msg=$(cat "$WORK/c19.out")
  case $c19_msg in
    *"$2"*) c19_ok=1 ;;
    *) c19_ok=0 ;;
  esac
  if [ "$c19_rc" -eq 64 ] && [ "$c19_ok" -eq 1 ]; then
    pass "C19" "sign.sh refuses ($1) with 64 and '$2'"
  else
    fail "C19" "sign.sh ($1): exit $c19_rc, message '$c19_msg' (want 64 and '$2')"
  fi
}
c19() {
  c19_d=$WORK/c19
  mkdir -p "$c19_d/p" "$c19_d/keys" "$c19_d/fake/packaging/macos" "$c19_d/fake/packaging/repro"
  : >"$c19_d/p/wren-1.0.0.unsigned.pkg"
  : >"$c19_d/keys/AuthKey_X.p8"
  : >"$c19_d/keys/AuthKey_X.pem"
  : >"$c19_d/ci.txt"
  : >"$c19_d/p/inside.txt"
  c19_pkg=$c19_d/p/wren-1.0.0.unsigned.pkg
  WREN_SIGN_OUT=$c19_d/never
  WREN_SIGN_APP_IDENTITY="Developer ID Application: Test (TEST000000)"
  WREN_SIGN_INSTALLER_IDENTITY="Developer ID Installer: Test (TEST000000)"
  WREN_SIGN_TEAM_ID=TEST000000
  WREN_NOTARY_KEY=$c19_d/keys/AuthKey_X.p8
  WREN_NOTARY_KEY_ID=TESTKEY123
  WREN_NOTARY_ISSUER=00000000-0000-0000-0000-000000000000
  export WREN_SIGN_OUT WREN_SIGN_APP_IDENTITY WREN_SIGN_INSTALLER_IDENTITY WREN_SIGN_TEAM_ID WREN_NOTARY_KEY WREN_NOTARY_KEY_ID WREN_NOTARY_ISSUER
  c19_run
  c19_check "no arguments" usage
  c19_run nonsense --pkg "$c19_pkg" --version 1.0.0
  c19_check "unknown mode" usage
  for c19_v in 01.1.0 1.2.3.4.5 1.0 1234567890.0.0 ''; do
    c19_run adhoc --pkg "$c19_pkg" --version "$c19_v"
    c19_check "version '$c19_v'" "bad version"
  done
  c19_run adhoc --version 1.0.0
  c19_check "no --pkg" "missing --pkg"
  c19_ci="--ci-sums $c19_d/ci.txt"
  # shellcheck disable=SC2086
  {
    for c19_u in WREN_SIGN_APP_IDENTITY WREN_SIGN_INSTALLER_IDENTITY WREN_SIGN_TEAM_ID WREN_NOTARY_KEY WREN_NOTARY_KEY_ID WREN_NOTARY_ISSUER; do
      (unset "$c19_u"; c19_run developer-id --pkg "$c19_pkg" --version 1.0.0 $c19_ci)
      c19_check "$c19_u unset" "$c19_u"
    done
    (WREN_SIGN_TEAM_ID=abc; export WREN_SIGN_TEAM_ID; c19_run developer-id --pkg "$c19_pkg" --version 1.0.0 $c19_ci)
    c19_check "Team ID malformed" "WREN_SIGN_TEAM_ID"
    (WREN_SIGN_APP_IDENTITY="Somebody"; export WREN_SIGN_APP_IDENTITY; c19_run developer-id --pkg "$c19_pkg" --version 1.0.0 $c19_ci)
    c19_check "app identity not a Developer ID name" "WREN_SIGN_APP_IDENTITY"
    (WREN_SIGN_APP_IDENTITY="Developer ID Installer: Test (TEST000000)"; export WREN_SIGN_APP_IDENTITY; c19_run developer-id --pkg "$c19_pkg" --version 1.0.0 $c19_ci)
    c19_check "app identity with the installer prefix" "WREN_SIGN_APP_IDENTITY"
    (WREN_SIGN_APP_IDENTITY="Developer ID Application: Test (OTHER00000)"; export WREN_SIGN_APP_IDENTITY; c19_run developer-id --pkg "$c19_pkg" --version 1.0.0 $c19_ci)
    c19_check "app identity of another team" "WREN_SIGN_APP_IDENTITY"
    (WREN_SIGN_INSTALLER_IDENTITY="Developer ID Application: Test (TEST000000)"; export WREN_SIGN_INSTALLER_IDENTITY; c19_run developer-id --pkg "$c19_pkg" --version 1.0.0 $c19_ci)
    c19_check "installer identity with the application prefix" "WREN_SIGN_INSTALLER_IDENTITY"
    (WREN_NOTARY_KEY_ID=short; export WREN_NOTARY_KEY_ID; c19_run developer-id --pkg "$c19_pkg" --version 1.0.0 $c19_ci)
    c19_check "key ID malformed" "WREN_NOTARY_KEY_ID"
    (WREN_NOTARY_ISSUER=nope; export WREN_NOTARY_ISSUER; c19_run developer-id --pkg "$c19_pkg" --version 1.0.0 $c19_ci)
    c19_check "issuer malformed" "WREN_NOTARY_ISSUER"
    (WREN_SIGN_APP_CERT_SHA256=abc; export WREN_SIGN_APP_CERT_SHA256; c19_run developer-id --pkg "$c19_pkg" --version 1.0.0 $c19_ci)
    c19_check "app certificate pin malformed" "WREN_SIGN_APP_CERT_SHA256"
    (WREN_NOTARY_KEY=$c19_d/keys/AuthKey_X.pem; export WREN_NOTARY_KEY; c19_run developer-id --pkg "$c19_pkg" --version 1.0.0 $c19_ci)
    c19_check "key not named *.p8" "*.p8"
    (WREN_NOTARY_KEY=$c19_d/keys/missing.p8; export WREN_NOTARY_KEY; c19_run developer-id --pkg "$c19_pkg" --version 1.0.0 $c19_ci)
    c19_check "key file missing" "not a file"
    c19_run developer-id --pkg "$c19_pkg" --version 1.0.0
    c19_check "no --ci-sums" "--ci-sums"
    c19_run developer-id --pkg "$c19_pkg" --version 1.0.0 --ci-sums "$c19_d/p/inside.txt"
    c19_check "--ci-sums is a file beside --pkg" "CI's own list"
    c19_run developer-id --pkg "$c19_pkg" --version 1.0.0 --ci-sums "$c19_d/missing.txt"
    c19_check "--ci-sums missing" "no such file"
    (WREN_SIGN_OUT=$c19_d/p; export WREN_SIGN_OUT; c19_run developer-id --pkg "$c19_pkg" --version 1.0.0 $c19_ci)
    c19_check "output folder not empty" "not empty"
    c19_run developer-id --pkg "$c19_pkg" --version 1.0.0 $c19_ci --adhoc
    c19_check "--adhoc outside verify" "--adhoc"
    c19_run notarize --pkg "$c19_pkg" --version 1.0.0 --submission-id nope
    c19_check "submission ID not a UUID" "UUID"
  }
  # A copy of sign.sh in a folder of its own: its checkout is c19/fake, so a key inside it lies under the checkout.
  cp "$MAC/sign.sh" "$MAC/lib-pkg.sh" "$c19_d/fake/packaging/macos/"
  cp "$ROOT/packaging/repro/lib.sh" "$c19_d/fake/packaging/repro/"
  : >"$c19_d/fake/AuthKey_X.p8"
  c19_save=$MAC
  MAC=$c19_d/fake/packaging/macos
  (WREN_NOTARY_KEY=$c19_d/fake/AuthKey_X.p8; export WREN_NOTARY_KEY; c19_run developer-id --pkg "$c19_pkg" --version 1.0.0 --ci-sums "$c19_d/ci.txt")
  MAC=$c19_save
  c19_check "key under the checkout" "under the checkout"
  if [ -e "$c19_d/never" ]; then fail "C19" "a refusing sign.sh created its output folder"; else pass "C19" "a refusing sign.sh created nothing"; fi
}

# --- content mode ---

# The files of a package's component as "mode owner:group path", from its Bom.
pkg_files() {
  bom_list "$1" | LC_ALL=C sort -k3
}

c01() {
  if xar -tf "$PKG" >"$WORK/xar.out" 2>&1; then pass "C01" "xar lists the package"; else fail "C01" "xar -tf failed"; fi
  case $SIGNATURE in
    none)
      if pkgutil --check-signature "$PKG" 2>&1 | grep -q 'no signature'; then
        pass "C01" "pkgutil says: no signature"
      else
        fail "C01" "pkgutil --check-signature does not say 'no signature'"
      fi
      case $(basename "$PKG") in
        *.unsigned.pkg) pass "C01" "the file name holds .unsigned" ;;
        *) fail "C01" "the file name does not hold .unsigned: $(basename "$PKG")" ;;
      esac
      ;;
    adhoc)
      # An ad-hoc package has no package signature (only the app inside has an ad-hoc one).
      if pkgutil --check-signature "$PKG" 2>&1 | grep -q 'no signature'; then
        pass "C01" "pkgutil says: no signature (ad-hoc: the package itself is not signed)"
      else
        fail "C01" "pkgutil --check-signature does not say 'no signature' for an ad-hoc package"
      fi
      eq C01 "file name" "wren-$VERSION.adhoc.pkg" "$(basename "$PKG")"
      ;;
    developer-id)
      pkgutil --check-signature "$PKG" >"$WORK/sig.out" 2>&1
      c01_sig=$(cat "$WORK/sig.out")
      case $c01_sig in
        *"Status: signed by a developer certificate issued by Apple for distribution"*) pass "C01" "signed by a developer certificate issued by Apple for distribution" ;;
        *) fail "C01" "the package is not signed for distribution: $c01_sig" ;;
      esac
      case $c01_sig in *"Signed with a trusted timestamp"*) pass "C01" "a trusted timestamp" ;; *) fail "C01" "no trusted timestamp" ;; esac
      c01_c1=$(sed -n 's/^ *1\. //p' "$WORK/sig.out")
      c01_c2=$(sed -n 's/^ *2\. //p' "$WORK/sig.out")
      c01_c3=$(sed -n 's/^ *3\. //p' "$WORK/sig.out")
      case $c01_c1 in "Developer ID Installer: "*" ($TEAM_ID)") pass "C01" "chain 1 is a Developer ID Installer of the team" ;; *) fail "C01" "chain 1 is '$c01_c1'" ;; esac
      eq C01 "chain 2" "Developer ID Certification Authority" "$c01_c2"
      eq C01 "chain 3" "Apple Root CA" "$c01_c3"
      eq C01 "file name" "wren-$VERSION.pkg" "$(basename "$PKG")"
      ;;
  esac
}

c02() {
  if pkgutil --expand-full "$PKG" "$X" >"$WORK/expand.out" 2>&1; then
    pass "C02" "pkgutil --expand-full works"
  else
    fail "C02" "pkgutil --expand-full failed: $(cat "$WORK/expand.out")"
    return 1
  fi
  if [ -f "$X/Distribution" ]; then pass "C02" "Distribution is there"; else fail "C02" "no Distribution"; fi
  c02_n=$(find "$X" -maxdepth 1 -name '*.pkg' | wc -l | tr -d ' ')
  if [ "$c02_n" -eq 1 ]; then pass "C02" "one nested component"; else fail "C02" "$c02_n nested components"; fi
  CP=$(find "$X" -maxdepth 1 -name '*.pkg' | head -n 1)
  if [ ! -f "$CP/PackageInfo" ] || [ ! -f "$CP/Bom" ]; then
    fail "C02" "the component has no PackageInfo or Bom"
    return 1
  fi
  return 0
}

eq() { # NAME DETAIL WANT GOT
  if [ "$3" = "$4" ]; then pass "$1" "$2 = $3"; else fail "$1" "$2: want '$3', got '$4'"; fi
}

c03() {
  pi=$CP/PackageInfo
  eq C03 "identifier" "$PKGID" "$(xml_attr "$pi" '<pkg-info' identifier)"
  eq C03 "version" "$VERSION" "$(xml_attr "$pi" '<pkg-info' version)"
  eq C03 "install-location" "/" "$(xml_attr "$pi" '<pkg-info' install-location)"
  eq C03 "relocatable" "false" "$(xml_attr "$pi" '<pkg-info' relocatable)"
  eq C03 "auth" "root" "$(xml_attr "$pi" '<pkg-info' auth)"
  eq C03 "minimumSystemVersion" "13.0" "$(xml_attr "$pi" '<pkg-info' minimumSystemVersion)"
  if grep -q '<relocate/>' "$pi"; then pass "C03" "<relocate/> is empty"; else fail "C03" "<relocate/> is not empty or missing"; fi
  if grep -q '<bundle-version/>' "$pi"; then pass "C03" "<bundle-version/> is empty"; else fail "C03" "<bundle-version/> is not empty or missing"; fi
  c03_s=$(grep -o '<[a-z]*install file="[^"]*"' "$pi" | tr '\n' ' ')
  eq C03 "scripts" '<preinstall file="./preinstall" <postinstall file="./postinstall" ' "$c03_s"
  c03_keep=$(sed -n 's/^APPLICATIONS_KEEP_PERMISSIONS=\([01]\).*/\1/p' "$MAC/build.sh" | head -n 1)
  c03_want=true
  [ "$c03_keep" = 1 ] && c03_want=false
  eq C03 "overwrite-permissions (build.sh APPLICATIONS_KEEP_PERMISSIONS=$c03_keep)" "$c03_want" "$(xml_attr "$pi" '<pkg-info' overwrite-permissions)"
}

c04() {
  pi=$CP/PackageInfo
  eq C04 "bundle path" "./Applications/Wren.app" "$(xml_attr "$pi" '<bundle path=' path)"
  eq C04 "bundle id" "com.wrendns.wren" "$(xml_attr "$pi" '<bundle path=' id)"
  eq C04 "CFBundleShortVersionString" "$SHORT" "$(xml_attr "$pi" '<bundle path=' CFBundleShortVersionString)"
  eq C04 "CFBundleVersion" "$VERSION" "$(xml_attr "$pi" '<bundle path=' CFBundleVersion)"
  d=$X/Distribution
  eq C04 "hostArchitectures" "arm64,x86_64" "$(xml_attr "$d" '<options' hostArchitectures)"
  eq C04 "require-scripts" "false" "$(xml_attr "$d" '<options' require-scripts)"
  eq C04 "os-version min" "13.0" "$(xml_attr "$d" '<os-version' min)"
  eq C04 "enable_localSystem" "true" "$(xml_attr "$d" '<domains' enable_localSystem)"
  eq C04 "enable_anywhere" "false" "$(xml_attr "$d" '<domains' enable_anywhere)"
  eq C04 "enable_currentUserHome" "false" "$(xml_attr "$d" '<domains' enable_currentUserHome)"
  eq C04 "pkg-ref version" "$VERSION" "$(xml_attr "$d" '<pkg-ref id="com.wrendns.wren.pkg" version' version)"
}

c05() {
  if [ "$SIGNATURE" = none ]; then
    no_comments "$MAC/test/expected-files.txt" | LC_ALL=C sort -k3 >"$WORK/want.txt"
  else
    { no_comments "$MAC/test/expected-files.txt"; no_comments "$MAC/test/expected-files-signed.txt"; } | LC_ALL=C sort -k3 >"$WORK/want.txt"
  fi
  pkg_files "$CP/Bom" >"$WORK/have.txt"
  if diff "$WORK/want.txt" "$WORK/have.txt" >"$WORK/bom.diff"; then
    pass "C05" "the Bom equals the expected files ($(wc -l <"$WORK/have.txt" | tr -d ' ') entries)"
  else
    fail "C05" "the Bom differs from expected-files.txt: $(head -n 6 "$WORK/bom.diff" | tr '\n' ' ')"
  fi
  c05_bad=$(awk '$1 ~ /^link-/ || length($1) > 3 || $3 ~ /\/\._/ || $3 ~ /\.DS_Store$/ { print $3 }' "$WORK/have.txt")
  if [ -z "$c05_bad" ]; then pass "C05" "no symlink, set-id bit, ._ file or .DS_Store"; else fail "C05" "found: $c05_bad"; fi
}

c06() {
  sd=$CP/Scripts
  c06_names=$(find "$sd" -mindepth 1 -maxdepth 1 -exec basename {} \; | LC_ALL=C sort | tr '\n' ' ')
  eq C06 "the Scripts folder holds" "postinstall preinstall " "$c06_names"
  for c06_f in preinstall postinstall; do
    eq C06 "$c06_f mode" "755" "$(stat -f '%Lp' "$sd/$c06_f")"
    eq C06 "$c06_f first line" '#!/bin/sh' "$(head -n 1 "$sd/$c06_f")"
    if sh -n "$sd/$c06_f" 2>"$WORK/sh.err"; then pass "C06" "$c06_f passes sh -n"; else fail "C06" "$c06_f fails sh -n"; fi
    cat "$MAC/scripts/lib.sh" "$MAC/scripts/$c06_f.sh" >"$WORK/want-$c06_f"
    if cmp -s "$WORK/want-$c06_f" "$sd/$c06_f"; then pass "C06" "$c06_f equals lib.sh + $c06_f.sh"; else fail "C06" "$c06_f differs from lib.sh + $c06_f.sh"; fi
  done
  un=$CP/Payload/Applications/Wren.app/Contents/Resources/uninstall
  eq C06 "uninstall mode" "755" "$(stat -f '%Lp' "$un")"
  eq C06 "uninstall first line" '#!/bin/sh' "$(head -n 1 "$un")"
  if sh -n "$un" 2>"$WORK/sh.err"; then pass "C06" "uninstall passes sh -n"; else fail "C06" "uninstall fails sh -n"; fi
  cat "$MAC/scripts/lib.sh" "$MAC/scripts/uninstall.sh" >"$WORK/want-uninstall"
  if cmp -s "$WORK/want-uninstall" "$un"; then pass "C06" "uninstall equals lib.sh + uninstall.sh"; else fail "C06" "uninstall differs from lib.sh + uninstall.sh"; fi
}

# The keys of a property list (top level), sorted.
plist_keys() {
  plutil -p "$1" | sed -n 's/^  "\([^"]*\)" => .*/\1/p' | LC_ALL=C sort | tr '\n' ' '
}

pval() { # FILE KEYPATH
  plutil -extract "$2" raw -o - "$1" 2>/dev/null
}

c08() {
  lp=$CP/Payload/Library/LaunchAgents/com.wrendns.wren.plist
  eq C08 "launch agent keys" "AssociatedBundleIdentifiers KeepAlive Label LimitLoadToSessionType ProcessType ProgramArguments RunAtLoad " "$(plist_keys "$lp")"
  eq C08 "Label" "$LABEL" "$(pval "$lp" Label)"
  eq C08 "ProgramArguments.0" "$APP_PATH/Contents/MacOS/wren" "$(pval "$lp" ProgramArguments.0)"
  eq C08 "ProgramArguments.1" "--tray" "$(pval "$lp" ProgramArguments.1)"
  eq C08 "ProgramArguments count" "2" "$(pval "$lp" ProgramArguments)"
  eq C08 "RunAtLoad" "true" "$(pval "$lp" RunAtLoad)"
  eq C08 "KeepAlive" "true" "$(pval "$lp" KeepAlive)"
  eq C08 "LimitLoadToSessionType" "Aqua" "$(pval "$lp" LimitLoadToSessionType)"
  eq C08 "AssociatedBundleIdentifiers.0" "com.wrendns.wren" "$(pval "$lp" AssociatedBundleIdentifiers.0)"
  eq C08 "AssociatedBundleIdentifiers count" "1" "$(pval "$lp" AssociatedBundleIdentifiers)"
  eq C08 "ProcessType" "Interactive" "$(pval "$lp" ProcessType)"
}

c09() {
  ip=$CP/Payload/Applications/Wren.app/Contents/Info.plist
  eq C09 "Info.plist keys" "CFBundleDevelopmentRegion CFBundleDisplayName CFBundleExecutable CFBundleIconFile CFBundleIdentifier CFBundleInfoDictionaryVersion CFBundleName CFBundlePackageType CFBundleShortVersionString CFBundleVersion LSMinimumSystemVersion LSUIElement " "$(plist_keys "$ip")"
  eq C09 "CFBundleDevelopmentRegion" "en" "$(pval "$ip" CFBundleDevelopmentRegion)"
  eq C09 "CFBundleDisplayName" "Wren" "$(pval "$ip" CFBundleDisplayName)"
  eq C09 "CFBundleExecutable" "wren" "$(pval "$ip" CFBundleExecutable)"
  eq C09 "CFBundleIconFile" "Wren" "$(pval "$ip" CFBundleIconFile)"
  eq C09 "CFBundleIdentifier" "com.wrendns.wren" "$(pval "$ip" CFBundleIdentifier)"
  eq C09 "CFBundleInfoDictionaryVersion" "6.0" "$(pval "$ip" CFBundleInfoDictionaryVersion)"
  eq C09 "CFBundleName" "Wren" "$(pval "$ip" CFBundleName)"
  eq C09 "CFBundlePackageType" "APPL" "$(pval "$ip" CFBundlePackageType)"
  eq C09 "CFBundleShortVersionString" "$SHORT" "$(pval "$ip" CFBundleShortVersionString)"
  eq C09 "CFBundleVersion" "$VERSION" "$(pval "$ip" CFBundleVersion)"
  eq C09 "LSMinimumSystemVersion" "13.0" "$(pval "$ip" LSMinimumSystemVersion)"
  eq C09 "LSUIElement" "true" "$(pval "$ip" LSUIElement)"
}

minos_of() { # FILE ARCH
  otool -arch "$2" -l "$1" | awk '
    $1 == "cmd" && $2 == "LC_BUILD_VERSION" { b = 1; next }
    $1 == "cmd" && $2 == "LC_VERSION_MIN_MACOSX" { v = 1; next }
    b && $1 == "minos" { print $2; b = 0 }
    v && $1 == "version" { print $2; v = 0 }'
}

# The thin slices of the signed program, with the signature removed, against the thin programs of the
# build: arm64 byte-equal, x86_64 the same size and the same load commands except the __LINKEDIT vmsize.
mask_linkedit() {
  otool -l "$1" | awk '
    NR == 1 { next }
    /segname __LINKEDIT/ { seg = 1 }
    seg && $1 == "vmsize" { print "vmsize (masked)"; seg = 0; next }
    { print }'
}

c10_signed() {
  app=$CP/Payload/Applications/Wren.app
  prog=$app/Contents/MacOS/wren
  if codesign --verify --strict --deep --verbose=2 "$app" >"$WORK/cs.out" 2>&1; then pass "C10" "codesign --verify --strict --deep"; else fail "C10" "codesign --verify --strict --deep: $(cat "$WORK/cs.out")"; fi
  for c10_a in arm64 x86_64; do
    codesign -d --verbose=4 --arch "$c10_a" "$app" >"$WORK/cd-$c10_a.out" 2>&1
    c10_t=$(cat "$WORK/cd-$c10_a.out")
    case $c10_t in *"Identifier=$LABEL"*) pass "C10" "$c10_a identifier" ;; *) fail "C10" "$c10_a identifier is not $LABEL" ;; esac
    if grep -Eq 'flags=[^ ]*\(.*runtime' "$WORK/cd-$c10_a.out"; then pass "C10" "$c10_a has the hardened runtime flag"; else fail "C10" "$c10_a has no runtime flag"; fi
    if [ "$SIGNATURE" = adhoc ]; then
      case $c10_t in *"Signature=adhoc"*) pass "C10" "$c10_a ad-hoc signature" ;; *) fail "C10" "$c10_a is not ad-hoc" ;; esac
      case $c10_t in *"TeamIdentifier=not set"*) pass "C10" "$c10_a no Team ID" ;; *) fail "C10" "$c10_a has a Team ID" ;; esac
    else
      c10_au=$(sed -n 's/^Authority=//p' "$WORK/cd-$c10_a.out")
      case $(printf '%s\n' "$c10_au" | sed -n 1p) in "Developer ID Application: "*" ($TEAM_ID)") pass "C10" "$c10_a authority 1" ;; *) fail "C10" "$c10_a authority 1: $(printf '%s\n' "$c10_au" | sed -n 1p)" ;; esac
      eq C10 "$c10_a authority 2" "Developer ID Certification Authority" "$(printf '%s\n' "$c10_au" | sed -n 2p)"
      eq C10 "$c10_a authority 3" "Apple Root CA" "$(printf '%s\n' "$c10_au" | sed -n 3p)"
      case $c10_t in *"TeamIdentifier=$TEAM_ID"*) pass "C10" "$c10_a Team ID" ;; *) fail "C10" "$c10_a Team ID is not $TEAM_ID" ;; esac
      if grep -q '^Timestamp=' "$WORK/cd-$c10_a.out"; then pass "C10" "$c10_a has a secure timestamp"; else fail "C10" "$c10_a has no timestamp"; fi
    fi
  done
  codesign -d -r- "$app" >"$WORK/dr.out" 2>&1
  c10_dr=$(cat "$WORK/dr.out")
  if [ "$SIGNATURE" = adhoc ]; then
    c10_n=$(grep -o 'cdhash H"' "$WORK/dr.out" | wc -l | tr -d ' ')
    eq C10 "cdhashes in the designated requirement (one per slice)" 2 "$c10_n"
    case $c10_dr in *identifier*) fail "C10" "the ad-hoc designated requirement has an identifier" ;; *) pass "C10" "the ad-hoc designated requirement has no identifier" ;; esac
  else
    case $c10_dr in *'anchor apple generic'*) pass "C10" "designated requirement: anchor apple generic" ;; *) fail "C10" "designated requirement lacks anchor apple generic" ;; esac
    case $c10_dr in *"$TEAM_ID"*) pass "C10" "designated requirement holds the Team ID" ;; *) fail "C10" "designated requirement lacks the Team ID" ;; esac
    case $c10_dr in *"$LABEL"*) pass "C10" "designated requirement holds the identifier" ;; *) fail "C10" "designated requirement lacks the identifier" ;; esac
  fi
  for c10_p in arm64:aarch64 x86_64:x86_64; do
    c10_a=${c10_p%%:*}
    c10_d=${c10_p#*:}
    if lipo -thin "$c10_a" "$prog" -output "$WORK/ts-$c10_a" 2>/dev/null && cp "$PROGRAMS/thin/$c10_d/wren" "$WORK/tu-$c10_a" &&
      codesign --remove-signature "$WORK/ts-$c10_a" >/dev/null 2>&1 && codesign --remove-signature "$WORK/tu-$c10_a" >/dev/null 2>&1; then
      if [ "$c10_a" = arm64 ]; then
        if cmp -s "$WORK/ts-$c10_a" "$WORK/tu-$c10_a"; then pass "C10" "the arm64 slice without its signature equals thin/$c10_d/wren"; else fail "C10" "the arm64 slice differs from thin/$c10_d/wren beyond its signature"; fi
      else
        mask_linkedit "$WORK/ts-$c10_a" >"$WORK/ts.l"
        mask_linkedit "$WORK/tu-$c10_a" >"$WORK/tu.l"
        if [ "$(wc -c <"$WORK/ts-$c10_a" | tr -d ' ')" = "$(wc -c <"$WORK/tu-$c10_a" | tr -d ' ')" ] && cmp -s "$WORK/ts.l" "$WORK/tu.l"; then
          pass "C10" "the $c10_a slice without its signature equals thin/$c10_d/wren except the __LINKEDIT size"
        else
          fail "C10" "the $c10_a slice differs from thin/$c10_d/wren beyond the signature and the __LINKEDIT size"
        fi
      fi
    else
      fail "C10" "the $c10_a slice could not be taken apart"
    fi
    eq C10 "$c10_a minos" "13.0" "$(minos_of "$prog" "$c10_a")"
  done
}

c10() {
  if [ "$SIGNATURE" != none ]; then c10_signed; return; fi
  prog=$CP/Payload/Applications/Wren.app/Contents/MacOS/wren
  c10_want=$(awk '$2 == "wren" { print $1 }' "$PROGRAMS/SHA256SUMS")
  c10_have=$(shasum -a 256 "$prog" | cut -d' ' -f1)
  eq C10 "the program SHA-256 against SHA256SUMS" "$c10_want" "$c10_have"
  for c10_p in arm64:aarch64 x86_64:x86_64; do
    c10_a=${c10_p%%:*}
    c10_d=${c10_p#*:}
    if lipo -thin "$c10_a" "$prog" -output "$WORK/thin-$c10_a" 2>/dev/null && cmp -s "$WORK/thin-$c10_a" "$PROGRAMS/thin/$c10_d/wren"; then
      pass "C10" "the $c10_a slice equals thin/$c10_d/wren"
    else
      fail "C10" "the $c10_a slice differs from thin/$c10_d/wren"
    fi
    eq C10 "$c10_a minos" "13.0" "$(minos_of "$prog" "$c10_a")"
  done
}

c11() {
  prog=$CP/Payload/Applications/Wren.app/Contents/MacOS/wren
  for c11_a in arm64 x86_64; do
    c11_bad=$(otool -arch "$c11_a" -L "$prog" | tail -n +2 | awk '{ print $1 }' | grep -vE '^(/usr/lib/|/System/Library/Frameworks/)')
    if [ -z "$c11_bad" ]; then pass "C11" "$c11_a links only /usr/lib and system frameworks"; else fail "C11" "$c11_a links: $c11_bad"; fi
  done
  printf '%s\n' "$ROOT" "$WORK" "$HOME" "$(dirname "$PKG")" >"$WORK/needles"
  if find "$CP/Payload" -type f -exec sh "$ROOT/packaging/repro/scan-paths.sh" "$WORK/needles" {} + >"$WORK/scan.out" 2>&1; then
    pass "C11" "scan-paths.sh finds no path of a machine in the payload"
  else
    fail "C11" "scan-paths.sh: $(grep -v '^clean: ' "$WORK/scan.out" | head -n 3 | tr '\n' ' ')"
  fi
  note "C11" "codesign -dv: $(codesign -dv "$prog" 2>&1 | sed 's|^Executable=.*|Executable=(path)|' | tr '\n' ';')"
}

c12() {
  un=$CP/Payload/Applications/Wren.app/Contents/Resources/uninstall
  if run_limited 60 sh "$un" --dry-run >"$WORK/dry.out" 2>&1; then
    pass "C12" "the real uninstall with --dry-run exits 0 without root"
  else
    fail "C12" "the real uninstall with --dry-run failed"
  fi
  for c12_l in "remove $PLIST_PATH" "remove $APP_PATH" "forget $PKGID"; do
    if [ "$(grep -cxF "$c12_l" "$WORK/dry.out")" -eq 1 ]; then pass "C12" "dry run line: $c12_l"; else fail "C12" "dry run does not hold exactly one line '$c12_l'"; fi
  done
  c12_other=$(grep -vxF -e "remove $PLIST_PATH" -e "remove $APP_PATH" -e "forget $PKGID" "$WORK/dry.out" | grep -vE '^(bootout gui/[0-9]+/com\.wrendns\.wren|stop [0-9]+)$')
  if [ -z "$c12_other" ]; then pass "C12" "every other dry run line is a bootout or a stop"; else fail "C12" "unexpected dry run lines: $c12_other"; fi
}

c13() {
  if iconutil -c iconset -o "$WORK/icon.iconset" "$CP/Payload/Applications/Wren.app/Contents/Resources/Wren.icns" >"$WORK/icon.out" 2>&1; then
    pass "C13" "iconutil reads Wren.icns"
  else
    fail "C13" "iconutil failed: $(cat "$WORK/icon.out")"
    return
  fi
  eq C13 "images in the iconset" "7" "$(find "$WORK/icon.iconset" -name '*.png' | wc -l | tr -d ' ')"
}

c14() {
  if [ -z "$PKG_SAME" ]; then return; fi
  if ! { pkgutil --expand "$PKG" "$WORK/s1" && pkgutil --expand "$PKG_SAME" "$WORK/s2"; }; then
    fail "C14" "pkgutil --expand failed"
    return
  fi
  eq C14 "identifier" "$(xml_attr "$WORK/s1/wren-component.pkg/PackageInfo" '<pkg-info' identifier)" "$(xml_attr "$WORK/s2/wren-component.pkg/PackageInfo" '<pkg-info' identifier)"
  if [ "$(pkg_files "$WORK/s1/wren-component.pkg/Bom")" = "$(pkg_files "$WORK/s2/wren-component.pkg/Bom")" ]; then pass "C14" "the file lists are equal"; else fail "C14" "the file lists differ"; fi
  if cmp -s "$WORK/s1/wren-component.pkg/Bom" "$WORK/s2/wren-component.pkg/Bom"; then pass "C14" "the Bom files are byte-equal"; else fail "C14" "the Bom files differ"; fi
  if cmp -s "$WORK/s1/wren-component.pkg/Payload" "$WORK/s2/wren-component.pkg/Payload"; then pass "C14" "the Payload files are byte-equal"; else fail "C14" "the Payload files differ"; fi
}

c14b() {
  if [ -z "$PKG_NEXT" ]; then return; fi
  pkgutil --expand-full "$PKG_NEXT" "$WORK/n" || { fail "C14b" "pkgutil --expand-full failed"; return; }
  NP=$WORK/n/wren-component.pkg
  eq C14b "identifier" "$(xml_attr "$CP/PackageInfo" '<pkg-info' identifier)" "$(xml_attr "$NP/PackageInfo" '<pkg-info' identifier)"
  if [ "$(pkg_files "$CP/Bom")" = "$(pkg_files "$NP/Bom")" ]; then pass "C14b" "the file lists are equal"; else fail "C14b" "the file lists differ"; fi
  # The version is in these four places only: the Info.plist, PackageInfo, Distribution, and the
  # Bom, which records the size and checksum of every file.
  diff -rq "$X" "$WORK/n" >"$WORK/n.diff" 2>&1
  c14b_re='Payload/Applications/Wren.app/Contents/Info.plist|/PackageInfo |/Bom |/Distribution '
  if [ "$SIGNATURE" != none ]; then
    # The seal and the signed program change with the Info.plist, so they differ too.
    c14b_re="$c14b_re|Payload/Applications/Wren.app/Contents/MacOS/wren|Payload/Applications/Wren.app/Contents/_CodeSignature/CodeResources"
  fi
  c14b_other=$(grep -vE "$c14b_re" "$WORK/n.diff")
  if [ -z "$c14b_other" ]; then pass "C14b" "the trees differ only in Info.plist, PackageInfo, Bom and Distribution"; else fail "C14b" "other differences: $c14b_other"; fi
  eq C14b "next version in PackageInfo" "$VERSION_NEXT" "$(xml_attr "$NP/PackageInfo" '<pkg-info' version)"
  eq C14b "next CFBundleVersion" "$VERSION_NEXT" "$(pval "$NP/Payload/Applications/Wren.app/Contents/Info.plist" CFBundleVersion)"
  eq C14b "next CFBundleShortVersionString" "$(printf '%s' "$VERSION_NEXT" | cut -d. -f1-3)" "$(pval "$NP/Payload/Applications/Wren.app/Contents/Info.plist" CFBundleShortVersionString)"
}

# C20: the signed package against the unsigned package it was made from (the S6 comparison of
# sign.sh): the scripts equal, PackageInfo and Distribution differ only in the payload size lines, and
# every payload file is equal except the program and the seal.
c20() {
  if [ -z "$PKG_UNSIGNED" ]; then return; fi
  if ! pkgutil --expand-full "$PKG_UNSIGNED" "$WORK/u" >"$WORK/u.out" 2>&1; then fail "C20" "pkgutil --expand-full of the unsigned package failed"; return; fi
  UP=$WORK/u/wren-component.pkg
  if cmp -s "$UP/Scripts/preinstall" "$CP/Scripts/preinstall" && cmp -s "$UP/Scripts/postinstall" "$CP/Scripts/postinstall"; then pass "C20" "the Scripts are equal"; else fail "C20" "the Scripts differ"; fi
  diff "$UP/PackageInfo" "$CP/PackageInfo" >"$WORK/pi.diff"
  if awk '/^[<>]/ && !/<payload / { bad = 1 } END { exit !bad }' "$WORK/pi.diff"; then fail "C20" "PackageInfo differs beyond its payload line"; else pass "C20" "PackageInfo differs only in its payload line"; fi
  diff "$WORK/u/Distribution" "$X/Distribution" >"$WORK/dist.diff"
  if awk '/^[<>]/ && !/installKBytes/ { bad = 1 } END { exit !bad }' "$WORK/dist.diff"; then fail "C20" "Distribution differs beyond installKBytes"; else pass "C20" "Distribution differs only in installKBytes"; fi
  (cd "$UP/Payload" && find . -type f | LC_ALL=C sort) >"$WORK/files.u"
  (cd "$CP/Payload" && find . -type f | LC_ALL=C sort | grep -v '^\./Applications/Wren.app/Contents/_CodeSignature/') >"$WORK/files.s"
  if cmp -s "$WORK/files.u" "$WORK/files.s"; then pass "C20" "the signed payload has the unsigned files and the seal only"; else fail "C20" "the file lists of the payloads differ"; fi
  c20_bad=
  while IFS= read -r c20_f; do
    [ "$c20_f" = ./Applications/Wren.app/Contents/MacOS/wren ] && continue
    cmp -s "$UP/Payload/$c20_f" "$CP/Payload/$c20_f" || c20_bad="$c20_bad $c20_f"
  done <"$WORK/files.u"
  if [ -z "$c20_bad" ]; then pass "C20" "every file except the program is equal"; else fail "C20" "changed:$c20_bad"; fi
}

# C21 (ad-hoc): the signed program with the hardened runtime still loads and runs. Its exit status
# must be below 128 (not killed). It runs inline: see the note on syspolicyd in the Mac memory.
c21() {
  if [ "$SIGNATURE" != adhoc ]; then return; fi
  mkdir -p "$WORK/c21home"
  c21_prog=$CP/Payload/Applications/Wren.app/Contents/MacOS/wren
  (HOME=$WORK/c21home; export HOME; run_limited 60 "$c21_prog" --print) >"$WORK/c21.out" 2>&1
  c21_rc=$?
  if [ "$c21_rc" -lt 128 ]; then pass "C21" "the signed program runs (wren --print exit $c21_rc)"; else fail "C21" "the signed program was killed (wren --print exit $c21_rc): $(head -n 3 "$WORK/c21.out" | tr '\n' ' ')"; fi
}

# --- C15: the joined scripts against stubs, in the work folder ---

# The constants block of the scripts, replaced: the paths are in the work folder, the tools that
# change a machine are stubs, and the owner of the files is this user.
c15_make_scripts() { # OWNER_UID PARENT_UID
  mk_orig=$WORK/c15/orig-consts
  sed -n '/^# --- constants ---$/,/^# --- end constants ---$/p' "$MAC/scripts/lib.sh" >"$mk_orig"
  {
    sed -e "s|^APP=.*|APP=$C15FS/apps/Wren.app|" \
      -e "s|^PLIST=.*|PLIST=$C15FS/lib/LaunchAgents/com.wrendns.wren.plist|" \
      -e "s|^OWNER_UID=.*|OWNER_UID=$1|" \
      -e "s|^PARENTS=.*|PARENTS=\"$C15FS/lib/LaunchAgents $C15FS/lib $C15FS\"|" \
      -e "s|^PARENT_UID=.*|PARENT_UID=$2|" \
      -e "s|^LAUNCHCTL=.*|LAUNCHCTL=$STUB_BIN/launchctl|" \
      -e "s|^PS=.*|PS=$STUB_BIN/ps|" \
      -e "s|^LSOF=.*|LSOF=$STUB_BIN/lsof|" \
      -e "s|^KILL=.*|KILL=$STUB_BIN/kill|" \
      -e "s|^SLEEP=.*|SLEEP=$STUB_BIN/sleep|" \
      -e "s|^PKGUTIL=.*|PKGUTIL=$STUB_BIN/pkgutil|" \
      -e "s|^ID=.*|ID=$STUB_BIN/id|" "$mk_orig"
  } >"$WORK/c15/consts"
  for mk_s in preinstall postinstall uninstall; do
    awk -v cf="$WORK/c15/consts" '
      /^# --- constants ---$/ { while ((getline l < cf) > 0) print l; close(cf); skip = 1; next }
      /^# --- end constants ---$/ { skip = 0; next }
      !skip { print }' "$MAC/scripts/lib.sh" >"$WORK/c15/$mk_s.head"
    cat "$WORK/c15/$mk_s.head" "$MAC/scripts/$mk_s.sh" >"$WORK/c15/$mk_s"
    rm -f "$WORK/c15/$mk_s.head"
  done
}

# The safety check before any replaced script runs: no path or tool of this machine is left in it.
c15_safe() {
  # The work folder goes into the constants unquoted: only plain path characters may be in it.
  case $WORK in
    *[!A-Za-z0-9/._-]*) fail "C15" "safety: the work folder path has other characters than A-Z a-z 0-9 / . _ -"; return 1 ;;
  esac
  for sf_s in preinstall postinstall uninstall; do
    if code_lines "$WORK/c15/$sf_s" | grep -nE "/Applications/|/Library/LaunchAgents/|(^|[=[:space:]\"'])/(bin/launchctl|bin/kill|usr/sbin/lsof|usr/sbin/pkgutil)" >"$WORK/c15/safe.hit"; then
      fail "C15" "safety: $sf_s still holds a real path or tool: $(head -n 2 "$WORK/c15/safe.hit" | tr '\n' ' ')"
      return 1
    fi
    # A tool called by its bare name would be the real one (the scripts set PATH).
    if code_lines "$WORK/c15/$sf_s" | grep -nE '(^|[|;&({]|then|do|else|\$\()[[:space:]]*(launchctl|kill|lsof|pkgutil|installer|sudo)([[:space:]]|$)' >"$WORK/c15/safe.hit"; then
      fail "C15" "safety: $sf_s calls a tool of this machine by its bare name: $(head -n 2 "$WORK/c15/safe.hit" | tr '\n' ' ')"
      return 1
    fi
    for sf_v in APP PLIST; do
      case $(sed -n "s/^$sf_v=//p" "$WORK/c15/$sf_s" | head -n 1) in
        "$WORK"/*) ;;
        *) fail "C15" "safety: $sf_v of $sf_s is not under the work folder"; return 1 ;;
      esac
    done
  done
  pass "C15" "safety: the replaced scripts hold no real path or tool, APP and PLIST are under the work folder"
  return 0
}

# The stub files hold $ on purpose: they are written with single quotes.
# shellcheck disable=SC2016
c15_stubs() {
  mkdir -p "$STUB_BIN"
  cat >"$STUB_BIN/launchctl" <<'EOF'
#!/bin/sh
echo "launchctl $*" >>"$STUB_LOG"
case $1 in
  print)
    for u in $STUB_GUI; do [ "$2" = "gui/$u" ] && exit 0; done
    exit 113 ;;
  bootout)
    if [ "${STUB_BOOTOUT_KILLS:-0}" = 1 ]; then
      u=${2#gui/}
      u=${u%%/*}
      "$STUB_BIN/dropblocks" "$STUB_LSOF" u "$u"
    fi
    exit "${STUB_BOOTOUT_RC:-0}" ;;
  bootstrap)
    u=${2#gui/}
    for f in $STUB_BOOTSTRAP_FAIL; do [ "$f" = "$u" ] && exit 5; done
    exit 0 ;;
esac
exit 0
EOF
  cat >"$STUB_BIN/dropblocks" <<'EOF'
#!/bin/sh
# dropblocks FILE KEY VALUE: removes the lsof blocks (p, u, n lines) whose KEY line has the VALUE.
/usr/bin/awk -v k="$2" -v v="$3" '
  function flush() { if (blk != "" && !drop) printf "%s", blk; blk = ""; drop = 0 }
  /^p/ { flush() }
  { blk = blk $0 "\n"; if (substr($0, 1, 1) == k && substr($0, 2) == v) drop = 1 }
  END { flush() }' "$1" >"$1.new" && /bin/mv "$1.new" "$1"
EOF
  cat >"$STUB_BIN/kill" <<'EOF'
#!/bin/sh
echo "kill $*" >>"$STUB_LOG"
[ "${STUB_KILL_IGNORE:-0}" = 1 ] && exit 0
for a in "$@"; do pid=$a; done
"$STUB_BIN/dropblocks" "$STUB_LSOF" p "$pid"
exit 0
EOF
  # shellcheck disable=SC2016
  printf '#!/bin/sh\ncat "$STUB_PS"\n' >"$STUB_BIN/ps"
  printf '#!/bin/sh\ncat "$STUB_LSOF"\n' >"$STUB_BIN/lsof"
  printf '#!/bin/sh\necho "pkgutil $*" >>"$STUB_LOG"\nexit 0\n' >"$STUB_BIN/pkgutil"
  printf '#!/bin/sh\necho "${STUB_UID:-0}"\n' >"$STUB_BIN/id"
  printf '#!/bin/sh\nexit 0\n' >"$STUB_BIN/sleep"
  chmod 755 "$STUB_BIN"/*
}

# The tree of the good case: owned by this user, no write for group or others.
c15_tree() {
  chmod -R u+rwX "$C15FS" 2>/dev/null
  chmod -RN "$C15FS" 2>/dev/null
  rm -rf "$C15FS"
  mkdir -p "$C15FS/apps/Wren.app/Contents/MacOS" "$C15FS/apps/Wren.app/Contents/Resources" "$C15FS/lib/LaunchAgents"
  printf '#!/bin/sh\nexit 0\n' >"$C15PROG"
  chmod 755 "$C15PROG"
  sed -e 's/@SHORT_VERSION@/0.1.0/' -e 's/@BUNDLE_VERSION@/0.1.0/' "$MAC/payload/Info.plist" >"$C15FS/apps/Wren.app/Contents/Info.plist"
  chmod 644 "$C15FS/apps/Wren.app/Contents/Info.plist"
  sed "s|$APP_PATH/Contents/MacOS/wren|$C15PROG|" "$MAC/payload/com.wrendns.wren.plist" >"$C15PLIST"
  chmod 644 "$C15PLIST"
  chmod 755 "$C15FS" "$C15FS/apps" "$C15FS/apps/Wren.app" "$C15FS/apps/Wren.app/Contents" "$C15FS/apps/Wren.app/Contents/MacOS" \
    "$C15FS/apps/Wren.app/Contents/Resources" "$C15FS/lib" "$C15FS/lib/LaunchAgents"
}

# The stub state: sessions 501 and 502 have a GUI; 503 has a loginwindow but no session.
c15_reset() {
  STUB_GUI="501 502"
  STUB_BOOTOUT_RC=0
  STUB_BOOTOUT_KILLS=0
  STUB_BOOTSTRAP_FAIL=
  STUB_KILL_IGNORE=0
  STUB_UID=0
  export STUB_GUI STUB_BOOTOUT_RC STUB_BOOTOUT_KILLS STUB_BOOTSTRAP_FAIL STUB_KILL_IGNORE STUB_UID
  printf '0 %s\n501 %s\n502 %s\n503 %s\n504 /usr/bin/other\n' "$LW" "$LW" "$LW" "$LW" >"$STUB_PS"
  : >"$STUB_LSOF"
  : >"$STUB_LOG"
}

# c15_run SCRIPT ARGS...: C_RC is the exit code, $C15OUT the output, $STUB_LOG the calls.
c15_run() {
  : >"$STUB_LOG"
  c15r_s=$1
  shift
  run_limited 60 sh "$WORK/c15/$c15r_s" "$@" >"$C15OUT" 2>&1
  C_RC=$?
}

c15_rc() { # NAME WANT
  if [ "$C_RC" -eq "$2" ]; then pass "C15" "$1: exit $2"; else fail "C15" "$1: want exit $2, got $C_RC ($(head -n 3 "$C15OUT" | tr '\n' ' '))"; fi
}
c15_log_has() { # NAME PATTERN
  if grep -qF -- "$2" "$STUB_LOG"; then pass "C15" "$1: the calls hold '$2'"; else fail "C15" "$1: no call '$2' (calls: $(tr '\n' ';' <"$STUB_LOG"))"; fi
}
c15_log_not() {
  if grep -qF -- "$2" "$STUB_LOG"; then fail "C15" "$1: unexpected call '$2'"; else pass "C15" "$1: no call '$2'"; fi
}
c15_out_has() {
  if grep -qF -- "$2" "$C15OUT"; then pass "C15" "$1: output holds '$2'"; else fail "C15" "$1: output has no '$2' ($(head -n 3 "$C15OUT" | tr '\n' ' '))"; fi
}
c15_no_calls() {
  if [ ! -s "$STUB_LOG" ]; then pass "C15" "$1: no tool was called"; else fail "C15" "$1: tools were called: $(tr '\n' ';' <"$STUB_LOG")"; fi
}
c15_gone() { # NAME PATH
  if [ ! -e "$2" ] && [ ! -L "$2" ]; then pass "C15" "$1: $(basename "$2") is removed"; else fail "C15" "$1: $(basename "$2") is still there"; fi
}
c15_there() {
  if [ -e "$2" ] || [ -L "$2" ]; then pass "C15" "$1: $(basename "$2") is still there"; else fail "C15" "$1: $(basename "$2") was removed"; fi
}
# The first line of the calls that holds a pattern.
c15_line_of() { grep -nF -- "$1" "$STUB_LOG" | head -n 1 | cut -d: -f1; }

c15() {
  me=$(id -u)
  mkdir -p "$WORK/c15" || return 1
  C15FS=$WORK/c15/fs
  C15PROG=$C15FS/apps/Wren.app/Contents/MacOS/wren
  C15PLIST=$C15FS/lib/LaunchAgents/com.wrendns.wren.plist
  C15OUT=$WORK/c15/out
  STUB_BIN=$WORK/c15/bin
  STUB_LOG=$WORK/c15/calls
  STUB_PS=$WORK/c15/ps.txt
  STUB_LSOF=$WORK/c15/lsof.txt
  export STUB_BIN STUB_LOG STUB_PS STUB_LSOF
  c15_stubs
  c15_make_scripts "$me" "$me"
  c15_safe || return 1
  c15_reset

  c15_tree
  c15_run postinstall x / /
  c15_rc "good tree, postinstall" 0
  c15_log_has "good tree" "bootstrap gui/501 $C15PLIST"
  c15_log_has "good tree" "bootstrap gui/502 $C15PLIST"
  c15_log_not "good tree: no bootstrap for a login-window-only session" "bootstrap gui/503"
  c15_log_not "good tree: never uid 0" "gui/0"
  c15_there "good tree" "$C15PLIST"

  # Refusals of the postinstall: each one removes the plist and loads nothing.
  postinstall_refuses() { # NAME
    c15_run postinstall x / /
    c15_rc "$1" 1
    c15_gone "$1" "$C15PLIST"
    c15_log_not "$1" "bootstrap"
  }
  c15_tree; chmod 775 "$C15PROG"; postinstall_refuses "program writable by group"
  c15_tree; chmod 757 "$C15PROG"; postinstall_refuses "program writable by others"
  c15_tree; chmod 4755 "$C15PROG"; postinstall_refuses "setuid program"
  c15_tree; chmod 777 "$C15FS/apps/Wren.app/Contents/MacOS"; postinstall_refuses "writable MacOS folder"
  c15_tree; rm -f "$C15PROG"; ln -s /bin/sh "$C15PROG"; postinstall_refuses "program is a link"
  c15_tree; rm -f "$C15PROG"; postinstall_refuses "missing program"
  c15_tree
  if chmod +a "everyone allow write" "$C15PROG" 2>/dev/null; then
    postinstall_refuses "ACL on the program"
  else
    skip "C15" "ACL on the program: chmod +a is not available here"
  fi
  c15_tree; chmod 666 "$C15PLIST"; postinstall_refuses "plist writable by others"
  c15_tree; sed 's|--tray|--watch|' "$C15PLIST" >"$C15PLIST.new" && mv "$C15PLIST.new" "$C15PLIST"; chmod 644 "$C15PLIST"; postinstall_refuses "plist with a wrong argument"
  c15_tree; sed 's|<string>com.wrendns.wren</string>|<string>com.example.other</string>|' "$C15PLIST" >"$C15PLIST.new" && mv "$C15PLIST.new" "$C15PLIST"; chmod 644 "$C15PLIST"; postinstall_refuses "plist with a wrong label"
  c15_tree; printf '<plist><dict><key>Label</key></dict>' >"$C15PLIST"; postinstall_refuses "plist that is not valid"
  c15_tree; chmod 775 "$C15FS/lib/LaunchAgents"; postinstall_refuses "parent folder writable by group"
  c15_tree; chmod 757 "$C15FS/lib"; postinstall_refuses "second parent writable by others"
  c15_make_scripts "$((me + 1))" "$me"; c15_tree; postinstall_refuses "wrong owner of the files"
  c15_make_scripts "$me" "$((me + 1))"; c15_tree; postinstall_refuses "wrong owner of the parents"
  c15_make_scripts "$me" "$me"

  # The target volume is not "/".
  c15_tree
  c15_run postinstall x / /Volumes/none; c15_rc "postinstall with another volume" 1; c15_no_calls "postinstall with another volume"; c15_there "postinstall with another volume" "$C15PLIST"
  c15_run preinstall x / /Volumes/none; c15_rc "preinstall with another volume" 1; c15_no_calls "preinstall with another volume"
  c15_run postinstall x /; c15_rc "postinstall without a third argument" 1

  # Two sessions, a failing bootstrap in the first.
  c15_tree; STUB_BOOTSTRAP_FAIL=501; export STUB_BOOTSTRAP_FAIL
  c15_run postinstall x / /
  c15_rc "bootstrap fails in one session" 0
  c15_log_has "bootstrap fails in one session" "bootstrap gui/501"
  c15_log_has "bootstrap fails in one session" "bootstrap gui/502"
  c15_out_has "bootstrap fails in one session" "bootstrap in session 501 returned 5"
  c15_there "bootstrap fails in one session" "$C15PLIST"
  c15_reset

  # No session at all.
  c15_tree; STUB_GUI=; export STUB_GUI
  c15_run postinstall x / /; c15_rc "no signed-in user" 0; c15_log_not "no signed-in user" "bootstrap"; c15_there "no signed-in user" "$C15PLIST"
  c15_reset

  # bootout codes.
  c15_tree
  STUB_BOOTOUT_RC=36; export STUB_BOOTOUT_RC
  c15_run preinstall x / /; c15_rc "bootout code 36" 0
  if grep -q 'returned' "$C15OUT"; then fail "C15" "bootout code 36 is logged as a problem"; else pass "C15" "bootout code 36 is accepted quietly"; fi
  STUB_BOOTOUT_RC=3; export STUB_BOOTOUT_RC
  c15_run preinstall x / /; c15_rc "bootout code 3" 0
  STUB_BOOTOUT_RC=5; export STUB_BOOTOUT_RC
  c15_run preinstall x / /; c15_rc "bootout code 5" 0; c15_out_has "bootout code 5" "bootout in session 501 returned 5"
  c15_reset
  c15_run preinstall x / /; c15_rc "preinstall, good tree" 0
  c15_log_has "preinstall" "bootout gui/501/$LABEL"
  c15_log_has "preinstall" "bootout gui/502/$LABEL"

  # Processes. lsof says what a process runs; its name (ps) is never trusted.
  c15_tree
  printf 'p777\nu501\nn/bin/sh\n' >"$STUB_LSOF"
  printf '501 %s\n' "$C15PROG" >>"$STUB_PS"
  c15_run preinstall x / /; c15_rc "faked argv0" 0; c15_log_not "faked argv0 (ps shows the program, lsof shows another file)" "kill"
  c15_reset
  printf 'p778\nu501\nn%s\n' "$C15PROG" >"$STUB_LSOF"
  printf '501 ./wren\n' >>"$STUB_PS"
  c15_run preinstall x / /; c15_rc "real tray, comm ./wren" 0; c15_log_has "real tray whose comm is ./wren" "kill -TERM 778"
  c15_reset
  printf 'p779\nu504\nn%s\n' "$C15PROG" >"$STUB_LSOF"
  c15_run preinstall x / /; c15_rc "tray of a user without a session" 0
  c15_log_has "tray owner outside the sessions is booted out" "bootout gui/504/$LABEL"
  c15_log_has "tray owner outside the sessions" "kill -TERM 779"
  b=$(c15_line_of "bootout gui/504/$LABEL")
  k=$(c15_line_of "kill -TERM 779")
  if [ -n "$b" ] && [ -n "$k" ] && [ "$b" -lt "$k" ]; then pass "C15" "the bootout of 504 comes before the signal"; else fail "C15" "the bootout of 504 is not before the signal (lines '$b' and '$k')"; fi
  c15_reset
  STUB_BOOTOUT_KILLS=1; export STUB_BOOTOUT_KILLS
  printf 'p780\nu501\nn%s\n' "$C15PROG" >"$STUB_LSOF"
  c15_run preinstall x / /; c15_rc "launchd-owned tray" 0; c15_log_not "a tray that the bootout ended gets no signal" "kill"
  c15_reset
  printf 'p781\nu501\nn%s\n' "$C15PROG" >"$STUB_LSOF"
  c15_run preinstall x / /; c15_rc "a hand-started tray" 0; c15_log_has "a hand-started tray gets TERM" "kill -TERM 781"; c15_log_not "a tray that ended on TERM gets no KILL" "kill -KILL"
  c15_reset
  printf 'p1\nu0\nn%s\n' "$C15PROG" >"$STUB_LSOF"
  c15_run preinstall x / /; c15_rc "pid 1 listed" 0; c15_log_not "pid 1 is never signalled" "kill"
  c15_reset

  # A stray that ignores TERM and KILL.
  c15_tree
  STUB_KILL_IGNORE=1; export STUB_KILL_IGNORE
  printf 'p790\nu501\nn%s\n' "$C15PROG" >"$STUB_LSOF"
  c15_run preinstall x / /
  c15_rc "survivor, preinstall" 0
  c15_log_has "survivor" "kill -TERM 790"
  c15_log_has "survivor" "kill -KILL 790"
  c15_out_has "survivor" "process 790 still runs the program"
  c15_tree
  c15_run uninstall
  c15_rc "survivor, uninstall" 0
  c15_gone "survivor, uninstall" "$C15FS/apps/Wren.app"
  c15_gone "survivor, uninstall" "$C15PLIST"
  c15_reset

  # The slot of the app.
  c15_tree; sed 's|com.wrendns.wren|com.example.other|' "$C15FS/apps/Wren.app/Contents/Info.plist" >"$WORK/c15/info.new" && cp "$WORK/c15/info.new" "$C15FS/apps/Wren.app/Contents/Info.plist"
  c15_run preinstall x / /; c15_rc "foreign app" 1; c15_no_calls "foreign app"; c15_out_has "foreign app" "is not Wren"
  c15_tree; rm -f "$C15FS/apps/Wren.app/Contents/Info.plist"
  c15_run preinstall x / /; c15_rc "app without Info.plist" 1; c15_no_calls "app without Info.plist"
  c15_tree; rm -rf "$C15FS/apps/Wren.app"; mkdir -p "$C15FS/elsewhere"; ln -s "$C15FS/elsewhere" "$C15FS/apps/Wren.app"
  c15_run preinstall x / /; c15_rc "app is a link" 1; c15_no_calls "app is a link"
  c15_tree; rm -rf "$C15FS/apps/Wren.app"
  c15_run preinstall x / /; c15_rc "first install (no app)" 0

  # The uninstall.
  c15_tree
  c15_run uninstall; c15_rc "uninstall" 0
  c15_gone "uninstall" "$C15FS/apps/Wren.app"; c15_gone "uninstall" "$C15PLIST"
  c15_log_has "uninstall" "bootout gui/501/$LABEL"
  c15_log_has "uninstall" "pkgutil --forget $PKGID"
  c15_run uninstall; c15_rc "uninstall again" 0
  c15_tree; rm -rf "$C15FS/apps/Wren.app"; mkdir -p "$C15FS/victim"; echo keep >"$C15FS/victim/f"; ln -s "$C15FS/victim" "$C15FS/apps/Wren.app"
  c15_run uninstall; c15_rc "uninstall with a link as the app" 0
  c15_gone "uninstall with a link" "$C15FS/apps/Wren.app"; c15_there "uninstall with a link: the target of the link" "$C15FS/victim/f"
  c15_tree; STUB_UID=501; export STUB_UID
  c15_run uninstall; c15_rc "uninstall without root (C12b)" 77; c15_no_calls "uninstall without root"; c15_there "uninstall without root" "$C15FS/apps/Wren.app"; c15_there "uninstall without root" "$C15PLIST"
  c15_out_has "uninstall without root" "run this with sudo"
  c15_run uninstall --dry-run; c15_rc "uninstall --dry-run without root" 0
  c15_there "dry run" "$C15FS/apps/Wren.app"; c15_there "dry run" "$C15PLIST"
  c15_out_has "dry run" "remove $C15FS/apps/Wren.app"
  c15_out_has "dry run" "forget $PKGID"
  c15_out_has "dry run" "bootout gui/501/$LABEL"
  c15_reset
  c15_run uninstall --nope; c15_rc "unknown argument" 64
  c15_run uninstall --dry-run extra; c15_rc "two arguments" 64
  c15_there "unknown argument" "$C15FS/apps/Wren.app"
  c15_no_calls "unknown argument"
}

mode_content() {
  PKG=
  VERSION=
  PROGRAMS=
  PKG_SAME=
  PKG_NEXT=
  VERSION_NEXT=
  SIGNATURE=none
  TEAM_ID=
  PKG_UNSIGNED=
  while [ "$#" -gt 0 ]; do
    [ "$#" -ge 2 ] || usage
    case $1 in
      --signature) SIGNATURE=$2 ;;
      --team-id) TEAM_ID=$2 ;;
      --pkg-unsigned) PKG_UNSIGNED=$2 ;;
      --pkg) PKG=$2 ;;
      --version) VERSION=$2 ;;
      --programs) PROGRAMS=$2 ;;
      --pkg-same) PKG_SAME=$2 ;;
      --pkg-next) PKG_NEXT=$2 ;;
      --version-next) VERSION_NEXT=$2 ;;
      *) usage ;;
    esac
    shift 2
  done
  if ! { [ -n "$PKG" ] && [ -n "$VERSION" ] && [ -n "$PROGRAMS" ]; }; then usage; fi
  if [ -n "$PKG_NEXT" ] && [ -z "$VERSION_NEXT" ]; then usage; fi
  case $SIGNATURE in none | adhoc | developer-id) ;; *) usage ;; esac
  if [ "$SIGNATURE" = developer-id ] && [ -z "$TEAM_ID" ]; then usage; fi
  if [ -n "$PKG_UNSIGNED" ] && [ "$SIGNATURE" = none ]; then usage; fi
  if [ -n "$PKG_UNSIGNED" ] && [ ! -f "$PKG_UNSIGNED" ]; then echo "run-tests: no such package: $PKG_UNSIGNED" >&2; exit 64; fi
  [ "$(uname -s)" = Darwin ] || { echo "run-tests: content mode needs a Mac" >&2; exit 77; }
  # A real install is never near a test.
  if [ -e "$APP_PATH" ] || [ -L "$APP_PATH" ] || [ -e "$PLIST_PATH" ] || [ -L "$PLIST_PATH" ] || pkgutil --pkg-info "$PKGID" >/dev/null 2>&1; then
    echo "run-tests: Wren is installed on this Mac (app, launch agent or receipt): refused" >&2
    exit 77
  fi
  [ -f "$PKG" ] || { echo "run-tests: no such package: $PKG" >&2; exit 64; }
  [ -d "$PROGRAMS" ] || { echo "run-tests: no such programs folder: $PROGRAMS" >&2; exit 64; }
  PKG=$(cd "$(dirname "$PKG")" && pwd -P)/$(basename "$PKG")
  PROGRAMS=$(cd "$PROGRAMS" && pwd -P)
  SHORT=$(printf '%s' "$VERSION" | cut -d. -f1-3)
  make_work "${RUNNER_TEMP:-${TMPDIR:-/tmp}}" || { echo "run-tests: no work folder" >&2; exit 1; }
  X=$WORK/x
  c01
  c02 || { summary; return; }
  c03
  c04
  c05
  c06
  c07_greps
  c08
  c09
  c10
  c11
  c12
  c13
  c14
  c14b
  c20
  c21
  c15
  summary
}

# --- install mode ---

# Everything below really installs. It runs only on a disposable macOS test machine, as root.

TESTUSER=wrentest
IN_STATUS_TREE="/Library/Application Support/HomeXDR"

flag_set() { : >"$WORK/flag.$1"; }
flag_is() { [ -f "$WORK/flag.$1" ]; }

# The signed-in users: the ones with a loginwindow process and a gui domain.
gui_users() {
  ps -axww -o uid=,comm= | awk -v lw="$LW" '$1 ~ /^[0-9]+$/ { u = $1; sub(/^[ \t]*[0-9]+[ \t]+/, ""); if ($0 == lw && u > 0) print u }' | sort -un |
    while read -r gu; do
      if launchctl print "gui/$gu" >/dev/null 2>&1; then printf '%s\n' "$gu"; fi
    done
}

# "pid uid" of every process whose program file is the installed program.
tray_list() {
  lsof -nP -w -d txt -Fpun 2>/dev/null | awk -v p="$APP_PATH/Contents/MacOS/wren" '
    /^p/ { pid = substr($0, 2); uid = ""; seen = 0; next }
    /^u/ { uid = substr($0, 2); next }
    /^n/ { if (!seen) { seen = 1; if (substr($0, 2) == p) print pid, uid } }'
}

tray_pid_of() { tray_list | awk -v u="$1" '$2 == u { print $1 }' | head -n 1; }
tray_count_of() { tray_list | awk -v u="$1" '$2 == u { n++ } END { print n + 0 }'; }

# wait_for SECS COMMAND...: true as soon as the command succeeds.
wait_for() {
  wf_n=0
  wf_max=$1
  shift
  while [ "$wf_n" -lt "$wf_max" ]; do
    if "$@" >/dev/null 2>&1; then return 0; fi
    sleep 1
    wf_n=$((wf_n + 1))
  done
  "$@" >/dev/null 2>&1
}

tree_hash() { # PATH: a hash of every file and mode under a folder
  find "$1" -exec stat -f '%Lp %Su:%Sg %N' {} + 2>/dev/null | LC_ALL=C sort | shasum -a 256 | cut -d' ' -f1
  find "$1" -type f -exec shasum -a 256 {} + 2>/dev/null | LC_ALL=C sort | shasum -a 256 | cut -d' ' -f1
}

parent_state() { # the four folders the package must not change
  for ps_d in / /Applications /Library /Library/LaunchAgents; do
    stat -f '%N %Sp %Su:%Sg' "$ps_d"
    # Mode string, owner, group and ACL lines only: the link count, size and time change when a
    # file is added to the folder, which is no change of permission. Only ls -e shows the ACL;
    # the four names are fixed.
    # shellcheck disable=SC2012
    ls -lde "$ps_d" | awk 'NR == 1 { print $1, $3, $4; next } { print }'
  done
}

install_log_mark() { wc -l </var/log/install.log | tr -d ' '; }
install_log_since() { tail -n +"$(($1 + 1))" /var/log/install.log; }

do_install() { # PKG: sets IRC
  flag_set made_app
  flag_set made_plist
  flag_set made_receipt
  run_limited 300 installer -pkg "$1" -target / >"$WORK/installer.out" 2>&1
  IRC=$?
}

hash_of_installed() { shasum -a 256 "$APP_PATH/Contents/MacOS/wren" | cut -d' ' -f1; }
bundle_version_installed() { plutil -extract CFBundleVersion raw -o - "$APP_PATH/Contents/Info.plist" 2>/dev/null; }
receipt_version() { pkgutil --pkg-info "$PKGID" 2>/dev/null | sed -n 's/^version: //p'; }

# Each signed-in session has exactly one tray, and its pid is not in the list given.
one_tray_per_session() { # OLDPIDS
  otps_ok=0
  for otps_u in $GUI; do
    otps_n=$(tray_count_of "$otps_u")
    otps_p=$(tray_pid_of "$otps_u")
    [ "$otps_n" -eq 1 ] || { echo "session $otps_u has $otps_n trays"; otps_ok=1; }
    case " $1 " in *" $otps_p "*) echo "session $otps_u still has the old pid $otps_p"; otps_ok=1 ;; esac
  done
  return $otps_ok
}

all_trays_running() {
  for atr_u in $GUI; do
    [ "$(tray_count_of "$atr_u")" -eq 1 ] || return 1
  done
  return 0
}

install_cleanup() {
  trap '' INT TERM
  set +e
  if [ -n "${GUI:-}" ] && { flag_is made_plist || flag_is made_app; }; then
    for ic_u in $GUI; do launchctl bootout "gui/$ic_u/$LABEL" >/dev/null 2>&1; done
  fi
  if flag_is made_app || flag_is made_plist; then
    for ic_p in $(tray_list | awk '{ print $1 }'); do kill -TERM "$ic_p" 2>/dev/null; done
    sleep 2
    for ic_p in $(tray_list | awk '{ print $1 }'); do kill -KILL "$ic_p" 2>/dev/null; done
  fi
  if flag_is made_plist; then rm -f "$PLIST_PATH"; fi
  if flag_is made_app; then rm -rf "$APP_PATH"; fi
  if flag_is made_receipt; then pkgutil --forget "$PKGID" >/dev/null 2>&1; fi
  if flag_is made_decoy && [ -n "${DECOY:-}" ] && [ "$DECOY" = "/Users/$TESTUSER/Applications/Wren.app" ]; then rm -rf "$DECOY"; fi
  if flag_is made_status_tree; then rm -rf "$IN_STATUS_TREE"; fi
  if flag_is made_linkdir && [ -n "${LINKDIR:-}" ]; then rm -rf "$LINKDIR"; fi
  if flag_is made_user; then
    dscl . -delete "/Users/$TESTUSER" >/dev/null 2>&1
    rm -rf "/Users/$TESTUSER"
  fi
  cleanup_work
}

make_test_user() {
  flag_set made_user
  mtu_uid=600
  while dscl . -search /Users UniqueID "$mtu_uid" 2>/dev/null | grep -q UniqueID; do mtu_uid=$((mtu_uid + 1)); done
  dscl . -create "/Users/$TESTUSER" &&
    dscl . -create "/Users/$TESTUSER" UserShell /bin/zsh &&
    dscl . -create "/Users/$TESTUSER" RealName "Wren test user" &&
    dscl . -create "/Users/$TESTUSER" UniqueID "$mtu_uid" &&
    dscl . -create "/Users/$TESTUSER" PrimaryGroupID 20 &&
    dscl . -create "/Users/$TESTUSER" NFSHomeDirectory "/Users/$TESTUSER" &&
    dscl . -create "/Users/$TESTUSER" Password '*' &&
    createhomedir -c -u "$TESTUSER" >/dev/null 2>&1
  TESTUID=$mtu_uid
}

as_user() { # COMMAND...: as the test user, in a neutral folder
  (cd / && sudo -u "$TESTUSER" "$@")
}

mode_install() {
  # Root runs this: the system tools only, never the caller's PATH or shell start files.
  PATH=/usr/bin:/bin:/usr/sbin:/sbin
  LC_ALL=C
  export PATH LC_ALL
  unset ENV BASH_ENV CDPATH
  umask 022
  IFLAG=0
  PKG_A=
  PKG_A1=
  PKG_B=
  VER_A=
  VER_A1=
  VER_B=
  PROGRAMS=
  NO_GUI_OK=0
  WITH_STATUS=0
  STD_USER=0
  while [ "$#" -gt 0 ]; do
    case $1 in
      --i-am-on-a-test-machine) IFLAG=1; shift; continue ;;
      --no-gui-ok) NO_GUI_OK=1; shift; continue ;;
      --with-status-file) WITH_STATUS=1; shift; continue ;;
      --std-user) STD_USER=1; shift; continue ;;
    esac
    [ "$#" -ge 2 ] || usage
    case $1 in
      --pkg-a) PKG_A=$2 ;;
      --pkg-a1) PKG_A1=$2 ;;
      --pkg-b) PKG_B=$2 ;;
      --version-a) VER_A=$2 ;;
      --version-a1) VER_A1=$2 ;;
      --version-b) VER_B=$2 ;;
      --programs) PROGRAMS=$2 ;;
      *) usage ;;
    esac
    shift 2
  done
  if ! { [ -n "$PKG_A" ] && [ -n "$PKG_A1" ] && [ -n "$PKG_B" ] && [ -n "$VER_A" ] && [ -n "$VER_A1" ] && [ -n "$VER_B" ] && [ -n "$PROGRAMS" ]; }; then usage; fi

  # Guards. Each exits 77 with no change; no cleanup is armed yet.
  refuse() { echo "run-tests: install mode refused: $*" >&2; exit 77; }
  if ! { [ "$IFLAG" -eq 1 ] && [ "${WREN_TEST_MACHINE:-}" = yes ]; }; then refuse "needs --i-am-on-a-test-machine and WREN_TEST_MACHINE=yes"; fi
  if ! { [ "$(uname -s)" = Darwin ] && [ "$(id -u)" -eq 0 ]; }; then refuse "needs a Mac and root"; fi
  [ "$(stat -f '%u:%HT' /etc/wren-test-machine 2>/dev/null)" = "0:Regular File" ] || refuse "no root-owned regular file /etc/wren-test-machine"
  for g_p in "$APP_PATH" "$PLIST_PATH" "$IN_STATUS_TREE"; do
    if [ -e "$g_p" ] || [ -L "$g_p" ]; then refuse "$g_p exists"; fi
  done
  if pkgutil --pkg-info "$PKGID" >/dev/null 2>&1; then refuse "the receipt $PKGID exists"; fi
  if [ "$STD_USER" -eq 1 ] && dscl . -read "/Users/$TESTUSER" >/dev/null 2>&1; then refuse "the user $TESTUSER exists"; fi
  GUI=$(gui_users | tr '\n' ' ')
  if [ -z "$GUI" ] && [ "$NO_GUI_OK" -ne 1 ]; then refuse "no signed-in user (use --no-gui-ok)"; fi
  for g_f in "$PKG_A" "$PKG_A1" "$PKG_B"; do
    if ! { [ -f "$g_f" ] && [ -f "$(dirname "$g_f")/SHA256SUMS" ]; }; then refuse "no package or no SHA256SUMS next to it: $g_f"; fi
  done
  if ! { [ -f "$PROGRAMS/wren" ] && [ -f "$PROGRAMS/SHA256SUMS" ]; }; then refuse "no programs folder"; fi

  # The work folder. RUNNER_TEMP and TMPDIR are ignored.
  make_work /private/var/root || { echo "run-tests: no work folder" >&2; exit 1; }
  [ "$(stat -f '%u:%Lp' "$WORK")" = "0:700" ] || { echo "run-tests: the work folder is not 0:700" >&2; exit 1; }
  trap install_cleanup EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM

  # Copies, then the SHA-256 of each, before anything is expanded or installed.
  mkdir -p "$WORK/in"
  copy_pkg() { # TAG FILE: the copy is checked against the SHA256SUMS line of the original
    cp_name=$(basename "$2")
    cp_want=$(awk -v n="$cp_name" '$2 == n { print $1 }' "$(dirname "$2")/SHA256SUMS")
    mkdir -p "$WORK/in/$1"
    cp "$2" "$WORK/in/$1/$cp_name" || return 1
    cp_have=$(shasum -a 256 "$WORK/in/$1/$cp_name" | cut -d' ' -f1)
    if [ -z "$cp_want" ] || [ "$cp_want" != "$cp_have" ]; then
      echo "run-tests: SHA-256 of $cp_name does not match its SHA256SUMS" >&2
      return 1
    fi
    printf '%s\n' "$WORK/in/$1/$cp_name"
  }
  A=$(copy_pkg a "$PKG_A") && A1=$(copy_pkg a1 "$PKG_A1") && B=$(copy_pkg b "$PKG_B") || exit 1
  cp -R "$PROGRAMS" "$WORK/in/programs" || exit 1
  want_prog=$(awk '$2 == "wren" { print $1 }' "$WORK/in/programs/SHA256SUMS")
  [ "$(shasum -a 256 "$WORK/in/programs/wren" | cut -d' ' -f1)" = "$want_prog" ] || { echo "run-tests: SHA-256 of the program does not match" >&2; exit 1; }
  # The programs of A, A1 and B are the same file here; the hash of each package's program is read
  # from its own payload.
  for t_p in a:"$A" a1:"$A1" b:"$B"; do
    pkgutil --expand-full "${t_p#*:}" "$WORK/exp-${t_p%%:*}" || { echo "run-tests: cannot expand ${t_p%%:*}" >&2; exit 1; }
  done
  hash_a=$(shasum -a 256 "$WORK/exp-a/wren-component.pkg/Payload/Applications/Wren.app/Contents/MacOS/wren" | cut -d' ' -f1)
  hash_a1=$(shasum -a 256 "$WORK/exp-a1/wren-component.pkg/Payload/Applications/Wren.app/Contents/MacOS/wren" | cut -d' ' -f1)
  hash_b=$(shasum -a 256 "$WORK/exp-b/wren-component.pkg/Payload/Applications/Wren.app/Contents/MacOS/wren" | cut -d' ' -f1)
  EXP_A=$WORK/exp-a/wren-component.pkg

  # E0 evidence: the four folders before anything.
  parent_state >"$WORK/parents.before"

  # --- I01 ---
  do_install "$A"
  if [ "$IRC" -eq 0 ]; then pass "I01" "installer -pkg A rc 0"; else fail "I01" "installer rc $IRC: $(tail -n 5 "$WORK/installer.out" | tr '\n' ' ')"; summary; return; fi
  no_comments "$MAC/test/expected-files.txt" >"$WORK/want-files.txt"
  i01_bad=
  while read -r i_mode i_owner i_path; do
    case $i_path in ./Applications/Wren.app*|./Library/LaunchAgents/com.wrendns.wren.plist) ;; *) continue ;; esac
    i_real=${i_path#.}
    i_got=$(stat -f '%Lp %Su:%Sg' "$i_real" 2>/dev/null) || i_got=missing
    [ "$i_got" = "$i_mode $i_owner" ] || i01_bad="$i01_bad $i_real($i_got)"
  done <"$WORK/want-files.txt"
  if [ -z "$i01_bad" ]; then pass "I01" "files, modes and owners equal the manifest"; else fail "I01" "differences:$i01_bad"; fi
  eq I01 "the installed program hash" "$hash_a" "$(hash_of_installed)"
  if pkgutil --pkg-info "$PKGID" >/dev/null 2>&1; then pass "I01" "the receipt is there"; else fail "I01" "no receipt"; fi
  if pkgutil --files "$PKGID" | grep -qx 'Applications/Wren.app/Contents/MacOS/wren'; then pass "I01" "the receipt lists the program"; else fail "I01" "the receipt does not list the program"; fi
  parent_state >"$WORK/parents.after"
  if diff "$WORK/parents.before" "$WORK/parents.after" >"$WORK/parents.diff"; then
    pass "I01" "stat and ACL of /, /Applications, /Library and /Library/LaunchAgents are unchanged"
  else
    fail "I01" "a parent folder changed: $(tr '\n' ' ' <"$WORK/parents.diff")"
  fi

  # --- I02 (V28) ---
  for u in $GUI; do
    wait_for 30 sh -c "launchctl print gui/$u/$LABEL 2>/dev/null | grep -q 'state = running'"
    launchctl print "gui/$u/$LABEL" >"$WORK/print.$u" 2>&1
    pr=$?
    if [ "$pr" -eq 0 ] && grep -q 'state = running' "$WORK/print.$u"; then pass "I02" "session $u: loaded and running"; else fail "I02" "session $u: not running (rc $pr)"; fi
    if grep -q "path = $PLIST_PATH" "$WORK/print.$u"; then pass "I02" "session $u: loaded from the system plist"; else fail "I02" "session $u: not loaded from $PLIST_PATH"; fi
    if grep -qF "$APP_PATH/Contents/MacOS/wren" "$WORK/print.$u"; then pass "I02" "session $u: the program is the installed one"; else fail "I02" "session $u: another program"; fi
    eq I02 "trays of session $u" 1 "$(tray_count_of "$u")"
  done

  # --- I03 ---
  if [ "$WITH_STATUS" -eq 1 ] && [ -n "$GUI" ]; then
    flag_set made_status_tree
    mkdir -p "$IN_STATUS_TREE/public" && chmod 755 "$IN_STATUS_TREE" "$IN_STATUS_TREE/public"
    now=$(date -u +%Y-%m-%dT%H:%M:%SZ)
    printf '{"schema":1,"product":"WrenXDR","written_at":"%s","agent":"running","notice":{"text_id":"monitored-1","contact_line":"Questions? Ask the owner.","explain_url":"https://xdr.example.test/notice"},"panel":"live","when_hidden":"notify_and_report","admin_can":[{"id":"file.get","text":"Fetch a named file from this computer"}],"recording":[{"id":"process","text":"Programs that are started, with their command line","state":"running"},{"id":"dns","text":"Names of websites and services this computer looks up","state":"running"}],"last_contact":"%s","network":{"cut_off":false}}' "$now" "$now" >"$IN_STATUS_TREE/public/notice.json"
    chmod 644 "$IN_STATUS_TREE/public/notice.json"
    for u in $GUI; do
      uh=$(dscl . -read "/Users/$(id -nu "$u")" NFSHomeDirectory | awk '{ print $2 }')
      pf="$uh/Library/Application Support/Wren/xdr-presence.json"
      if wait_for 30 test -f "$pf" && [ "$(($(date +%s) - $(stat -f %m "$pf")))" -le 30 ]; then pass "I03" "session $u: a fresh presence file"; else fail "I03" "session $u: no fresh presence file at $pf"; fi
    done
    rm -rf "$IN_STATUS_TREE"
    rm -f "$WORK/flag.made_status_tree"
  else
    skip "I03" "needs --with-status-file and a signed-in user"
  fi

  # --- I04 (V17) ---
  for u in $GUI; do
    p=$(tray_pid_of "$u")
    [ -n "$p" ] || { fail "I04" "session $u: no tray to stop"; continue; }
    kill -TERM "$p"
    wait_for 30 sh -c "[ -n \"\$(lsof -nP -w -d txt -Fpun | awk -v p='$APP_PATH/Contents/MacOS/wren' '/^p/{pid=substr(\$0,2)} /^n/{if(substr(\$0,2)==p && pid!=$p)print pid}')\" ]"
    q=$(tray_pid_of "$u")
    if [ -n "$q" ] && [ "$q" != "$p" ]; then pass "I04" "session $u: a new tray after SIGTERM ($p -> $q)"; else fail "I04" "session $u: no new tray after SIGTERM"; continue; fi
    kill -KILL "$q"
    wait_for 30 sh -c "[ \"\$(lsof -nP -w -d txt -Fpun | awk -v p='$APP_PATH/Contents/MacOS/wren' '/^p/{pid=substr(\$0,2)} /^n/{if(substr(\$0,2)==p && pid!=$q)n++} END{print n+0}')\" -ge 1 ]"
    r=$(tray_pid_of "$u")
    if [ -n "$r" ] && [ "$r" != "$q" ]; then pass "I04" "session $u: a new tray after kill -9 ($q -> $r)"; else fail "I04" "session $u: no new tray after kill -9"; fi
  done

  # --- I05 ---
  for u in $GUI; do
    p=$(tray_pid_of "$u")
    launchctl bootout "gui/$u/$LABEL" >/dev/null 2>&1
    wait_for 10 sh -c "! kill -0 $p 2>/dev/null"
    if kill -0 "$p" 2>/dev/null; then fail "I05" "session $u: the tray did not end within 10 s"; else pass "I05" "session $u: bootout ended the tray"; fi
    sleep 30
    if [ "$(tray_count_of "$u")" -eq 0 ]; then pass "I05" "session $u: no new tray within 30 s"; else fail "I05" "session $u: a tray started again"; fi
    launchctl bootstrap "gui/$u" "$PLIST_PATH" >/dev/null 2>&1
  done
  wait_for 30 all_trays_running

  # --- I06: upgrades ---
  upgrade() { # NAME PKG HASH VERSION
    ug_old=$(tray_list | awk '{ print $1 }' | tr '\n' ' ')
    ug_mark=$(install_log_mark)
    do_install "$2"
    if [ "$IRC" -eq 0 ]; then pass "I06" "$1: installer rc 0"; else fail "I06" "$1: installer rc $IRC: $(tail -n 3 "$WORK/installer.out" | tr '\n' ' ')"; fi
    if install_log_since "$ug_mark" | grep -qi 'preinstall'; then pass "I06" "$1: install.log shows the preinstall"; else fail "I06" "$1: no preinstall line in install.log"; fi
    for ug_p in $ug_old; do kill -0 "$ug_p" 2>/dev/null && fail "I06" "$1: old pid $ug_p is still alive"; done
    wait_for 30 all_trays_running
    if ug_msg=$(one_tray_per_session "$ug_old"); then pass "I06" "$1: one new tray per session"; else fail "I06" "$1: $ug_msg"; fi
    eq I06 "$1: the installed program hash" "$3" "$(hash_of_installed)"
    eq I06 "$1: receipt version" "$4" "$(receipt_version)"
    eq I06 "$1: CFBundleVersion" "$4" "$(bundle_version_installed)"
  }
  upgrade "A to A1" "$A1" "$hash_a1" "$VER_A1"
  upgrade "A1 to A" "$A" "$hash_a" "$VER_A"
  upgrade "A to B" "$B" "$hash_b" "$VER_B"
  upgrade "B to A (rollback, design 7.4)" "$A" "$hash_a" "$VER_A"

  # --- I07: strays ---
  if [ -n "$GUI" ]; then
    LINKDIR=$(mktemp -d /private/tmp/wren-link.XXXXXX) && flag_set made_linkdir
    chmod 755 "$LINKDIR"
    ln -s "$APP_PATH/Contents/MacOS/wren" "$LINKDIR/wren"
    for u in $(echo "$GUI" | awk '{ print $1 }'); do
      uname_=$(id -nu "$u")
      for how in absolute relative link; do
        launchctl bootout "gui/$u/$LABEL" >/dev/null 2>&1
        wait_for 10 sh -c "[ \"\$(lsof -nP -w -d txt -Fpun | grep -c .)\" -ge 0 ] && [ -z \"\$(lsof -nP -w -d txt -Fpun | awk -v p='$APP_PATH/Contents/MacOS/wren' '/^n/{if(substr(\$0,2)==p)print}')\" ]"
        case $how in
          absolute) launchctl asuser "$u" sudo -u "$uname_" "$APP_PATH/Contents/MacOS/wren" --tray >/dev/null 2>&1 & ;;
          relative) (cd "$APP_PATH/Contents/MacOS" && launchctl asuser "$u" sudo -u "$uname_" ./wren --tray >/dev/null 2>&1 &) ;;
          link) launchctl asuser "$u" sudo -u "$uname_" "$LINKDIR/wren" --tray >/dev/null 2>&1 & ;;
        esac
        wait_for 20 sh -c "[ -n \"\$(lsof -nP -w -d txt -Fpun | awk -v p='$APP_PATH/Contents/MacOS/wren' '/^n/{if(substr(\$0,2)==p)print}')\" ]"
        stray=$(tray_pid_of "$u")
        if [ -n "$stray" ]; then pass "I07" "session $u ($how): a hand-started tray runs (pid $stray)"; else fail "I07" "session $u ($how): the stray did not start"; continue; fi
        if [ "$how" = absolute ] || [ "$how" = link ]; then target_pkg=$A1; else target_pkg=$A; fi
        do_install "$target_pkg"
        [ "$IRC" -eq 0 ] || fail "I07" "session $u ($how): installer rc $IRC"
        if kill -0 "$stray" 2>/dev/null; then fail "I07" "session $u ($how): the stray $stray is still alive"; else pass "I07" "session $u ($how): the stray is gone"; fi
        wait_for 30 all_trays_running
        eq I07 "session $u ($how): trays" 1 "$(tray_count_of "$u")"
      done
    done
    do_install "$A"
  else
    skip "I07" "no signed-in user"
  fi

  # --- I08: refusals of the postinstall ---
  i08_case() { # NAME COMMAND...
    i08_name=$1
    shift
    for u in $GUI; do launchctl bootout "gui/$u/$LABEL" >/dev/null 2>&1; done
    wait_for 10 sh -c "[ -z \"\$(lsof -nP -w -d txt -Fpun | awk -v p='$APP_PATH/Contents/MacOS/wren' '/^n/{if(substr(\$0,2)==p)print}')\" ]"
    "$@"
    run_limited 120 sh "$EXP_A/Scripts/postinstall" x / / >"$WORK/post.out" 2>&1
    i08_rc=$?
    if [ "$i08_rc" -eq 1 ]; then pass "I08" "$i08_name: postinstall exits 1"; else fail "I08" "$i08_name: postinstall exit $i08_rc"; fi
    if [ ! -e "$PLIST_PATH" ]; then pass "I08" "$i08_name: the plist is removed"; else fail "I08" "$i08_name: the plist is still there"; fi
    i08_jobs=0
    for u in $GUI; do launchctl print "gui/$u/$LABEL" >/dev/null 2>&1 && i08_jobs=$((i08_jobs + 1)); done
    if [ "$i08_jobs" -eq 0 ]; then pass "I08" "$i08_name: no job is loaded"; else fail "I08" "$i08_name: $i08_jobs job(s) loaded"; fi
    do_install "$A"
  }
  i08_gw() { chmod g+w "$APP_PATH/Contents/MacOS/wren"; }
  i08_link() { rm -f "$APP_PATH/Contents/MacOS/wren"; ln -s /bin/sh "$APP_PATH/Contents/MacOS/wren"; }
  i08_acl() { chmod +a "everyone allow write" "$APP_PATH/Contents/MacOS/wren"; }
  i08_case "program writable by group" i08_gw
  i08_case "program replaced by a link" i08_link
  i08_case "write ACL on the program" i08_acl

  # --- I09 (V42) and I11 need the standard user ---
  if [ "$STD_USER" -eq 1 ]; then
    make_test_user || fail "I09" "cannot make the test user"
    DECOY=/Users/$TESTUSER/Applications/Wren.app
    flag_set made_decoy
    mkdir -p "/Users/$TESTUSER/Applications"
    cp -R "$EXP_A/Payload/Applications/Wren.app" "$DECOY"
    echo marker >"$DECOY/Contents/marker.txt"
    chown -R "$TESTUSER" "/Users/$TESTUSER/Applications"
    LSREG=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
    register_decoy() { launchctl asuser "$TESTUID" sudo -u "$TESTUSER" "$LSREG" -f "$DECOY" >/dev/null 2>&1; }
    register_decoy || note "I09" "lsregister as the test user failed; the decoy may not be registered"
    decoy_hash=$(tree_hash "$DECOY")
    i09_case() { # NAME PKG
      rm -rf "$APP_PATH"
      do_install "$2"
      [ "$IRC" -eq 0 ] || fail "I09" "$1: installer rc $IRC"
      if [ "$(tree_hash "$DECOY")" = "$decoy_hash" ]; then pass "I09" "$1: the decoy is unchanged"; else fail "I09" "$1: the decoy changed"; fi
      if [ "$(hash_of_installed)" = "$hash_b" ]; then pass "I09" "$1: /Applications/Wren.app is B"; else fail "I09" "$1: /Applications/Wren.app is not B"; fi
    }
    do_install "$A"
    i09_case "(a) app removed, receipt kept, then B" "$B"
    # (b) no receipt, no app, decoy registered, install A
    pkgutil --forget "$PKGID" >/dev/null 2>&1
    rm -rf "$APP_PATH"
    for u in $GUI; do launchctl bootout "gui/$u/$LABEL" >/dev/null 2>&1; done
    register_decoy
    do_install "$A"
    [ "$IRC" -eq 0 ] || fail "I09" "(b): installer rc $IRC"
    if [ "$(tree_hash "$DECOY")" = "$decoy_hash" ]; then pass "I09" "(b) no receipt: the decoy is unchanged"; else fail "I09" "(b) no receipt: the decoy changed"; fi
    if [ "$(hash_of_installed)" = "$hash_a" ]; then pass "I09" "(b) /Applications/Wren.app is A"; else fail "I09" "(b) /Applications/Wren.app is not A"; fi
    # (c) negative control: a relocatable copy of A must write into the decoy
    rm -rf "$WORK/rel" "$WORK/rel.pkg"
    pkgutil --expand "$A" "$WORK/rel" >/dev/null 2>&1
    pkgutil --expand "$WORK/rel/wren-component.pkg" "$WORK/relc" >/dev/null 2>&1 || cp -R "$WORK/rel/wren-component.pkg" "$WORK/relc"
    sed -e 's/relocatable="false"/relocatable="true"/' -e 's|<relocate/>|<relocate><bundle id="com.wrendns.wren"/></relocate>|' "$WORK/relc/PackageInfo" >"$WORK/relc/PackageInfo.new" && mv "$WORK/relc/PackageInfo.new" "$WORK/relc/PackageInfo"
    pkgutil --flatten "$WORK/relc" "$WORK/rel.pkg" >/dev/null 2>&1
    rm -rf "$APP_PATH"
    register_decoy
    do_install "$WORK/rel.pkg"
    if [ "$(tree_hash "$DECOY")" != "$decoy_hash" ]; then
      pass "I09" "(c) negative control: a relocatable package does write into the decoy"
    else
      note "I09" "(c) the negative control did not write into the decoy: I09 (a) and (b) are inconclusive"
    fi
    rm -rf "$DECOY/Contents/marker.txt"
    cp -R "$EXP_A/Payload/Applications/Wren.app/." "$DECOY/" 2>/dev/null
    echo marker >"$DECOY/Contents/marker.txt"
    chown -R "$TESTUSER" "$DECOY"
    rm -rf "$APP_PATH"
    do_install "$A"
  else
    skip "I09" "needs --std-user"
  fi

  # --- I10 ---
  if [ -n "$GUI" ]; then
    u=$(echo "$GUI" | awk '{ print $1 }')
    wait_for 30 all_trays_running
    p=$(tray_pid_of "$u")
    run_limited 60 sh "$EXP_A/Scripts/preinstall" x / /Volumes/none >"$WORK/pre.out" 2>&1
    if [ $? -eq 1 ]; then pass "I10" "preinstall with another volume exits 1"; else fail "I10" "preinstall with another volume did not exit 1"; fi
    if [ "$(tray_pid_of "$u")" = "$p" ]; then pass "I10" "the running tray is unchanged"; else fail "I10" "the running tray changed"; fi
  else
    skip "I10" "no signed-in user"
  fi

  # --- I11 (V29) ---
  if [ "$STD_USER" -eq 1 ]; then
    before=$(tree_hash "$APP_PATH")
    pl_before=$(stat -f '%Lp %Su %z' "$PLIST_PATH")
    # Names that do not exist yet, so a failed refusal never touches a file of the machine.
    i11_moved=$APP_PATH.wren-test-moved.$$
    i11_new=/Library/LaunchAgents/wren-test-new.$$.plist
    if [ -e "$i11_moved" ] || [ -L "$i11_moved" ] || [ -e "$i11_new" ] || [ -L "$i11_new" ]; then
      fail "I11" "a scratch name of the test exists already; the write attempts were not run"
    else
      as_user rm -rf "$APP_PATH" 2>/dev/null
      as_user mv "$APP_PATH" "$i11_moved" 2>/dev/null
      if [ -e "$i11_moved" ] || [ -L "$i11_moved" ]; then
        fail "I11" "the standard user could move the app"
        [ -e "$APP_PATH" ] || mv "$i11_moved" "$APP_PATH"
      else
        pass "I11" "the standard user cannot move the app"
      fi
      as_user rm -f "$PLIST_PATH" 2>/dev/null
      as_user touch "$APP_PATH/Contents/new" 2>/dev/null
      as_user touch "$i11_new" 2>/dev/null
      if [ "$(tree_hash "$APP_PATH")" = "$before" ]; then pass "I11" "the bundle is unchanged after rm, mv and a write"; else fail "I11" "the bundle changed"; fi
      if [ "$(stat -f '%Lp %Su %z' "$PLIST_PATH" 2>/dev/null)" = "$pl_before" ]; then pass "I11" "the plist is unchanged"; else fail "I11" "the plist changed or is gone"; fi
      if [ ! -e "$i11_new" ]; then pass "I11" "no file could be made in /Library/LaunchAgents"; else fail "I11" "a file was made in /Library/LaunchAgents"; rm -f "$i11_new"; fi
    fi
    as_user "$APP_PATH/Contents/Resources/uninstall" >/dev/null 2>&1
    if [ $? -eq 77 ]; then pass "I11" "the uninstall as the standard user exits 77"; else fail "I11" "the uninstall as the standard user did not exit 77"; fi
    if [ "$(tree_hash "$APP_PATH")" = "$before" ]; then pass "I11" "the bundle is unchanged after the uninstall attempt"; else fail "I11" "the bundle changed after the uninstall attempt"; fi
    note "I11" "in their own account a standard user can bootout, disable, or add a same-label plist in ~/Library/LaunchAgents; each leaves the presence file stale (design 11.4 item 3). Not tried here."
  else
    skip "I11" "needs --std-user"
  fi

  # --- I12 (V73) ---
  pkgutil --forget "$PKGID" >/dev/null 2>&1
  if [ -x "$APP_PATH/Contents/MacOS/wren" ] && [ -f "$PLIST_PATH" ]; then pass "I12" "pkgutil --forget alone leaves every file"; else fail "I12" "pkgutil --forget removed a file"; fi
  do_install "$A"
  if [ "$IRC" -eq 0 ]; then pass "I12" "reinstall after forget"; else fail "I12" "reinstall after forget: rc $IRC"; fi

  # --- I13: the uninstall ---
  if run_limited 120 "$APP_PATH/Contents/Resources/uninstall" >"$WORK/un.out" 2>&1; then pass "I13" "uninstall as root exits 0"; else fail "I13" "uninstall as root failed: $(tail -n 3 "$WORK/un.out" | tr '\n' ' ')"; fi
  i13_jobs=0
  for u in $GUI; do launchctl print "gui/$u/$LABEL" >/dev/null 2>&1 && i13_jobs=$((i13_jobs + 1)); done
  if [ "$i13_jobs" -eq 0 ]; then pass "I13" "no job is loaded"; else fail "I13" "$i13_jobs job(s) still loaded"; fi
  if [ -z "$(tray_list)" ]; then pass "I13" "no process runs the program"; else fail "I13" "a process still runs the program"; fi
  if [ ! -e "$APP_PATH" ] && [ ! -e "$PLIST_PATH" ]; then pass "I13" "no file is left"; else fail "I13" "a file is left"; fi
  if pkgutil --pkg-info "$PKGID" >/dev/null 2>&1; then fail "I13" "the receipt is still there"; else pass "I13" "no receipt"; fi
  if run_limited 120 sh "$EXP_A/Payload/Applications/Wren.app/Contents/Resources/uninstall" >"$WORK/un2.out" 2>&1; then pass "I13" "a second run exits 0"; else fail "I13" "a second run failed"; fi
  note "I13" "per-user folders stay: $(find /Users -maxdepth 4 -type d -name Wren -path '*/Library/Application Support/*' 2>/dev/null | tr '\n' ' ')"
  note "I13" "sfltool dumpbtm entries for the label: $(sfltool dumpbtm 2>/dev/null | grep -c "$LABEL")"
  for u in $GUI; do note "I13" "launchctl print-disabled gui/$u: $(launchctl print-disabled "gui/$u" 2>/dev/null | grep "$LABEL" | tr '\n' ' ')"; done
  i13_left=$(pkgutil --pkgs | grep -c "$PKGID")
  if [ "$i13_left" -eq 0 ]; then pass "I13" "leftover scan: no receipt in pkgutil --pkgs"; else fail "I13" "leftover scan: receipt listed"; fi

  # --- I14: a foreign app ---
  mkdir -p "$APP_PATH/Contents"
  flag_set made_app
  printf '<?xml version="1.0" encoding="UTF-8"?>\n<plist version="1.0"><dict><key>CFBundleIdentifier</key><string>com.example.other</string></dict></plist>\n' >"$APP_PATH/Contents/Info.plist"
  foreign_before=$(tree_hash "$APP_PATH")
  do_install "$A"
  if [ "$IRC" -ne 0 ]; then pass "I14" "the install fails over a foreign app"; else fail "I14" "the install did not fail over a foreign app"; fi
  if [ ! -e "$PLIST_PATH" ]; then pass "I14" "no plist was written"; else fail "I14" "a plist was written"; fi
  if [ "$(tree_hash "$APP_PATH")" = "$foreign_before" ]; then pass "I14" "the foreign app is unchanged"; else fail "I14" "the foreign app changed"; fi
  rm -rf "$APP_PATH"

  # --- I15: no signed-in user ---
  if [ -z "$GUI" ] && [ "$NO_GUI_OK" -eq 1 ]; then
    i15_mark=$(install_log_mark)
    do_install "$A"
    if [ "$IRC" -eq 0 ]; then pass "I15" "install with no signed-in user: rc 0"; else fail "I15" "install rc $IRC"; fi
    if [ -f "$PLIST_PATH" ]; then pass "I15" "the plist is there"; else fail "I15" "no plist"; fi
    if install_log_since "$i15_mark" | grep -q 'wren: bootstrap'; then fail "I15" "postinstall tried a bootstrap"; else pass "I15" "postinstall logged no bootstrap"; fi
  else
    skip "I15" "needs a machine with no signed-in user and --no-gui-ok"
  fi
  summary
}

# --- main ---

[ "$#" -ge 1 ] || usage
MODE=$1
shift
case $MODE in
  scripts | content)
    if [ "$(id -u)" -eq 0 ]; then
      echo "run-tests: $MODE mode must not run as root" >&2
      exit 77
    fi
    ;;
esac
case $MODE in
  scripts) mode_scripts "$@" ;;
  content) mode_content "$@" ;;
  install) mode_install "$@" ;;
  *) usage ;;
esac
