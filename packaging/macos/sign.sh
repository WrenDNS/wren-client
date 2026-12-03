#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# The attended signing step of the macOS package (design 7.2, 8.1, 8.2, 8.3, 8.5, 8.6; build step 11).
# It runs on a Mac only, by a person at the Mac, with the Developer ID identities on a hardware
# token (PIV smart card, keys not exportable). It never runs a compiler, a build script or anything
# from the build account's tree: it reads only the artefact (the unsigned package that build.sh
# wrote) and the hash lists.
#
#   sign.sh adhoc        --pkg F --version V [--ci-sums F]
#   sign.sh developer-id --pkg F --version V --ci-sums F [--plan-only]
#   sign.sh notarize     --pkg F --version V [--submission-id UUID]
#   sign.sh verify       --pkg F --version V [--ci-sums F] (--adhoc | --developer-id)
#
#   --pkg          adhoc, developer-id: the UNSIGNED package of build.sh (wren-V.unsigned.pkg), with its
#                  SHA256SUMS in the same folder. notarize: the wren-V.not-notarised.pkg that
#                  developer-id left behind. verify: the package to check.
#   --version      the same rule as build.sh (checked first). It must equal the package's versions.
#   --ci-sums      the program hash list of CI (programs-SHA256SUMS.txt). The wren program in the
#                  package must match its wren line (design 8.3: sign only when the bytes equal
#                  CI's). developer-id requires it, and it must not be a file of the --pkg folder.
#                  The build's own programs-SHA256SUMS.txt beside --pkg is read as well and must agree.
#   --plan-only    every local check, the ad-hoc rehearsal and the summary, then exit 0. No notary
#                  call, no token.
#
# Environment (all read at run time; only WREN_SIGN_OUT and WREN_NOTARY_TIMEOUT have defaults; no
# identity, Team ID, key path, key ID or issuer has one):
#   WREN_SIGN_OUT                   output folder, empty or missing. Default <repo>/dist/macos-signed.
#   WREN_SIGN_APP_IDENTITY          developer-id: "Developer ID Application: <NAME> (<TEAM_ID>)", or 40
#                                   hex digits (a SHA-1: not proved, the exact name is the default).
#   WREN_SIGN_INSTALLER_IDENTITY    developer-id: the same with "Developer ID Installer: ".
#   WREN_SIGN_TEAM_ID               developer-id, notarize, verify --developer-id: 10 capitals or digits.
#   WREN_SIGN_APP_CERT_SHA256       optional: 64 hex digits, the SHA-256 of the app certificate (pin).
#   WREN_SIGN_INSTALLER_CERT_SHA256 optional: the same for the installer certificate.
#   WREN_NOTARY_KEY                 developer-id, notarize: path of the App Store Connect API key (*.p8).
#                                   The script never opens, copies, hashes or prints it.
#   WREN_NOTARY_KEY_ID              the key ID.
#   WREN_NOTARY_ISSUER              the issuer ID (a UUID).
#   WREN_NOTARY_TIMEOUT             default 2h, for "notarytool wait --timeout".
#
# Exit codes: 0 done; 1 a tool or a check failed after signing started (the message names the
# step); 2 the person did not answer "yes"; 64 usage, bad input or a failed precondition (nothing
# has been signed).
#
# Order: the app is signed with one codesign call (the bundle signature is the signature of its main
# program: one CMS signature per architecture), the package is built from the SIGNED files through
# lib-pkg.sh (the same code as build.sh), the package is signed with productsign, notarised, stapled
# and checked. The ad-hoc mode is the same path with the identity "-": no token, no notary, and the
# result is not a release.

set -euo pipefail

# --- constants ---
ROOT=$(cd "$(dirname "$0")/../.." && pwd -P)
CODESIGN=/usr/bin/codesign
PRODUCTSIGN=/usr/bin/productsign
PKGBUILD=/usr/bin/pkgbuild
PRODUCTBUILD=/usr/bin/productbuild
PKGUTIL=/usr/sbin/pkgutil
CHECKSIG=/usr/sbin/pkgutil
SPCTL=/usr/sbin/spctl
SECURITY=/usr/bin/security
XCRUN=/usr/bin/xcrun
TTY=/dev/tty
# The public "Developer ID Certification Authority" intermediate (OU G2, expires 2031-09-17).
G2_SHA256=F16CD3C54C7F83CEA4BF1A3E6A0819C8AAA8E4A1528FD144715F350643D2DF3A
# --- end constants ---

XATTR=xattr
MAC=$ROOT/packaging/macos
THIS=${BASH_SOURCE[0]}
# The helper files lib.sh and lib-pkg.sh are sourced after the ownership check of P0 (below), never before.

BUNDLE_ID=com.wrendns.wren
STEP=P0
WORK=

usage() {
  cat >&2 <<'EOF'
usage: sign.sh adhoc        --pkg F --version V [--ci-sums F]
       sign.sh developer-id --pkg F --version V --ci-sums F [--plan-only]
       sign.sh notarize     --pkg F --version V [--submission-id UUID]
       sign.sh verify       --pkg F --version V [--ci-sums F] (--adhoc | --developer-id)
EOF
  exit 64
}

# A failed precondition: nothing has been signed.
die() {
  echo "wren-sign: $*" >&2
  exit 64
}

# A failure after the run started.
fail() {
  echo "wren-sign: step $STEP failed: $*" >&2
  exit 1
}

step() {
  STEP=$1
  echo "wren-sign: step $1: $2"
}

# capture CMD...: runs a tool that reports through its exit status. The output (both streams) is in
# OUTTXT and the status in RC. Never "tool | grep -q": grep's early exit plus pipefail fails at random.
RC=0
OUTTXT=
capture() {
  RC=0
  OUTTXT=$("$@" 2>&1) || RC=$?
}

# has TEXT PATTERN(glob): true when the text holds the pattern.
has() {
  case $1 in
    *$2*) return 0 ;;
    *) return 1 ;;
  esac
}

xml_attr() { # FILE OPENING ATTRIBUTE
  grep -o "$2[^>]*>" "$1" | sed -n "1s/.* $3=\"\\([^\"]*\\)\".*/\\1/p"
}

# has_re TEXT ERE: true when a line of the text matches (a here-string, never a pipe into grep -q).
has_re() {
  grep -Eq -e "$2" <<<"$1"
}

hex_lower() { printf '%s' "$1" | tr 'A-F' 'a-f'; }

# --------------------------------------------------------------------------------------------
# P0: arguments and environment. Everything here is checked before the Darwin check, so that the
# refusals can be tested on Linux. Nothing is created.
# --------------------------------------------------------------------------------------------

[ "$#" -ge 1 ] || usage
MODE=$1
shift
case $MODE in
  adhoc | developer-id | notarize | verify) ;;
  *) usage ;;
esac

PKG=
VERSION=
CI_SUMS=
PLAN_ONLY=0
SUBMISSION_ID=
VKIND=
while [ "$#" -gt 0 ]; do
  case $1 in
    --pkg | --version | --ci-sums | --submission-id)
      [ "$#" -ge 2 ] || die "$1 needs a value"
      case $1 in
        --pkg) PKG=$2 ;;
        --version) VERSION=$2 ;;
        --ci-sums) CI_SUMS=$2 ;;
        --submission-id) SUBMISSION_ID=$2 ;;
      esac
      shift 2
      ;;
    --plan-only)
      [ "$MODE" = developer-id ] || die "--plan-only belongs to developer-id"
      PLAN_ONLY=1
      shift
      ;;
    --adhoc | --developer-id)
      [ "$MODE" = verify ] || die "$1 belongs to verify"
      [ -z "$VKIND" ] || die "give one of --adhoc and --developer-id"
      VKIND=${1#--}
      shift
      ;;
    *) die "unknown argument: $1" ;;
  esac
done
if [ "$MODE" != notarize ] && [ -n "$SUBMISSION_ID" ]; then die "--submission-id belongs to notarize"; fi

PART='(0|[1-9][0-9]{0,8})'
VERSION_RE="^$PART\\.$PART\\.$PART(\\.$PART)?\$"
[[ "$VERSION" =~ $VERSION_RE ]] || die "bad version"
SHORT=$(printf '%s' "$VERSION" | cut -d. -f1-3)
[ -n "$PKG" ] || die "missing --pkg"
if [ "$MODE" = verify ] && [ -z "$VKIND" ]; then die "verify needs --adhoc or --developer-id"; fi

# What the run signs with: ad-hoc, or the identities.
KIND=$MODE
if [ "$MODE" = verify ]; then KIND=$VKIND; fi
if [ "$MODE" = notarize ]; then KIND=developer-id; fi

UUID_RE='^[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$'
if [ -n "$SUBMISSION_ID" ]; then [[ "$SUBMISSION_ID" =~ $UUID_RE ]] || die "the submission ID is not a UUID"; fi

# Lexical absolute path (the folder may not exist yet).
abs_path() {
  case $1 in
    /*) printf '%s\n' "$1" ;;
    *) printf '%s/%s\n' "$PWD" "$1" ;;
  esac
}

# resolve_dir DIR: the physical path of DIR, or of its nearest existing parent with the missing
# part appended (the folder may not exist yet). /tmp and /var are links on a Mac.
resolve_dir() {
  _rd=$1
  _rd_rest=
  while [ ! -d "$_rd" ] && [ "$_rd" != / ]; do
    _rd_rest=/$(basename "$_rd")$_rd_rest
    _rd=$(dirname "$_rd")
  done
  _rd=$(cd "$_rd" && pwd -P) || return 1
  if [ "$_rd" = / ]; then printf '%s\n' "$_rd_rest"; else printf '%s%s\n' "$_rd" "$_rd_rest"; fi
}

OUT_GIVEN=${WREN_SIGN_OUT:-$ROOT/dist/macos-signed}
OUT=$(abs_path "$OUT_GIVEN")
if [ "$MODE" = notarize ]; then
  OUT=$(cd "$(dirname "$PKG")" && pwd -P) || die "no such folder: $(dirname "$PKG")"
else
  OUT=$(resolve_dir "$OUT") || die "cannot resolve the output folder"
fi
APP_IDENTITY=
INSTALLER_IDENTITY=
TEAM_ID=${WREN_SIGN_TEAM_ID:-}
APP_PIN=${WREN_SIGN_APP_CERT_SHA256:-}
INST_PIN=${WREN_SIGN_INSTALLER_CERT_SHA256:-}
NOTARY_KEY=
NOTARY_KEY_ID=
NOTARY_ISSUER=
NOTARY_TIMEOUT=${WREN_NOTARY_TIMEOUT:-2h}

# check_identity VALUE PREFIX VARNAME
check_identity() {
  _ci_hex='^[0-9A-Fa-f]{40}$'
  if [[ "$1" =~ $_ci_hex ]]; then return 0; fi
  [[ "$1" == "$2"* ]] || die "$3 must be an exact name starting \"$2\" or 40 hex digits"
  [[ "$1" == *" ($TEAM_ID)" ]] || die "$3 must end in (WREN_SIGN_TEAM_ID)"
  case $1 in *[[:cntrl:]]*) die "$3 holds a control character" ;; esac
}

check_notary_env() {
  [ -n "${WREN_NOTARY_KEY:-}" ] || die "WREN_NOTARY_KEY is not set"
  NOTARY_KEY=$WREN_NOTARY_KEY
  [ -f "$NOTARY_KEY" ] || die "WREN_NOTARY_KEY is not a file"
  [ -r "$NOTARY_KEY" ] || die "WREN_NOTARY_KEY is not readable"
  case $NOTARY_KEY in *.p8) ;; *) die "WREN_NOTARY_KEY must be named *.p8" ;; esac
  _cn_dir=$(cd "$(dirname "$NOTARY_KEY")" && pwd -P) || die "WREN_NOTARY_KEY has no folder"
  _cn_where=$_cn_dir/$(basename "$NOTARY_KEY")
  for _cn_bad in "$ROOT" "$OUT"; do
    case $_cn_where in "$_cn_bad"/*) die "the notary key must not lie under the checkout or the output folder" ;; esac
  done
  [ -n "${WREN_NOTARY_KEY_ID:-}" ] || die "WREN_NOTARY_KEY_ID is not set"
  [ -n "${WREN_NOTARY_ISSUER:-}" ] || die "WREN_NOTARY_ISSUER is not set"
  NOTARY_KEY_ID=$WREN_NOTARY_KEY_ID
  NOTARY_ISSUER=$WREN_NOTARY_ISSUER
  _cn_id='^[A-Z0-9]{10,}$'
  [[ "$NOTARY_KEY_ID" =~ $_cn_id ]] || die "WREN_NOTARY_KEY_ID is malformed"
  [[ "$NOTARY_ISSUER" =~ $UUID_RE ]] || die "WREN_NOTARY_ISSUER is not a UUID"
  case $NOTARY_TIMEOUT in '' | *[!0-9smhd]*) die "WREN_NOTARY_TIMEOUT is malformed" ;; esac
}

check_team() {
  _ct_re='^[A-Z0-9]{10}$'
  [[ "$TEAM_ID" =~ $_ct_re ]] || die "WREN_SIGN_TEAM_ID must be 10 capitals or digits"
}

check_pins() {
  _cp_re='^[0-9A-Fa-f]{64}$'
  if [ -n "$APP_PIN" ]; then [[ "$APP_PIN" =~ $_cp_re ]] || die "WREN_SIGN_APP_CERT_SHA256 must be 64 hex digits"; fi
  if [ -n "$INST_PIN" ]; then [[ "$INST_PIN" =~ $_cp_re ]] || die "WREN_SIGN_INSTALLER_CERT_SHA256 must be 64 hex digits"; fi
  APP_PIN=$(hex_lower "$APP_PIN")
  INST_PIN=$(hex_lower "$INST_PIN")
}

case $MODE in
  developer-id)
    check_team
    [ -n "${WREN_SIGN_APP_IDENTITY:-}" ] || die "WREN_SIGN_APP_IDENTITY is not set"
    [ -n "${WREN_SIGN_INSTALLER_IDENTITY:-}" ] || die "WREN_SIGN_INSTALLER_IDENTITY is not set"
    APP_IDENTITY=$WREN_SIGN_APP_IDENTITY
    INSTALLER_IDENTITY=$WREN_SIGN_INSTALLER_IDENTITY
    check_identity "$APP_IDENTITY" "Developer ID Application: " WREN_SIGN_APP_IDENTITY
    check_identity "$INSTALLER_IDENTITY" "Developer ID Installer: " WREN_SIGN_INSTALLER_IDENTITY
    check_pins
    [ -n "$CI_SUMS" ] || die "developer-id needs --ci-sums (CI's programs-SHA256SUMS.txt)"
    ;;
  notarize)
    check_team
    INSTALLER_IDENTITY=${WREN_SIGN_INSTALLER_IDENTITY:-}
    if [ -n "$INSTALLER_IDENTITY" ]; then check_identity "$INSTALLER_IDENTITY" "Developer ID Installer: " WREN_SIGN_INSTALLER_IDENTITY; fi
    check_pins
    ;;
  verify)
    if [ "$KIND" = developer-id ]; then
      check_team
      check_pins
    fi
    ;;
esac
if [ -n "$CI_SUMS" ]; then
  [ -f "$CI_SUMS" ] || die "no such file: $CI_SUMS"
  PKG_DIR_RAW=$(dirname "$PKG")
  for _cs_f in "$PKG_DIR_RAW"/*; do
    if [ -e "$_cs_f" ] && [ "$CI_SUMS" -ef "$_cs_f" ]; then die "--ci-sums must not be a file of the package folder (it must be CI's own list)"; fi
  done
fi
case $MODE in developer-id | notarize) check_notary_env ;; esac

case $MODE in
  adhoc | developer-id)
    if [ -e "$OUT" ]; then
      if [ ! -d "$OUT" ] || [ -n "$(ls -A "$OUT")" ]; then die "the output folder is not empty: $OUT"; fi
    fi
    ;;
esac

[ "$(uname -s)" = Darwin ] || die "this script runs on a Mac only"

# --------------------------------------------------------------------------------------------
# P0 (Mac): the code that runs is the signing account's own and nobody else can change it.
# --------------------------------------------------------------------------------------------
owner_ok() { # PATH: owned by the current user, not writable by group or others
  _oo=$(stat -f '%u %Lp' "$1") || return 1
  [ "${_oo%% *}" = "$(id -u)" ] || return 1
  [ $((8#${_oo#* } & 8#022)) -eq 0 ]
}
# Everything that decides what is signed or built: the folders, the helper files, the templates,
# the lists and the files the package is rebuilt from (P3). Nothing of it is read before this check.
for _own in "$ROOT" "$THIS" "$ROOT/packaging" "$MAC" "$MAC/test" "$MAC/scripts" "$MAC/payload" \
  "$ROOT/packaging/repro" "$ROOT/packaging/repro/lib.sh" "$ROOT/packaging/repro/scan-paths.sh" \
  "$MAC/lib-pkg.sh" "$MAC/component.plist" "$MAC/distribution.xml" \
  "$MAC/test/expected-files.txt" "$MAC/test/expected-files-signed.txt" \
  "$MAC/scripts/lib.sh" "$MAC/scripts/preinstall.sh" "$MAC/scripts/postinstall.sh" "$MAC/scripts/uninstall.sh" \
  "$MAC/payload/Info.plist" "$MAC/payload/com.wrendns.wren.plist" "$ROOT/LICENSE"; do
  owner_ok "$_own" || die "not owned by the current user, or writable by group or others: $_own"
done
# shellcheck source=packaging/repro/lib.sh
. "$ROOT/packaging/repro/lib.sh"
# shellcheck source=packaging/macos/lib-pkg.sh
. "$MAC/lib-pkg.sh"
[ -f "$PKG" ] || die "no such package: $PKG"
PKG=$(cd "$(dirname "$PKG")" && pwd -P)/$(basename "$PKG")
PKG_DIR=$(dirname "$PKG")
PKG_NAME=$(basename "$PKG")
case $PKG$OUT in *[[:cntrl:]]*) die "a path holds a control character" ;; esac
# The input of developer-id must not be in the checkout (it is the build account's output). The
# input of notarize is this script's own output, which may be the default folder in the checkout; its
# signature is checked in P2.
if [ "$MODE" = developer-id ]; then
  case $PKG in "$ROOT"/*) die "--pkg lies under the checkout of this script; use the build account's output" ;; esac
fi

# P1.
umask 022
WORK=$(mktemp -d)
WORK=$(cd "$WORK" && pwd -P)
trap 'rm -rf "$WORK"' EXIT
if [ "$MODE" = developer-id ] || [ "$MODE" = notarize ]; then
  case $(cd "$(dirname "$NOTARY_KEY")" && pwd -P)/$(basename "$NOTARY_KEY") in "$WORK"/*) die "the notary key must not lie under the work folder" ;; esac
fi
REC=$WORK/sign-record.txt
: >"$REC"
# The lists are copied once. The copy is what is checked and what is published, so a list that
# changes after the check cannot differ from the one that was checked.
CI_COPY=
if [ -n "$CI_SUMS" ]; then
  cp "$CI_SUMS" "$WORK/ci-sums.txt" || die "cannot copy $CI_SUMS"
  CI_COPY=$WORK/ci-sums.txt
fi
BUILD_SUMS=$WORK/build-sums.txt
HAVE_BUILD_SUMS=0
if [ -f "$PKG_DIR/programs-SHA256SUMS.txt" ]; then
  cp "$PKG_DIR/programs-SHA256SUMS.txt" "$BUILD_SUMS" || die "cannot copy $PKG_DIR/programs-SHA256SUMS.txt"
  HAVE_BUILD_SUMS=1
fi
# The record names no folder of this machine: the work, output and input folders are shortened.
# The replacement is literal (no sed): a folder name holding "|" or a newline cannot add commands.
rec() {
  _r=$*
  _r=${_r//"$WORK"/<work>}
  _r=${_r//"$OUT"/<out>}
  _r=${_r//"$PKG_DIR"/<in>}
  printf '%s\n' "$_r" >>"$REC"
}

APPREL=Applications/Wren.app
PROGREL=$APPREL/Contents/MacOS/wren

# The text of the tools the run sees, for the record.
{
  echo "sw_vers:"
  sw_vers
} >>"$REC" 2>&1 || true

# --------------------------------------------------------------------------------------------
# Shared helpers
# --------------------------------------------------------------------------------------------

# notary_refused TEXT: the answer of notarytool is an HTTP refusal of the key (the status forms only,
# never bare digits: hashes, UUIDs and paths hold "401").
notary_refused() {
  case $1 in
    *"status code: 401"* | *"status code: 403"* | *'"statusCode": 401'* | *'"statusCode": 403'* | *"statusCode: 401"* | *"statusCode: 403"* | *[Uu]nauthorized* | *[Ff]orbidden*) return 0 ;;
  esac
  return 1
}

# tool_failed TOOL: the text of a failed signing or notary tool is in OUTTXT. Prints it and the plain
# message of the known cases (stderr is matched; it is also printed), and exits 1.
tool_failed() {
  printf '%s\n' "$OUTTXT" >&2
  case $OUTTXT in
    *"no identity found"* | *"Could not find appropriate signing identity"*)
      msg="The identity was not found. Is ONE token plugged in? Is the name exact (the subject of the token's public certificate)? A SHA-1 is not proved here; use the name." ;;
    *ambiguous*)
      msg="More than one identity matches; plug in only one token." ;;
    *errSecInternalComponent*"unable to build chain"* | *"unable to build chain"*errSecInternalComponent*)
      msg="The Developer ID Certification Authority G2 intermediate is missing from the keychains (README)." ;;
    *errSecInternalComponent*)
      msg="The token did not sign. Most often a touch was not given in time (the token logs smart-card error 6982), or the PIN prompt was cancelled. Nothing usable was signed; the input is unchanged. Run the same command again (nothing was written to $OUT)." ;;
    *"timestamp service is not available"*)
      msg="No network to Apple's timestamp service; run again." ;;
    *"is already signed"*)
      msg="The input already carries a signature; sign only the unsigned build." ;;
    *errSecInteractionNotAllowed*)
      msg="The PIN dialog could not be shown; run this in Terminal at the Mac, not over SSH." ;;
    *CSSMERR_TP_CERT_EXPIRED* | *"certificate has expired"*)
      msg="the Developer ID certificate has expired (they expire 2028-01-02); see the runbook." ;;
    *errSecUserCanceled* | *errSecAuthFailed* | *[Uu]ser\ cancel*)
      msg="the PIN prompt was cancelled or the PIN was wrong; after several wrong PINs the token locks." ;;
    *)
      if [ "$1" = notarytool ] && notary_refused "$OUTTXT"; then
        msg="the key, key ID or issuer is refused or revoked."
      else
        msg="step $STEP failed: $1"
      fi ;;
  esac
  echo "wren-sign: $msg" >&2
  exit 1
}

hash_or_die() { hash_of "$1" || die "cannot hash $1"; }

# The wren line of a program hash list: exactly one.
wren_line() { # FILE
  _wl=$(awk '$2 == "wren" { print $1 }' "$1")
  if [ "$(printf '%s\n' "$_wl" | wc -l | tr -d ' ')" != 1 ] || [ "${#_wl}" -ne 64 ]; then return 1; fi
  printf '%s\n' "$_wl"
}

# The Authority lines and the other fields of a slice display.
slice_display() { # APP ARCH -> OUTTXT, RC
  capture "$CODESIGN" -d --verbose=4 --arch "$2" "$1"
}

# verify_app APP KIND: the checks of design 8.1/8.2 on a signed app (step S3 and the content tests).
# The failure function is ERRFN (die before signing, fail after).
verify_app() {
  _va_app=$1
  _va_kind=$2
  capture "$CODESIGN" --verify --strict --deep --verbose=2 "$_va_app"
  [ "$RC" -eq 0 ] || { printf '%s\n' "$OUTTXT" >&2; $ERRFN "codesign --verify --strict --deep failed"; }
  if [ "$_va_kind" = developer-id ]; then
    capture "$CODESIGN" --verify --strict "--test-requirement==anchor apple generic and identifier \"$BUNDLE_ID\" and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"$TEAM_ID\"" "$_va_app"
    [ "$RC" -eq 0 ] || { printf '%s\n' "$OUTTXT" >&2; $ERRFN "the signature does not satisfy the Developer ID requirement of team $TEAM_ID"; }
  fi
  if [ "$_va_kind" = developer-id ] && [ -n "$APP_PIN" ]; then
    rm -f "$WORK"/vcert-*
    capture "$CODESIGN" -d --extract-certificates="$WORK/vcert-" "$_va_app"
    [ "$RC" -eq 0 ] || { printf '%s\n' "$OUTTXT" >&2; $ERRFN "cannot read the signing certificate"; }
    [ "$(hash_or_die "$WORK/vcert-0")" = "$APP_PIN" ] || $ERRFN "the app certificate is not the pinned one (WREN_SIGN_APP_CERT_SHA256)"
  fi
  for _va_a in arm64 x86_64; do
    slice_display "$_va_app" "$_va_a"
    [ "$RC" -eq 0 ] || { printf '%s\n' "$OUTTXT" >&2; $ERRFN "codesign -d failed on the $_va_a slice"; }
    has "$OUTTXT" "Identifier=$BUNDLE_ID" || $ERRFN "the $_va_a slice has not the identifier $BUNDLE_ID"
    has_re "$OUTTXT" 'flags=[^ ]*\(.*runtime' || $ERRFN "the $_va_a slice has no hardened runtime flag"
    if [ "$_va_kind" = adhoc ]; then
      has "$OUTTXT" "Signature=adhoc" || $ERRFN "the $_va_a slice is not an ad-hoc signature"
      has "$OUTTXT" "TeamIdentifier=not set" || $ERRFN "the $_va_a slice names a Team ID"
    else
      _va_auth=$(printf '%s\n' "$OUTTXT" | sed -n 's/^Authority=//p')
      _va_1=$(printf '%s\n' "$_va_auth" | sed -n 1p)
      _va_2=$(printf '%s\n' "$_va_auth" | sed -n 2p)
      _va_3=$(printf '%s\n' "$_va_auth" | sed -n 3p)
      case $APP_IDENTITY in
        "Developer ID Application: "*) [ "$_va_1" = "$APP_IDENTITY" ] || $ERRFN "the $_va_a slice is signed by '$_va_1', not '$APP_IDENTITY'" ;;
        *) case $_va_1 in "Developer ID Application:"*) ;; *) $ERRFN "the $_va_a slice authority is not a Developer ID Application" ;; esac ;;
      esac
      [ "$_va_2" = "Developer ID Certification Authority" ] || $ERRFN "the $_va_a slice chain 2 is '$_va_2'"
      [ "$_va_3" = "Apple Root CA" ] || $ERRFN "the $_va_a slice chain 3 is '$_va_3'"
      has "$OUTTXT" "TeamIdentifier=$TEAM_ID" || $ERRFN "the $_va_a slice has another Team ID"
      has_re "$OUTTXT" '^Timestamp=' || $ERRFN "the $_va_a slice has no secure timestamp"
    fi
    rec "codesign -d --verbose=4 --arch $_va_a:"
    rec "$OUTTXT"
  done
  capture "$CODESIGN" -d -r- "$_va_app"
  [ "$RC" -eq 0 ] || { printf '%s\n' "$OUTTXT" >&2; $ERRFN "codesign -d -r- failed"; }
  if [ "$_va_kind" = adhoc ]; then
    _va_n=$(printf '%s\n' "$OUTTXT" | grep -o 'cdhash H"' | wc -l | tr -d ' ')
    [ "$_va_n" -eq 2 ] || $ERRFN "the designated requirement of an ad-hoc signature must hold two cdhashes (one per slice), it holds $_va_n"
    ! has "$OUTTXT" "identifier" || $ERRFN "the ad-hoc designated requirement names an identifier"
  else
    has "$OUTTXT" "identifier \"$BUNDLE_ID\"" || has "$OUTTXT" "identifier $BUNDLE_ID" || $ERRFN "the designated requirement has not the identifier"
    has "$OUTTXT" "anchor apple generic" || $ERRFN "the designated requirement has not anchor apple generic"
    case $OUTTXT in *"certificate leaf[subject.OU] = \"$TEAM_ID\""* | *"certificate leaf[subject.OU] = $TEAM_ID"*) ;; *) $ERRFN "the designated requirement has not the Team ID" ;; esac
  fi
  rec "designated requirement:"
  rec "$OUTTXT"
}

# The strip of a signature, to prove the signing changed only the signature: slice_proof SIGNED_PROG UNSIGNED_PROG.
mask_linkedit() {
  otool -l "$1" | awk '
    NR == 1 { next }
    /segname __LINKEDIT/ { seg = 1 }
    seg && $1 == "vmsize" { print "vmsize (masked)"; seg = 0; next }
    { print }'
}
slice_proof() {
  for _sp_a in arm64 x86_64; do
    lipo -thin "$_sp_a" "$1" -output "$WORK/sp-s-$_sp_a" || $ERRFN "lipo -thin failed on the signed program"
    lipo -thin "$_sp_a" "$2" -output "$WORK/sp-u-$_sp_a" || $ERRFN "lipo -thin failed on the unsigned program"
    "$CODESIGN" --remove-signature "$WORK/sp-s-$_sp_a" >/dev/null 2>&1 || $ERRFN "codesign --remove-signature failed on the signed $_sp_a slice"
    "$CODESIGN" --remove-signature "$WORK/sp-u-$_sp_a" >/dev/null 2>&1 || $ERRFN "codesign --remove-signature failed on the unsigned $_sp_a slice"
  done
  cmp -s "$WORK/sp-s-arm64" "$WORK/sp-u-arm64" || $ERRFN "the signed arm64 slice differs from the unsigned one beyond its signature"
  [ "$(wc -c <"$WORK/sp-s-x86_64" | tr -d ' ')" = "$(wc -c <"$WORK/sp-u-x86_64" | tr -d ' ')" ] || $ERRFN "the x86_64 slices differ in size after removing the signature"
  mask_linkedit "$WORK/sp-s-x86_64" >"$WORK/sp-s.l"
  mask_linkedit "$WORK/sp-u-x86_64" >"$WORK/sp-u.l"
  cmp -s "$WORK/sp-s.l" "$WORK/sp-u.l" || $ERRFN "the x86_64 slices differ beyond the __LINKEDIT size"
  rm -f "$WORK"/sp-*
}

# pkg_sig_check FILE: the checks of the package signature (S8). Sets SIGTXT.
SIGTXT=
pkg_sig_check() {
  capture "$CHECKSIG" --check-signature "$1"
  SIGTXT=$OUTTXT
  [ "$RC" -eq 0 ] || { printf '%s\n' "$SIGTXT" >&2; $ERRFN "pkgutil --check-signature failed"; }
  has "$SIGTXT" "Status: signed by a developer certificate issued by Apple for distribution" || $ERRFN "the package is not signed by a Developer ID Installer certificate (distribution)"
  has "$SIGTXT" "Signed with a trusted timestamp" || $ERRFN "the package signature has no trusted timestamp"
  _ps_c1=$(printf '%s\n' "$SIGTXT" | sed -n 's/^ *1\. //p')
  _ps_c2=$(printf '%s\n' "$SIGTXT" | sed -n 's/^ *2\. //p')
  _ps_c3=$(printf '%s\n' "$SIGTXT" | sed -n 's/^ *3\. //p')
  case $_ps_c1 in "Developer ID Installer: "*" ($TEAM_ID)") ;; *) $ERRFN "the package is signed by '$_ps_c1', not a Developer ID Installer of team $TEAM_ID" ;; esac
  if [ -n "$INSTALLER_IDENTITY" ]; then
    case $INSTALLER_IDENTITY in "Developer ID Installer: "*) [ "$_ps_c1" = "$INSTALLER_IDENTITY" ] || $ERRFN "the package is signed by '$_ps_c1', not '$INSTALLER_IDENTITY'" ;; esac
  fi
  [ "$_ps_c2" = "Developer ID Certification Authority" ] || $ERRFN "package chain 2 is '$_ps_c2'"
  [ "$_ps_c3" = "Apple Root CA" ] || $ERRFN "package chain 3 is '$_ps_c3'"
  if [ -n "$INST_PIN" ]; then
    _ps_fp=$(printf '%s\n' "$SIGTXT" | awk '
      /^ *[0-9]\. / { n = $1; next }
      n == "1." && /SHA256 Fingerprint:/ { grab = 1; sub(/.*SHA256 Fingerprint:/, ""); printf "%s", $0; next }
      grab && /^ *[0-9A-Fa-f: ]+$/ { printf "%s", $0; next }
      { grab = 0 }' | tr -d ' :' | tr 'A-F' 'a-f')
    [ "$_ps_fp" = "$INST_PIN" ] || $ERRFN "the installer certificate is not the pinned one (WREN_SIGN_INSTALLER_CERT_SHA256)"
  fi
}

# --------------------------------------------------------------------------------------------
# The notary calls (S9, S10): shared by developer-id and notarize
# --------------------------------------------------------------------------------------------
notary() { # notarytool ARGS...
  "$XCRUN" notarytool "$@" --key "$NOTARY_KEY" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER"
}

# notarise_and_staple FILE: submit (unless SUBMISSION_ID is set), wait, info, log, staple, check.
# The logs go to $OUT, which exists.
notarise_and_staple() {
  _ns_pkg=$1
  step S9 "notarise"
  if [ -z "$SUBMISSION_ID" ]; then
    # Only standard output is the JSON; standard error is kept apart (a warning or progress text
    # would break plutil after a real upload).
    RC=0
    notary submit "$_ns_pkg" --output-format json >"$OUT/notary-submission.json" 2>"$WORK/notary.err" || RC=$?
    if [ "$RC" -ne 0 ]; then
      OUTTXT=$(cat "$OUT/notary-submission.json" "$WORK/notary.err")
      tool_failed notarytool
    fi
    SUBMISSION_ID=$(plutil -extract id raw -o - "$OUT/notary-submission.json") || { cat "$WORK/notary.err" >&2; fail "the notary answer has no submission ID"; }
    [[ "$SUBMISSION_ID" =~ $UUID_RE ]] || fail "the notary submission ID is not a UUID"
  fi
  echo "wren-sign: notary submission $SUBMISSION_ID"
  RESUME="Resume without the token: sign.sh notarize --pkg $_ns_pkg --version $VERSION --submission-id $SUBMISSION_ID"
  RC=0
  notary wait "$SUBMISSION_ID" --timeout "$NOTARY_TIMEOUT" --output-format json >"$WORK/notary-wait.json" 2>"$WORK/notary.err" || RC=$?
  if [ "$RC" -ne 0 ]; then
    OUTTXT=$(cat "$WORK/notary-wait.json" "$WORK/notary.err")
    case $OUTTXT in
      *[Tt]imeout* | *"timed out"* | *"Timed out"*)
        printf '%s\n' "$OUTTXT" >&2
        echo "wren-sign: the notary did not finish in $NOTARY_TIMEOUT. $RESUME" >&2
        exit 1
        ;;
    esac
    # A rejected submission may make wait exit non-zero, and a network drop too; info decides.
  fi
  RC=0
  notary info "$SUBMISSION_ID" --output-format json >"$OUT/notary-info.json" 2>"$WORK/notary.err" || RC=$?
  if [ "$RC" -ne 0 ]; then
    OUTTXT=$(cat "$OUT/notary-info.json" "$WORK/notary.err")
    printf '%s\n' "wren-sign: if the upload was made, the work is not lost. $RESUME" >&2
    tool_failed notarytool
  fi
  NOTARY_STATUS=$(plutil -extract status raw -o - "$OUT/notary-info.json") || { cat "$WORK/notary.err" >&2; fail "the notary answer has no status"; }
  if [ "$NOTARY_STATUS" = "In Progress" ]; then
    echo "wren-sign: the notary has not finished (status In Progress). $RESUME" >&2
    exit 1
  fi
  capture notary log "$SUBMISSION_ID" "$OUT/notary-log.json"
  [ "$RC" -eq 0 ] || tool_failed notarytool
  rec "notary submission: $SUBMISSION_ID"
  rec "notary status: $NOTARY_STATUS"
  if [ "$NOTARY_STATUS" != Accepted ]; then
    echo "wren-sign: the notary status is $NOTARY_STATUS. The package is kept for inspection: $_ns_pkg" >&2
    echo "issues: see $OUT/notary-log.json" >&2
    cat "$OUT/notary-log.json" >&2
    exit 1
  fi
  _ns_logsha=$(plutil -extract sha256 raw -o - "$OUT/notary-log.json") || fail "the notary log has no sha256"
  [ "$_ns_logsha" = "$(hash_or_die "$_ns_pkg")" ] || fail "the notary ticket belongs to another file (the log's sha256 is not this package's)"

  step S10 "staple and check"
  capture "$XCRUN" stapler staple "$_ns_pkg"
  if [ "$RC" -ne 0 ]; then
    printf '%s\n' "$OUTTXT" >&2
    echo "wren-sign: stapling failed. The ticket may not be published yet; wait a minute. $RESUME" >&2
    exit 1
  fi
  capture "$XCRUN" stapler validate "$_ns_pkg"
  { [ "$RC" -eq 0 ] && has "$OUTTXT" "The validate action worked!"; } || { printf '%s\n' "$OUTTXT" >&2; fail "stapler validate failed"; }
  capture "$SPCTL" --assess --type install --verbose=4 "$_ns_pkg"
  rec "spctl --assess --type install:"
  rec "$OUTTXT"
  { [ "$RC" -eq 0 ] && has "$OUTTXT" "accepted" && has "$OUTTXT" "source=Notarized Developer ID"; } || { printf '%s\n' "$OUTTXT" >&2; fail "Gatekeeper does not accept the package for install (spctl)"; }
  pkg_sig_check "$_ns_pkg"
  rec "pkgutil --check-signature (stapled):"
  rec "$SIGTXT"
  if has "$SIGTXT" "Notarization: trusted by the Apple notary service"; then
    echo "NOTE: pkgutil reports: Notarization: trusted by the Apple notary service"
  else
    echo "NOTE: pkgutil does not print a Notarization line (open point 9)"
  fi
  capture "$PKGUTIL" --expand-full "$_ns_pkg" "$WORK/stapled"
  if [ "$RC" -eq 0 ]; then
    capture "$SPCTL" --assess --type execute --verbose=4 "$WORK/stapled/wren-component.pkg/Payload/$APPREL"
    echo "NOTE: spctl --assess --type execute on the app: exit $RC: $OUTTXT"
  fi
}

# --------------------------------------------------------------------------------------------
# notarize: no token, no signing
# --------------------------------------------------------------------------------------------
if [ "$MODE" = notarize ]; then
  case $PKG_NAME in *.not-notarised.pkg) ;; *) die "the package name must end in .not-notarised.pkg" ;; esac
  [ "$PKG_NAME" = "wren-$VERSION.not-notarised.pkg" ] || die "the package name does not match the version"
  ERRFN=die
  step P2 "check the package signature (Developer ID Installer, timestamp, team)"
  pkg_sig_check "$PKG"
  ERRFN=fail
  echo "notary key: set (file exists); key ID: set; issuer: set"
  NOTARY_STATUS=
  notarise_and_staple "$PKG"
  FINAL=$OUT/wren-$VERSION.pkg
  mv "$PKG" "$FINAL"
  sums_write "$OUT" "wren-$VERSION.pkg"
  cat "$REC" >>"$OUT/sign-record.txt"
  echo "final package sha256: $(hash_or_die "$FINAL")"
  echo "SIGNED AND NOTARISED: wren-$VERSION.pkg"
  exit 0
fi

# --------------------------------------------------------------------------------------------
# verify: no signing
# --------------------------------------------------------------------------------------------
check_signed_tree() { # X: the expanded package; the Bom and the payload tree against the lists
  _cs_x=$1
  pkg_bom_list "$_cs_x/wren-component.pkg/Bom" | LC_ALL=C sort -k3 >"$WORK/bom.have"
  grep -hv -e '^#' -e '^[[:space:]]*$' "$MAC/test/expected-files.txt" "$MAC/test/expected-files-signed.txt" | LC_ALL=C sort -k3 >"$WORK/bom.want"
  diff "$WORK/bom.want" "$WORK/bom.have" >"$WORK/bom.diff" || { cat "$WORK/bom.diff" >&2; $ERRFN "the Bom differs from expected-files.txt plus expected-files-signed.txt"; }
}

if [ "$MODE" = verify ]; then
  ERRFN=die
  step V1 "expand and check $PKG_NAME"
  if [ -n "$VKIND" ] && [ "$VKIND" = developer-id ]; then
    APP_IDENTITY=
    INSTALLER_IDENTITY=
    pkg_sig_check "$PKG"
  else
    capture "$CHECKSIG" --check-signature "$PKG"
    has "$OUTTXT" "no signature" || die "an ad-hoc package must have no package signature"
  fi
  "$PKGUTIL" --expand-full "$PKG" "$WORK/x" || die "pkgutil --expand-full failed"
  check_signed_tree "$WORK/x"
  APPDIR=$WORK/x/wren-component.pkg/Payload/$APPREL
  verify_app "$APPDIR" "$KIND"
  if [ -n "$CI_SUMS" ]; then
    _v_want=$(wren_line "$CI_COPY") || die "no single wren line in $CI_SUMS"
    echo "signed program sha256: $(hash_or_die "$APPDIR/Contents/MacOS/wren") (the CI list holds the unsigned program: $_v_want)"
  fi
  if [ "$KIND" = developer-id ]; then
    capture "$XCRUN" stapler validate "$PKG"
    { [ "$RC" -eq 0 ] && has "$OUTTXT" "The validate action worked!"; } || die "stapler validate failed"
    capture "$SPCTL" --assess --type install --verbose=4 "$PKG"
    { [ "$RC" -eq 0 ] && has "$OUTTXT" "accepted"; } || die "spctl does not accept the package"
  fi
  echo "verified: $PKG_NAME ($KIND)"
  exit 0
fi

# --------------------------------------------------------------------------------------------
# adhoc and developer-id
# --------------------------------------------------------------------------------------------
ERRFN=die

# P2: the input, checked against the SHA256SUMS beside it, as a private copy.
step P2 "check the input"
case $PKG_NAME in *.unsigned.pkg) ;; *) die "the input name must end in .unsigned.pkg" ;; esac
[ "$PKG_NAME" = "wren-$VERSION.unsigned.pkg" ] || die "the package name does not match the version"
[ -f "$PKG_DIR/SHA256SUMS" ] || die "no SHA256SUMS beside the package"
WANT_PKG=$(awk -v n="$PKG_NAME" '$2 == n { print $1 }' "$PKG_DIR/SHA256SUMS")
[ "${#WANT_PKG}" -eq 64 ] || die "no single line for $PKG_NAME in SHA256SUMS"
cp "$PKG" "$WORK/in.unsigned.pkg"
IN_HASH=$(hash_or_die "$WORK/in.unsigned.pkg")
[ "$IN_HASH" = "$WANT_PKG" ] || die "the package does not match its line in SHA256SUMS"
capture "$CHECKSIG" --check-signature "$WORK/in.unsigned.pkg"
has "$OUTTXT" "no signature" || die "the input already carries a package signature; sign only the unsigned build"

# P3: the layout.
step P3 "expand and check the layout"
X=$WORK/x
"$PKGUTIL" --expand-full "$WORK/in.unsigned.pkg" "$X" || die "pkgutil --expand-full failed"
n_comp=$(find "$X" -maxdepth 1 -name 'wren-component.pkg' | wc -l | tr -d ' ')
if [ "$n_comp" -ne 1 ] || [ ! -f "$X/Distribution" ]; then die "the package must hold one wren-component.pkg and a Distribution"; fi
CP=$X/wren-component.pkg
[ "$(xml_attr "$CP/PackageInfo" '<pkg-info' identifier)" = com.wrendns.wren.pkg ] || die "bad package identifier"
[ "$(xml_attr "$CP/PackageInfo" '<pkg-info' version)" = "$VERSION" ] || die "the package version is not $VERSION"
INFO=$CP/Payload/$APPREL/Contents/Info.plist
[ "$(plutil -extract CFBundleIdentifier raw -o - "$INFO")" = "$BUNDLE_ID" ] || die "bad bundle identifier"
[ "$(plutil -extract CFBundleVersion raw -o - "$INFO")" = "$VERSION" ] || die "the bundle version is not $VERSION"
[ "$(plutil -extract CFBundleShortVersionString raw -o - "$INFO")" = "$SHORT" ] || die "bad short version"
# Only plain files and folders: a link or a special file is refused before anything is signed.
[ -z "$(find "$CP/Payload" "$CP/Scripts" ! -type f ! -type d)" ] || die "the package holds a link or a special file"
[ "$(cd "$CP/Scripts" && find . -mindepth 1 | LC_ALL=C sort | tr '\n' ' ')" = "./postinstall ./preinstall " ] || die "the Scripts folder must hold exactly preinstall and postinstall"
for f in preinstall postinstall; do sh -n "$CP/Scripts/$f" || die "a script has a syntax error: $f"; done
pkg_tree_check "$CP/Payload" "$WORK" "$MAC/test/expected-files.txt" || die "the payload differs from test/expected-files.txt"

# Each file is rebuilt from this checkout (cat and sed only, as build.sh does) and must be byte for
# byte the input's. The input is the build account's; only the program (P4) and the icon (a
# data file that needs rustc to rebuild; it is listed in summary 1 with its hash) are not rebuilt.
EXPECT=$WORK/expect
mkdir -p "$EXPECT"
cat "$MAC/scripts/lib.sh" "$MAC/scripts/preinstall.sh" >"$EXPECT/preinstall"
cat "$MAC/scripts/lib.sh" "$MAC/scripts/postinstall.sh" >"$EXPECT/postinstall"
cat "$MAC/scripts/lib.sh" "$MAC/scripts/uninstall.sh" >"$EXPECT/uninstall"
sed -e "s/@SHORT_VERSION@/$SHORT/" -e "s/@BUNDLE_VERSION@/$VERSION/" "$MAC/payload/Info.plist" >"$EXPECT/Info.plist"
rebuilt_check() { # EXPECTED_FILE INPUT_FILE NAME
  cmp -s "$1" "$2" || die "$3 differs from this checkout's own build of it: the input is not the package this checkout builds"
}
rebuilt_check "$EXPECT/preinstall" "$CP/Scripts/preinstall" preinstall
rebuilt_check "$EXPECT/postinstall" "$CP/Scripts/postinstall" postinstall
rebuilt_check "$EXPECT/uninstall" "$CP/Payload/$APPREL/Contents/Resources/uninstall" Resources/uninstall
rebuilt_check "$EXPECT/Info.plist" "$INFO" Info.plist
rebuilt_check "$MAC/payload/com.wrendns.wren.plist" "$CP/Payload/Library/LaunchAgents/com.wrendns.wren.plist" "the launch agent plist"
rebuilt_check "$ROOT/LICENSE" "$CP/Payload/$APPREL/Contents/Resources/LICENSE" "Resources/LICENSE"

# The Distribution file is built from the template of this checkout, never taken from the input.
sed "s/@VERSION@/$VERSION/" "$MAC/distribution.xml" >"$WORK/distribution.xml"
DIST_TEMPLATE_HASH=$(hash_or_die "$MAC/distribution.xml")

# Whether the package keeps the permissions of /Applications is a constant of lib-pkg.sh; the input
# must agree.
KEEP_PERMS=$APPLICATIONS_KEEP_PERMISSIONS
INPUT_KEEP=0
if grep -q 'overwrite-permissions="false"' "$CP/PackageInfo"; then INPUT_KEEP=1; fi
[ "$INPUT_KEEP" = "$KEEP_PERMS" ] || die "the PackageInfo of the input disagrees with this checkout about overwrite-permissions"
STAMP=$(TZ=UTC0 date -u -r "$(stat -f %m "$INFO")" +%Y%m%d%H%M.%S)
IN_PROG=$CP/Payload/$PROGREL

# P4: the program.
step P4 "check the program"
PROG_HASH=$(hash_or_die "$IN_PROG")
SUMS_SEEN=
if [ "$HAVE_BUILD_SUMS" -eq 1 ]; then
  [ "$(wren_line "$BUILD_SUMS")" = "$PROG_HASH" ] || die "the program does not match the build's own list ($PKG_DIR/programs-SHA256SUMS.txt)"
  SUMS_SEEN="the build's list"
elif [ "$MODE" = developer-id ]; then
  die "no programs-SHA256SUMS.txt beside the package (the build's list)"
fi
if [ -n "$CI_SUMS" ]; then
  [ "$(wren_line "$CI_COPY")" = "$PROG_HASH" ] || die "the program does not match CI's list ($CI_SUMS): sign only when the bytes equal CI's"
  SUMS_SEEN="CI's list $(basename "$CI_SUMS") and ${SUMS_SEEN:-no build list}"
fi
ARCHS=$(lipo -archs "$IN_PROG" | tr ' ' '\n' | LC_ALL=C sort | tr '\n' ' ')
[ "$ARCHS" = "arm64 x86_64 " ] || die "the program must have exactly arm64 and x86_64, not: $ARCHS"
for a in arm64 x86_64; do
  capture "$CODESIGN" -d -vvv --arch "$a" "$IN_PROG"
  if has "$OUTTXT" "Authority="; then die "the $a slice of the input is already signed; sign only the unsigned build"; fi
  if has "$OUTTXT" "CodeDirectory" && ! has "$OUTTXT" "linker-signed"; then die "the $a slice of the input already carries a signature"; fi
done

# P5: preconditions of a real signing.
G2_STATE="not checked"
GATE_STATE="not checked"
NOTARY_STATE="not checked"
if [ "$MODE" = developer-id ]; then
  step P5 "preconditions"
  capture "$SECURITY" find-certificate -a -c "Developer ID Certification Authority" -Z
  case $OUTTXT in
    *"SHA-256 hash: $G2_SHA256"*) G2_STATE=found ;;
    *) die "the Developer ID Certification Authority G2 intermediate is not in a keychain; add it (README)" ;;
  esac
  capture "$SPCTL" --status
  case $OUTTXT in
    *"assessments enabled"*) GATE_STATE=on ;;
    *) die "Gatekeeper is off (spctl --status); the script never changes the setting" ;;
  esac
  { : <"$TTY"; } 2>/dev/null || die "this mode needs a person at the Mac (no terminal to ask on)"
  if [ -n "${SSH_CONNECTION:-}" ]; then
    echo "WARNING: the PIN dialog appears on the Mac's own screen; run this in Terminal at the Mac" >&2
  fi
fi

# --------------------------------------------------------------------------------------------
# S1 to S6: sign the staged app and build the package from the signed files. The rehearsal runs the
# same function with the identity "-" and the result is thrown away.
# --------------------------------------------------------------------------------------------
sign_app() { # IDENTITY APP
  "$CODESIGN" --sign "$1" --timestamp --options runtime --identifier com.wrendns.wren "$2"
}

# sign_and_assemble IDENTITY KIND DIR: signs a copy of the payload and assembles DIR/assembled.pkg.
sign_and_assemble() {
  _sa_ident=$1
  _sa_kind=$2
  _sa_dir=$3
  mkdir -p "$_sa_dir"
  _sa_stage=$_sa_dir/stage
  _sa_app=$_sa_stage/$APPREL
  step S1 "sign Wren.app (identity: $_sa_ident)"
  cp -Rp "$CP/Payload" "$_sa_stage"
  "$XATTR" -cr "$_sa_stage"
  OUTTXT=
  RC=0
  OUTTXT=$(sign_app "$_sa_ident" "$_sa_app" 2>&1) || RC=$?
  [ "$RC" -eq 0 ] || tool_failed codesign
  if [ -n "$OUTTXT" ]; then printf '%s\n' "$OUTTXT"; fi
  if [ "$_sa_kind" = developer-id ] && [ -n "$APP_PIN" ]; then
    capture "$CODESIGN" -d --extract-certificates="$_sa_dir/cert-" "$_sa_app"
    [ "$RC" -eq 0 ] || { printf '%s\n' "$OUTTXT" >&2; $ERRFN "cannot read the signing certificate"; }
    [ "$(hash_or_die "$_sa_dir/cert-0")" = "$APP_PIN" ] || $ERRFN "the app certificate is not the pinned one (WREN_SIGN_APP_CERT_SHA256)"
  fi

  step S2 "fix the modes of the signature files and check the tree"
  chmod 0755 "$_sa_app/Contents/_CodeSignature"
  chmod 0644 "$_sa_app/Contents/_CodeSignature/CodeResources"
  pkg_tree_check "$_sa_stage" "$_sa_dir" "$MAC/test/expected-files.txt" "$MAC/test/expected-files-signed.txt" || $ERRFN "the signed tree differs from the expected files"

  step S3 "verify the signed app"
  verify_app "$_sa_app" "$_sa_kind"
  slice_proof "$_sa_app/Contents/MacOS/wren" "$IN_PROG"

  step S4 "normalise times and attributes"
  cp -Rp "$CP/Scripts" "$_sa_dir/scripts"
  pkg_normalise "$STAMP" "$_sa_stage" "$_sa_dir/scripts"

  step S5 "build the package from the signed files"
  mkdir -p "$_sa_dir/asm"
  pkg_assemble "$_sa_stage" "$_sa_dir/scripts" "$VERSION" "$KEEP_PERMS" "$WORK/distribution.xml" "$_sa_dir/asm" "$_sa_dir/assembled.pkg" ||
    { _sa_rc=$?; if [ -n "$PKG_ERR" ]; then $ERRFN "$PKG_ERR"; fi; $ERRFN "pkgbuild or productbuild failed (exit $_sa_rc)"; }

  step S6 "compare the new package with the input"
  "$PKGUTIL" --expand-full "$_sa_dir/assembled.pkg" "$_sa_dir/a" || $ERRFN "pkgutil --expand-full failed"
  _sa_ap=$_sa_dir/a/wren-component.pkg
  cmp -s <(cd "$CP/Scripts" && cat preinstall postinstall) <(cd "$_sa_ap/Scripts" && cat preinstall postinstall) || $ERRFN "the Scripts changed"
  diff "$CP/PackageInfo" "$_sa_ap/PackageInfo" >"$_sa_dir/pi.diff" || true
  if awk '/^[<>]/ && !/<payload / { bad = 1 } END { exit !bad }' "$_sa_dir/pi.diff"; then $ERRFN "PackageInfo changed beyond its payload line"; fi
  diff "$X/Distribution" "$_sa_dir/a/Distribution" >"$_sa_dir/dist.diff" || true
  if awk '/^[<>]/ && !/installKBytes/ { bad = 1 } END { exit !bad }' "$_sa_dir/dist.diff"; then $ERRFN "Distribution changed beyond installKBytes"; fi
  check_signed_tree "$_sa_dir/a"
  (cd "$CP/Payload" && find . -type f | LC_ALL=C sort) >"$_sa_dir/files.in"
  (cd "$_sa_ap/Payload" && find . -type f | LC_ALL=C sort | grep -v '^\./Applications/Wren.app/Contents/_CodeSignature/') >"$_sa_dir/files.out" || true
  cmp -s "$_sa_dir/files.in" "$_sa_dir/files.out" || $ERRFN "the file lists of the payloads differ"
  while IFS= read -r f; do
    [ "$f" = "./$PROGREL" ] && continue
    cmp -s "$CP/Payload/$f" "$_sa_ap/Payload/$f" || $ERRFN "a payload file changed: $f"
  done <"$_sa_dir/files.in"
  APPDIR=$_sa_ap/Payload/$APPREL
  capture "$CODESIGN" --verify --strict --deep "$APPDIR"
  [ "$RC" -eq 0 ] || { printf '%s\n' "$OUTTXT" >&2; $ERRFN "the app in the new package does not verify"; }
  printf '%s\n' "$ROOT" "$OUT" "$WORK" "$HOME" >"$_sa_dir/needles"
  pkg_scan "$_sa_dir/needles" "$_sa_stage" || $ERRFN "a path of this machine is in the staged files"
  pkg_scan "$_sa_dir/needles" "$_sa_dir/a" || $ERRFN "a path of this machine is in the package"
}

# The rehearsal: structural errors show up before any PIN or touch.
if [ "$MODE" = developer-id ]; then
  ERRFN=die
  step P6 "ad-hoc rehearsal (thrown away)"
  sign_and_assemble - adhoc "$WORK/rehearsal"
  rm -rf "$WORK/rehearsal"
  ERRFN=die
fi

# P7: the notary credentials (never with --plan-only).
if [ "$MODE" = developer-id ] && [ "$PLAN_ONLY" -eq 0 ]; then
  step P7 "check the notary credentials"
  capture notary history --output-format json
  if [ "$RC" -ne 0 ]; then
    printf '%s\n' "$OUTTXT" >&2
    case $OUTTXT in
      *"Internet connection"* | *[Oo]ffline* | *NSURLErrorDomain* | *"timed out"* | *"could not connect"*) die "no network to Apple" ;;
      *) if notary_refused "$OUTTXT"; then die "the notary key, key ID or issuer is refused"; else die "notarytool history failed"; fi ;;
    esac
  fi
  NOTARY_STATE=answered
elif [ "$MODE" = developer-id ]; then
  NOTARY_STATE="not checked (--plan-only)"
fi

# --------------------------------------------------------------------------------------------
# Summary 1
# --------------------------------------------------------------------------------------------
file_hash() { hash_or_die "$CP/Payload/$1"; }
summary1() {
  echo "wren-sign: ${KIND} signing of wren $VERSION"
  echo "input   $PKG_NAME  sha256 $IN_HASH  (matches SHA256SUMS beside it)"
  echo "program Contents/MacOS/wren  sha256 $PROG_HASH  (matches: ${SUMS_SEEN:-no list given})"
  echo "rebuilt from this checkout and byte-equal: preinstall, postinstall, Resources/uninstall, Info.plist, launch agent plist, LICENSE"
  echo "Distribution built from the template of this checkout, sha256 $DIST_TEMPLATE_HASH"
  if [ "$MODE" = developer-id ]; then
    echo "G2 intermediate: $G2_STATE   Gatekeeper: $GATE_STATE   notary credentials: $NOTARY_STATE"
    if [ -n "$APP_PIN" ]; then echo "app certificate pinned"; else echo "app certificate NOT pinned (name only)"; fi
    if [ -n "$INST_PIN" ]; then echo "installer certificate pinned"; else echo "installer certificate NOT pinned (name only)"; fi
    case $APP_IDENTITY in *[!0-9A-Fa-f]* | '') ;; *) echo "NOTE: a SHA-1 identity is not proved; the exact name is the default" ;; esac
    echo "Step 1  codesign  Wren.app with \"$APP_IDENTITY\" (hardened runtime, timestamp, identifier $BUNDLE_ID)"
  else
    echo "Step 1  codesign  Wren.app ad-hoc (identity -; hardened runtime, identifier $BUNDLE_ID); no token, no notary"
  fi
  echo "        signs the program Contents/MacOS/wren: 2 signatures (arm64, x86_64)"
  echo "        sealed with it, not signed: Info.plist $(file_hash "$APPREL/Contents/Info.plist"); Resources/Wren.icns $(file_hash "$APPREL/Contents/Resources/Wren.icns"); Resources/LICENSE $(file_hash "$APPREL/Contents/Resources/LICENSE"); Resources/uninstall $(file_hash "$APPREL/Contents/Resources/uninstall")"
  if [ "$MODE" = developer-id ]; then
    echo "Step 2  productsign the package built from the signed app with \"$INSTALLER_IDENTITY\"; its sha256 is shown before step 2"
    echo "        covered by the package signature only: preinstall $(hash_or_die "$CP/Scripts/preinstall"); postinstall $(hash_or_die "$CP/Scripts/postinstall"); Library/LaunchAgents/com.wrendns.wren.plist $(file_hash Library/LaunchAgents/com.wrendns.wren.plist)"
    echo "Token: PIN prompts 3 (step 1: 1, step 2: 2); touches 4 (step 1: 2, step 2: 2)"
    echo "Touch the token each time it blinks. A PIN prompt or a blink beyond these counts: do not answer, press Ctrl-C."
  fi
}

ask_yes() { # PROMPT
  printf '%s' "$1"
  _ay=
  read -r _ay <"$TTY" || _ay=
  echo
  if [ "$_ay" != yes ]; then
    echo "wren-sign: not confirmed; nothing was signed" >&2
    exit 2
  fi
}

step P8 "summary"
summary1 | tee -a "$REC"
if [ "$MODE" = developer-id ]; then
  if [ "$PLAN_ONLY" -eq 1 ]; then
    echo "wren-sign: plan only; nothing was signed, no token was used"
    exit 0
  fi
  ask_yes "Type yes to sign step 1: "
fi

# S1 to S6 for real.
ERRFN=fail
if [ "$MODE" = developer-id ]; then SIGN_IDENT=$APP_IDENTITY; else SIGN_IDENT=-; fi
sign_and_assemble "$SIGN_IDENT" "$KIND" "$WORK/real"
ASSEMBLED=$WORK/real/assembled.pkg
SIGNED_PROG=$WORK/real/a/wren-component.pkg/Payload/$PROGREL

if [ "$MODE" = adhoc ]; then
  step S7 "write the ad-hoc package"
  mkdir -p "$OUT"
  OUT=$(cd "$OUT" && pwd -P)
  FINAL=$OUT/wren-$VERSION.adhoc.pkg
  cp "$ASSEMBLED" "$FINAL"
else
  step S7 "sign the package"
  S2TXT="package ${ASSEMBLED##*/} sha256 $(hash_or_die "$ASSEMBLED")
productsign: PIN 2, touches 2"
  printf '%s\n' "$S2TXT" | tee -a "$REC"
  ask_yes "Type yes to sign step 2: "
  # productsign writes into the work folder, and the package reaches the output folder only after
  # the checks (the pinned installer certificate, the Bom and the Payload) have passed.
  SIGNED_PKG=$WORK/signed.pkg
  OUTTXT=
  RC=0
  OUTTXT=$("$PRODUCTSIGN" --sign "$INSTALLER_IDENTITY" --timestamp "$ASSEMBLED" "$SIGNED_PKG" 2>&1) || RC=$?
  [ "$RC" -eq 0 ] || tool_failed productsign

  step S8 "verify the package signature"
  pkg_sig_check "$SIGNED_PKG"
  rec "pkgutil --check-signature:"
  rec "$SIGTXT"
  "$PKGUTIL" --expand "$SIGNED_PKG" "$WORK/sx" || fail "pkgutil --expand failed on the signed package"
  "$PKGUTIL" --expand "$ASSEMBLED" "$WORK/ax" || fail "pkgutil --expand failed"
  for f in Bom Payload; do
    cmp -s "$WORK/sx/wren-component.pkg/$f" "$WORK/ax/wren-component.pkg/$f" || fail "productsign changed the $f"
  done
  mkdir -p "$OUT"
  OUT=$(cd "$OUT" && pwd -P)
  NOTNOT=$OUT/wren-$VERSION.not-notarised.pkg
  mv "$SIGNED_PKG" "$NOTNOT"
  echo "The token is no longer needed; you may remove it."
  # The records are written before the notary call, so a resume has them.
  echo "$IN_HASH  $PKG_NAME" >"$OUT/unsigned-SHA256SUMS.txt"
  cp "${CI_COPY:-$BUILD_SUMS}" "$OUT/programs-SHA256SUMS.txt"
  printf '%s  wren\n' "$(hash_or_die "$SIGNED_PROG")" >"$OUT/signed-programs-SHA256SUMS.txt"
  capture "$XCRUN" notarytool --version
  rec "notarytool: $OUTTXT"
  cp "$REC" "$OUT/sign-record.txt"
  NOTARY_STATUS=
  SUBMISSION_ID=
  notarise_and_staple "$NOTNOT"
  FINAL=$OUT/wren-$VERSION.pkg
  mv "$NOTNOT" "$FINAL"
fi

step S11 "outputs"
sums_write "$OUT" "$(basename "$FINAL")"
if [ "$MODE" = adhoc ]; then
  echo "$IN_HASH  $PKG_NAME" >"$OUT/unsigned-SHA256SUMS.txt"
  printf '%s  wren\n' "$(hash_or_die "$SIGNED_PROG")" >"$OUT/signed-programs-SHA256SUMS.txt"
  if [ -n "$CI_COPY" ]; then cp "$CI_COPY" "$OUT/programs-SHA256SUMS.txt"; elif [ "$HAVE_BUILD_SUMS" -eq 1 ]; then cp "$BUILD_SUMS" "$OUT/programs-SHA256SUMS.txt"; fi
fi
cp "$REC" "$OUT/sign-record.txt"
echo "unsigned package  sha256 $IN_HASH"
echo "unsigned program  sha256 $PROG_HASH"
echo "signed program    sha256 $(hash_or_die "$SIGNED_PROG")"
echo "final package     sha256 $(hash_or_die "$FINAL")"
cat "$OUT/SHA256SUMS"
if [ "$MODE" = adhoc ]; then
  echo "AD-HOC: not a release (design 8.1)"
else
  echo "SIGNED AND NOTARISED: wren-$VERSION.pkg"
fi
