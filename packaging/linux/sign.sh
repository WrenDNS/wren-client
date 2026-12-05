#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# The attended OpenPGP signing and repository-publishing step for Linux packages (design sections
# 7.3, 8.1, 8.2, 8.3, 8.5, 8.6; build step 11). Runs on Linux only, by the owner at the Linux
# signing host with the OpenPGP signing subkey on a hardware card (keys not exportable). It never
# runs a compiler, a build script or anything from the build account's tree: it reads only the
# unsigned packages of packaging/linux/build.sh and the hash lists.
#
#   sign.sh sign   --deb F --rpm F --version V --ci-sums F [--plan-only]
#   sign.sh verify --repo-dir D --version V --pubkey F --fingerprint <40-hex>
#                  [--subkey-fingerprint <40-hex>] [--ci-sums F]
#                  [--suite S] [--component C]
#
#   --deb                 sign: unsigned deb of build.sh (wren_V_amd64.unsigned.deb).
#   --rpm                 sign: unsigned rpm of build.sh (wren-V-1.x86_64.unsigned.rpm).
#   --version             the same rule as build.sh (digits and dots). Must equal both packages.
#   --ci-sums             CI's independent SHA256SUMS file for linux-x86_64 (must hold a `wren`
#                         entry). Required for sign, and must not lie in the same folder as --deb
#                         or --rpm. Both packages' /usr/bin/wren binaries must equal it byte for
#                         byte before anything is signed.
#   --plan-only           sign: run every precondition, package content check, CI binary hash
#                         check, and OpenPGP key inspection, print the signing plan, then exit 0
#                         without signing or writing to the output folder.
#   --repo-dir            verify: the signed output folder produced by `sign.sh sign`.
#   --pubkey              verify: ASCII-armored public key file (.asc) pinned against --fingerprint.
#   --fingerprint         verify: pinned 40-hex OpenPGP primary key fingerprint.
#   --subkey-fingerprint  verify (optional): pinned 40-hex signing subkey fingerprint.
#   --suite               verify (optional): apt suite name (default WREN_LINUX_APT_SUITE or stable).
#   --component           verify (optional): apt component name (default WREN_LINUX_APT_COMPONENT or main).
#
# Environment (read at run time; no key, fingerprint or private path has a default):
#   WREN_LINUX_SIGN_FPR          sign: required 40-hex OpenPGP primary key fingerprint.
#   WREN_LINUX_SIGN_SUBKEY_FPR   sign: optional 40-hex signing subkey fingerprint (recommended when
#                                multiple active signing subkeys exist under the primary key).
#   WREN_LINUX_SIGN_PUBKEY       sign: optional path to ASCII-armored public key (.asc); checked
#                                against the key exported from GPG and WREN_LINUX_SIGN_FPR.
#   WREN_LINUX_SIGN_OUT          sign: output folder, missing or empty.
#                                Default: <repository>/dist/linux-signed.
#   WREN_LINUX_APT_SUITE         apt suite / codename. Default: stable.
#   WREN_LINUX_APT_COMPONENT     apt component. Default: main.
#   WREN_LINUX_APT_ORIGIN        apt Release Origin header. Default: Wren.
#   WREN_LINUX_APT_LABEL         apt Release Label header. Default: Wren.
#   GNUPGHOME                    standard GnuPG home directory (default: $HOME/.gnupg).
#
# Exit codes:
#   0   done (or --plan-only verified)
#   1   a signing or verification step failed after the run started
#   2   the operator did not answer "yes" at the confirmation prompt
#   64  usage error, bad input, or failed precondition (nothing was signed or written)

set -euo pipefail

# --- constants ---
ROOT=$(cd "$(dirname "$0")/../.." && pwd -P)
TTY=/dev/tty
# --- end constants ---

LINUX=$ROOT/packaging/linux
THIS=${BASH_SOURCE[0]}
STEP=P0
WORK=

usage() {
  cat >&2 <<'EOF'
usage: sign.sh sign   --deb F --rpm F --version V --ci-sums F [--plan-only]
       sign.sh verify --repo-dir D --version V --pubkey F --fingerprint <40-hex>
                      [--subkey-fingerprint <40-hex>] [--ci-sums F]
                      [--suite S] [--component C]
EOF
  exit 64
}

die() {
  echo "wren-linux-sign: $*" >&2
  exit 64
}

fail() {
  echo "wren-linux-sign: step $STEP failed: $*" >&2
  exit 1
}

step() {
  STEP=$1
  echo "wren-linux-sign: step $1: $2"
}

RC=0
OUTTXT=
capture() {
  RC=0
  OUTTXT=$("$@" 2>&1) || RC=$?
}

has_re() {
  LC_ALL=C grep -Eq -e "$2" <<<"$1"
}

has_ire() {
  LC_ALL=C grep -Eiq -e "$2" <<<"$1"
}

norm_fpr() {
  printf '%s' "$1" | tr 'a-f' 'A-F' | tr -d ' '
}

hex_lower() {
  printf '%s' "$1" | tr 'A-F' 'a-f'
}

check_fpr() { # VALUE NAME
  local f
  f=$(norm_fpr "$1")
  if [[ ! "$f" =~ ^[0-9A-F]{40}$ ]]; then
    die "$2 must be 40 hexadecimal characters"
  fi
  printf '%s\n' "$f"
}

abs_path() {
  case $1 in
    /*) printf '%s\n' "$1" ;;
    *) printf '%s/%s\n' "$PWD" "$1" ;;
  esac
}

resolve_dir() {
  local rd rd_rest
  rd=$1
  rd_rest=
  while [ ! -d "$rd" ] && [ "$rd" != / ]; do
    rd_rest=/$(basename "$rd")$rd_rest
    rd=$(dirname "$rd")
  done
  rd=$(cd "$rd" && pwd -P) || return 1
  if [ "$rd" = / ]; then
    printf '%s\n' "$rd_rest"
  else
    printf '%s%s\n' "$rd" "$rd_rest"
  fi
}

# --------------------------------------------------------------------------------------------
# P0: arguments and environment. Checked before the Linux OS check so argument refusals work
# consistently everywhere. Nothing is created.
# --------------------------------------------------------------------------------------------

[ "$#" -ge 1 ] || usage
MODE=$1
shift
case $MODE in
  sign | verify) ;;
  *) usage ;;
esac

DEB=
RPM=
VERSION=
CI_SUMS=
PLAN_ONLY=0
REPO_DIR=
PUBKEY=
FPR_ARG=
SUBKEY_FPR_ARG=
SUITE=${WREN_LINUX_APT_SUITE:-stable}
COMPONENT=${WREN_LINUX_APT_COMPONENT:-main}
ORIGIN=${WREN_LINUX_APT_ORIGIN:-Wren}
LABEL=${WREN_LINUX_APT_LABEL:-Wren}

while [ "$#" -gt 0 ]; do
  case $1 in
    --deb | --rpm | --version | --ci-sums | --repo-dir | --pubkey | --fingerprint | --subkey-fingerprint | --suite | --component)
      [ "$#" -ge 2 ] || die "$1 needs a value"
      case $1 in
        --deb) DEB=$2 ;;
        --rpm) RPM=$2 ;;
        --version) VERSION=$2 ;;
        --ci-sums) CI_SUMS=$2 ;;
        --repo-dir) REPO_DIR=$2 ;;
        --pubkey) PUBKEY=$2 ;;
        --fingerprint) FPR_ARG=$2 ;;
        --subkey-fingerprint) SUBKEY_FPR_ARG=$2 ;;
        --suite) SUITE=$2 ;;
        --component) COMPONENT=$2 ;;
      esac
      shift 2
      ;;
    --plan-only)
      [ "$MODE" = sign ] || die "--plan-only belongs to sign"
      PLAN_ONLY=1
      shift
      ;;
    -h | --help)
      usage
      ;;
    *)
      die "unknown argument: $1"
      ;;
  esac
done

# Version rule matches packaging/linux/build.sh.
if ! [[ "$VERSION" =~ ^[0-9]+(\.[0-9]+)*$ ]]; then
  die "bad --version: must be digits and dots, for example 1.2.3"
fi

# Safe apt metadata identifiers.
if ! [[ "$SUITE" =~ ^[A-Za-z0-9._-]+$ ]]; then
  die "bad apt suite '$SUITE' (letters, digits, '.', '_', '-' only)"
fi
if ! [[ "$COMPONENT" =~ ^[A-Za-z0-9._-]+$ ]]; then
  die "bad apt component '$COMPONENT' (letters, digits, '.', '_', '-' only)"
fi
if [ -z "$ORIGIN" ] || [ "$(printf '%s' "$ORIGIN" | LC_ALL=C tr -d '[:cntrl:]')" != "$ORIGIN" ]; then
  die "WREN_LINUX_APT_ORIGIN must be non-empty single-line printable text"
fi
if [ -z "$LABEL" ] || [ "$(printf '%s' "$LABEL" | LC_ALL=C tr -d '[:cntrl:]')" != "$LABEL" ]; then
  die "WREN_LINUX_APT_LABEL must be non-empty single-line printable text"
fi

FPR=
SUBKEY_FPR=
OUT=
OUT_GIVEN=${WREN_LINUX_SIGN_OUT:-$ROOT/dist/linux-signed}

if [ "$MODE" = sign ]; then
  [ -z "$REPO_DIR" ] || die "--repo-dir belongs to verify"
  [ -z "$PUBKEY" ] || die "--pubkey belongs to verify (set WREN_LINUX_SIGN_PUBKEY for sign)"
  [ -z "$FPR_ARG" ] || die "--fingerprint belongs to verify (set WREN_LINUX_SIGN_FPR for sign)"
  [ -z "$SUBKEY_FPR_ARG" ] || die "--subkey-fingerprint belongs to verify (set WREN_LINUX_SIGN_SUBKEY_FPR for sign)"

  [ -n "$DEB" ] || die "missing --deb"
  [ -n "$RPM" ] || die "missing --rpm"
  [ -n "$CI_SUMS" ] || die "sign requires --ci-sums (CI's linux-x86_64 SHA256SUMS)"
  [ -n "${WREN_LINUX_SIGN_FPR:-}" ] || die "WREN_LINUX_SIGN_FPR is not set"
  FPR=$(check_fpr "$WREN_LINUX_SIGN_FPR" WREN_LINUX_SIGN_FPR)
  if [ -n "${WREN_LINUX_SIGN_SUBKEY_FPR:-}" ]; then
    SUBKEY_FPR=$(check_fpr "$WREN_LINUX_SIGN_SUBKEY_FPR" WREN_LINUX_SIGN_SUBKEY_FPR)
  fi
  if [ -n "${WREN_LINUX_SIGN_PUBKEY:-}" ]; then
    PUBKEY=$WREN_LINUX_SIGN_PUBKEY
    if [ ! -f "$PUBKEY" ] || [ ! -r "$PUBKEY" ]; then die "cannot read WREN_LINUX_SIGN_PUBKEY: $PUBKEY"; fi
  fi

  if [ ! -f "$DEB" ] || [ ! -r "$DEB" ]; then die "cannot read --deb: $DEB"; fi
  if [ ! -f "$RPM" ] || [ ! -r "$RPM" ]; then die "cannot read --rpm: $RPM"; fi
  if [ ! -f "$CI_SUMS" ] || [ ! -r "$CI_SUMS" ]; then die "cannot read --ci-sums: $CI_SUMS"; fi

  case $DEB$RPM$CI_SUMS$OUT_GIVEN in *[[:cntrl:]]*) die "a path holds a control character" ;; esac

  OUT=$(abs_path "$OUT_GIVEN")
  OUT=$(resolve_dir "$OUT") || die "cannot resolve the output folder"
  if [ -e "$OUT" ]; then
    if [ ! -d "$OUT" ] || [ -n "$(ls -A "$OUT")" ]; then
      die "the output folder exists and is not empty: $OUT"
    fi
  fi

  # --ci-sums must be CI's own independent hash list, never a file in the package folder.
  for _pkg_path in "$DEB" "$RPM"; do
    _pkg_dir_raw=$(dirname "$_pkg_path")
    for _cs_f in "$_pkg_dir_raw"/*; do
      if [ -e "$_cs_f" ] && [ "$CI_SUMS" -ef "$_cs_f" ]; then
        die "--ci-sums must not be a file of the package folder (it must be CI's own list)"
      fi
    done
  done
else
  [ -z "$DEB" ] || die "--deb belongs to sign"
  [ -z "$RPM" ] || die "--rpm belongs to sign"
  [ -n "$REPO_DIR" ] || die "missing --repo-dir"
  [ -n "$PUBKEY" ] || die "missing --pubkey"
  [ -n "$FPR_ARG" ] || die "missing --fingerprint"
  FPR=$(check_fpr "$FPR_ARG" --fingerprint)
  if [ -n "$SUBKEY_FPR_ARG" ]; then
    SUBKEY_FPR=$(check_fpr "$SUBKEY_FPR_ARG" --subkey-fingerprint)
  fi
  [ -d "$REPO_DIR" ] || die "no such --repo-dir: $REPO_DIR"
  if [ ! -f "$PUBKEY" ] || [ ! -r "$PUBKEY" ]; then die "cannot read --pubkey: $PUBKEY"; fi
  if [ -n "$CI_SUMS" ]; then
    if [ ! -f "$CI_SUMS" ] || [ ! -r "$CI_SUMS" ]; then die "cannot read --ci-sums: $CI_SUMS"; fi
  fi
  case $REPO_DIR$PUBKEY$CI_SUMS in *[[:cntrl:]]*) die "a path holds a control character" ;; esac
fi

[ "$(uname -s)" = Linux ] || die "this script runs on Linux only"

# --------------------------------------------------------------------------------------------
# P0 (Linux): verify ownership and permissions on the checkout and every helper before sourcing.
# --------------------------------------------------------------------------------------------

owner_ok() { # PATH: owned by current user, not writable by group or others
  local oo uid mode
  oo=$(stat -c '%u %a' "$1") || return 1
  uid=${oo%% *}
  mode=${oo#* }
  [ "$uid" = "$(id -u)" ] || return 1
  [ $((8#$mode & 8#022)) -eq 0 ]
}

for _own in "$ROOT" "$THIS" "$ROOT/packaging" "$LINUX" "$LINUX/test" \
  "$LINUX/test/expected-files.txt" "$ROOT/packaging/repro" "$ROOT/packaging/repro/lib.sh"; do
  owner_ok "$_own" || die "not owned by the current user, or writable by group or others: $_own"
done

# shellcheck source=packaging/repro/lib.sh
. "$ROOT/packaging/repro/lib.sh"

# Check required external tools on PATH.
require_tool() {
  command -v "$1" >/dev/null 2>&1 || die "required tool not found on PATH: $1"
}
for _tool in awk sed grep sort cut tr gzip tar mktemp stat sha256sum sha512sum gpg gpgv dpkg-deb rpm rpm2cpio cpio; do
  require_tool "$_tool"
done
if [ "$MODE" = sign ]; then
  require_tool rpmsign
  require_tool createrepo_c
fi

GPG=$(command -v gpg)
GPGV=$(command -v gpgv)
DPKG_DEB=$(command -v dpkg-deb)
RPM_BIN=$(command -v rpm)
RPM2CPIO=$(command -v rpm2cpio)
CPIO=$(command -v cpio)
RPMSIGN=$(command -v rpmsign 2>/dev/null || true)
CREATEREPO=$(command -v createrepo_c 2>/dev/null || true)

if [ "$MODE" = sign ]; then
  DEB=$(cd "$(dirname "$DEB")" && pwd -P)/$(basename "$DEB")
  RPM=$(cd "$(dirname "$RPM")" && pwd -P)/$(basename "$RPM")
  CI_SUMS=$(cd "$(dirname "$CI_SUMS")" && pwd -P)/$(basename "$CI_SUMS")
  DEB_DIR=$(dirname "$DEB")
  RPM_DIR=$(dirname "$RPM")
  if [ -n "$PUBKEY" ]; then
    PUBKEY=$(cd "$(dirname "$PUBKEY")" && pwd -P)/$(basename "$PUBKEY")
  fi
  # Unsigned inputs must come from the separate build account, never inside the signing checkout.
  case $DEB in "$ROOT"/*) die "--deb lies under the checkout of this script; use the build account's output" ;; esac
  case $RPM in "$ROOT"/*) die "--rpm lies under the checkout of this script; use the build account's output" ;; esac
  case $DEB in "$OUT"/*) die "--deb lies under the output folder" ;; esac
  case $RPM in "$OUT"/*) die "--rpm lies under the output folder" ;; esac

  GPG_HOME_RAW=${GNUPGHOME:-${HOME:?}/.gnupg}
  [ -d "$GPG_HOME_RAW" ] || die "GnuPG home folder does not exist: $GPG_HOME_RAW"
  GPG_HOME=$(cd "$GPG_HOME_RAW" && pwd -P)
else
  REPO_DIR=$(cd "$REPO_DIR" && pwd -P)
  PUBKEY=$(cd "$(dirname "$PUBKEY")" && pwd -P)/$(basename "$PUBKEY")
  if [ -n "$CI_SUMS" ]; then
    CI_SUMS=$(cd "$(dirname "$CI_SUMS")" && pwd -P)/$(basename "$CI_SUMS")
  fi
fi

# --------------------------------------------------------------------------------------------
# P1: isolated work directory and shared verification helpers.
# --------------------------------------------------------------------------------------------

umask 022
WORK=$(mktemp -d)
WORK=$(cd "$WORK" && pwd -P)
trap 'rm -rf "$WORK"' EXIT

REC=$WORK/sign-record.txt
: >"$REC"

rec() {
  local r
  r=$*
  r=${r//"$WORK"/<work>}
  if [ -n "${OUT:-}" ]; then r=${r//"$OUT"/<out>}; fi
  if [ -n "${DEB_DIR:-}" ]; then r=${r//"$DEB_DIR"/<in-deb>}; fi
  if [ -n "${RPM_DIR:-}" ]; then r=${r//"$RPM_DIR"/<in-rpm>}; fi
  if [ -n "${REPO_DIR:-}" ]; then r=${r//"$REPO_DIR"/<repo>}; fi
  printf '%s\n' "$r" >>"$REC"
}

hash512_of() {
  [ -f "$1" ] && [ -r "$1" ] || return 1
  local h
  h=$(sha512sum <"$1" | cut -d' ' -f1) || return 1
  [[ "$h" =~ ^[0-9a-f]{128}$ ]] || return 1
  printf '%s\n' "$h"
}

hash_or_die() {
  hash_of "$1" || $ERRFN "cannot compute SHA-256 of $1"
}

# Parse a SHA256SUMS file and return the hash for a single named entry (must appear exactly once).
lookup_sum_strict() { # SUMS_FILE ENTRY_NAME
  local res count
  res=$(awk -v target="$2" '
    /^[[:space:]]*$/ { next }
    {
      h = tolower(substr($0, 1, 64))
      if (length(h) != 64 || h !~ /^[0-9a-f]+$/) { exit 2 }
      rest = substr($0, 65)
      if (rest !~ /^[ \t]+\*?[^ \t]/) { exit 2 }
      sub(/^[ \t]+\*?/, "", rest)
      sub(/[ \t\r]+$/, "", rest)
      if (rest == target) { print h }
    }
  ' "$1") || return 1
  count=$(printf '%s\n' "$res" | awk 'NF { c++ } END { print c + 0 }')
  [ "$count" -eq 1 ] || return 1
  printf '%s\n' "$res"
}

# Build sorted expected-files list (mode + path) from packaging/linux/test/expected-files.txt.
EXPECTED_LIST=$WORK/expected-files.norm
awk '!/^[[:space:]]*(#|$)/ { printf "%s %s\n", $1, $3 }' "$LINUX/test/expected-files.txt" \
  | LC_ALL=C sort >"$EXPECTED_LIST"
[ -s "$EXPECTED_LIST" ] || die "expected-files.txt is empty"

# Inspect an unpacked root tree (excluding DEBIAN/) against expected-files.txt.
# Refuses symlinks, special files, missing files, extra files, or mode mismatches.
check_unpacked_tree() { # UNPACK_DIR LABEL
  local dir label bad_nodes actual_list
  dir=$1
  label=$2
  bad_nodes=$(find "$dir" \( ! -type d ! -type f \) -print)
  if [ -n "$bad_nodes" ]; then
    $ERRFN "$label contains symlinks or special files: $bad_nodes"
  fi
  actual_list=$WORK/actual-files.norm
  find "$dir" -path "$dir/DEBIAN" -prune -o -type f -print \
    | while IFS= read -r f; do
        printf '%s /%s\n' "$(stat -c '%a' "$f")" "${f#"$dir"/}"
      done \
    | LC_ALL=C sort >"$actual_list"
  if ! cmp -s "$EXPECTED_LIST" "$actual_list"; then
    diff -u "$EXPECTED_LIST" "$actual_list" >&2 || true
    $ERRFN "$label file list or modes differ from packaging/linux/test/expected-files.txt"
  fi
}

# Inspect a .deb: unpacks into OUT_DIR, checks control metadata and file list, sets OUT_WREN_HASH.
inspect_deb() { # DEB_FILE UNPACK_DIR
  local deb unpack pkg ver arch
  deb=$1
  unpack=$2
  rm -rf "$unpack"
  capture "$DPKG_DEB" -R "$deb" "$unpack"
  [ "$RC" -eq 0 ] || { printf '%s\n' "$OUTTXT" >&2; $ERRFN "dpkg-deb -R failed on $deb"; }
  pkg=$("$DPKG_DEB" -f "$deb" Package 2>/dev/null || true)
  ver=$("$DPKG_DEB" -f "$deb" Version 2>/dev/null || true)
  arch=$("$DPKG_DEB" -f "$deb" Architecture 2>/dev/null || true)
  [ "$pkg" = wren ] || $ERRFN "deb Package is '$pkg', expected 'wren'"
  [ "$ver" = "$VERSION" ] || $ERRFN "deb Version is '$ver', expected '$VERSION'"
  [ "$arch" = amd64 ] || $ERRFN "deb Architecture is '$arch', expected 'amd64'"
  check_unpacked_tree "$unpack" "deb $(basename "$deb")"
  [ -f "$unpack/usr/bin/wren" ] || $ERRFN "deb has no /usr/bin/wren"
  DEB_WREN_HASH=$(hash_or_die "$unpack/usr/bin/wren")
}

# Inspect an .rpm: unpacks into OUT_DIR, checks header metadata and file list, sets RPM_WREN_HASH.
inspect_rpm() { # RPM_FILE UNPACK_DIR MODE(unsigned|signed) [RPMDB]
  local rpm unpack kind rpmdb meta name ver rel arch
  rpm=$1
  unpack=$2
  kind=$3
  rpmdb=${4:-}
  rm -rf "$unpack"
  mkdir -p "$unpack"
  if [ "$kind" = unsigned ]; then
    capture "$RPM_BIN" --nosignature -qp --qf '%{NAME}\t%{VERSION}\t%{RELEASE}\t%{ARCH}' "$rpm"
  else
    capture "$RPM_BIN" --dbpath "$rpmdb" -qp --qf '%{NAME}\t%{VERSION}\t%{RELEASE}\t%{ARCH}' "$rpm"
  fi
  [ "$RC" -eq 0 ] || { printf '%s\n' "$OUTTXT" >&2; $ERRFN "rpm -qp failed on $rpm"; }
  meta=$OUTTXT
  IFS=$'\t' read -r name ver rel arch <<<"$meta"
  [ "$name" = wren ] || $ERRFN "rpm Name is '$name', expected 'wren'"
  [ "$ver" = "$VERSION" ] || $ERRFN "rpm Version is '$ver', expected '$VERSION'"
  [ "$rel" = 1 ] || $ERRFN "rpm Release is '$rel', expected '1'"
  [ "$arch" = x86_64 ] || $ERRFN "rpm Arch is '$arch', expected 'x86_64'"
  if ! "$RPM2CPIO" "$rpm" | (cd "$unpack" && "$CPIO" -idmu --quiet); then
    $ERRFN "failed to extract payload from rpm $(basename "$rpm")"
  fi
  check_unpacked_tree "$unpack" "rpm $(basename "$rpm")"
  [ -f "$unpack/usr/bin/wren" ] || $ERRFN "rpm has no /usr/bin/wren"
  RPM_WREN_HASH=$(hash_or_die "$unpack/usr/bin/wren")
}

# Verify a public key file (.asc) contains exactly 1 primary key matching PIN_FPR and build an
# isolated dearmored keyring at OUT_GPG plus an isolated RPM DB at OUT_RPMDB.
# Also populates PUB_SIGN_KEYIDS (newline-separated 40-hex signing key/subkey fingerprints).
prepare_verified_pubkey() { # PUBKEY_ASC PIN_FPR PIN_SUBKEY_FPR OUT_GPG OUT_RPMDB
  local pub_asc pin_fpr pin_sub out_gpg out_rpmdb tmp_home pub_fprs pub_count valid_sign_fprs
  pub_asc=$1
  pin_fpr=$2
  pin_sub=$3
  out_gpg=$4
  out_rpmdb=$5
  tmp_home=$WORK/verify-gnupg
  rm -rf "$tmp_home" "$out_rpmdb"
  mkdir -p "$tmp_home" "$out_rpmdb"
  chmod 0700 "$tmp_home"

  capture env GNUPGHOME="$tmp_home" "$GPG" --batch --no-tty --quiet --import "$pub_asc"
  [ "$RC" -eq 0 ] || { printf '%s\n' "$OUTTXT" >&2; $ERRFN "gpg failed to import public key $pub_asc"; }

  capture env GNUPGHOME="$tmp_home" "$GPG" --batch --no-tty --with-colons --list-keys --with-fingerprint --with-subkey-fingerprints
  [ "$RC" -eq 0 ] || { printf '%s\n' "$OUTTXT" >&2; $ERRFN "gpg failed to inspect imported public key"; }

  pub_fprs=$(awk -F: '
    $1 == "pub" { want = 1; next }
    $1 == "sub" { want = 0; next }
    $1 == "fpr" && want == 1 { print toupper($10); want = 0 }
  ' <<<"$OUTTXT")
  pub_count=$(printf '%s\n' "$pub_fprs" | awk 'NF { c++ } END { print c + 0 }')
  [ "$pub_count" -eq 1 ] || $ERRFN "public key must contain exactly 1 primary OpenPGP key (found $pub_count)"
  [ "$pub_fprs" = "$pin_fpr" ] || $ERRFN "public key primary fingerprint ($pub_fprs) does not match pinned fingerprint ($pin_fpr)"

  # Check primary key is not expired/revoked/disabled and collect active signing key(s).
  if awk -F: '$1 == "pub" && ($2 == "e" || $2 == "r" || $2 == "d") { found = 1 } END { exit !found }' <<<"$OUTTXT"; then
    $ERRFN "primary OpenPGP key $pin_fpr is expired, revoked, or disabled"
  fi

  valid_sign_fprs=$(awk -F: '
    $1 == "pub" || $1 == "sub" {
      rec_type = $1
      rec_trust = $2
      rec_caps = $12
      want_fpr = 1
      next
    }
    $1 == "fpr" && want_fpr == 1 {
      want_fpr = 0
      if (rec_trust != "e" && rec_trust != "r" && rec_trust != "d" && index(rec_caps, "s") > 0) {
        print rec_type ":" toupper($10)
      }
    }
  ' <<<"$OUTTXT")

  if [ -z "$valid_sign_fprs" ]; then
    $ERRFN "OpenPGP key $pin_fpr has no active [S] signing key or subkey"
  fi
  if [ -n "$pin_sub" ]; then
    if ! grep -Fq ":$pin_sub" <<<"$valid_sign_fprs"; then
      $ERRFN "pinned signing subkey $pin_sub is not an active [S] key under primary $pin_fpr"
    fi
  fi
  PUB_SIGN_ENTRIES=$valid_sign_fprs

  # Dearmor into binary keyring for gpgv (gpgv requires unarmored binary keyrings).
  capture "$GPG" --batch --no-tty --yes --dearmor -o "$out_gpg" "$pub_asc"
  [ "$RC" -eq 0 ] || { printf '%s\n' "$OUTTXT" >&2; $ERRFN "gpg --dearmor failed on public key"; }

  # Import ONLY this verified public key into the isolated RPM DB.
  capture "$RPM_BIN" --dbpath "$out_rpmdb" --import "$pub_asc"
  [ "$RC" -eq 0 ] || { printf '%s\n' "$OUTTXT" >&2; $ERRFN "rpm --import failed on public key"; }
}

# Verify a detached signature or clearsigned file with gpgv against the pinned keyring & fingerprint.
# Usage: verify_gpgv_sig KEYRING PIN_FPR PIN_SUBKEY MODE(detached|clearsign) SIG_FILE [DATA_FILE|OUT_BODY]
verify_gpgv_sig() {
  local keyring pin_fpr pin_sub kind sig target status_file sig_primary sig_key sig_hash
  keyring=$1
  pin_fpr=$2
  pin_sub=$3
  kind=$4
  sig=$5
  target=$6
  status_file=$WORK/gpgv-status.txt
  rm -f "$status_file"

  if [ "$kind" = detached ]; then
    RC=0
    OUTTXT=$("$GPGV" --keyring "$keyring" --status-fd 3 "$sig" "$target" 3>"$status_file" 2>&1) || RC=$?
  else
    rm -f "$target"
    RC=0
    OUTTXT=$("$GPGV" --keyring "$keyring" --status-fd 3 --output "$target" "$sig" 3>"$status_file" 2>&1) || RC=$?
  fi
  if [ "$RC" -ne 0 ]; then
    printf '%s\n' "$OUTTXT" >&2
    $ERRFN "gpgv verification failed for $(basename "$sig")"
  fi
  [ -f "$status_file" ] || $ERRFN "gpgv wrote no status output for $(basename "$sig")"

  if LC_ALL=C grep -Eq '^\[GNUPG:\] (BADSIG|ERRSIG|EXPSIG|EXPKEYSIG|REVKEYSIG|NO_PUBKEY)( |$)' "$status_file"; then
    cat "$status_file" >&2
    $ERRFN "OpenPGP signature status is not clean for $(basename "$sig")"
  fi
  if ! LC_ALL=C grep -q '^\[GNUPG:\] GOODSIG ' "$status_file"; then
    cat "$status_file" >&2
    $ERRFN "OpenPGP verification lacked GOODSIG for $(basename "$sig")"
  fi
  sig_key=$(awk '$1 == "[GNUPG:]" && $2 == "VALIDSIG" { print toupper($3); exit 0 }' "$status_file")
  sig_hash=$(awk '$1 == "[GNUPG:]" && $2 == "VALIDSIG" { print $10; exit 0 }' "$status_file")
  sig_primary=$(awk '
    $1 == "[GNUPG:]" && $2 == "VALIDSIG" {
      if (NF >= 12 && $12 != "") { print toupper($12) } else { print toupper($3) }
      exit 0
    }
  ' "$status_file")

  if [ "$sig_primary" != "$pin_fpr" ]; then
    $ERRFN "$(basename "$sig") was signed by primary '${sig_primary:-<none>}', expected pinned '$pin_fpr'"
  fi
  if [ -n "$pin_sub" ] && [ "$sig_key" != "$pin_sub" ]; then
    $ERRFN "$(basename "$sig") was signed by key '${sig_key:-<none>}', expected pinned subkey '$pin_sub'"
  fi
  case $sig_hash in
    8 | 9 | 10) ;; # SHA256, SHA384, SHA512
    *) $ERRFN "$(basename "$sig") used weak or unexpected digest algorithm '$sig_hash' (require SHA-256 or stronger)" ;;
  esac
  rec "gpgv OK: $(basename "$sig") primary=$sig_primary key=$sig_key digest_algo=$sig_hash"
}

# Verify a signed RPM against the isolated RPM DB containing ONLY the pinned public key.
verify_signed_rpm() { # RPM_FILE RPMDB EXPECTED_KEY_FPRS_NEWLINE
  local rpm rpmdb key_fprs matched kf k8 k16
  rpm=$1
  rpmdb=$2
  key_fprs=$3
  capture "$RPM_BIN" --dbpath "$rpmdb" -Kv "$rpm"
  if [ "$RC" -ne 0 ]; then
    printf '%s\n' "$OUTTXT" >&2
    $ERRFN "rpm -Kv failed on $(basename "$rpm")"
  fi
  if has_ire "$OUTTXT" '(NOT OK|NOKEY|MISSING KEYS|BAD)'; then
    printf '%s\n' "$OUTTXT" >&2
    $ERRFN "rpm -Kv reported bad or missing key on $(basename "$rpm")"
  fi
  if ! has_ire "$OUTTXT" 'Header .*signature.*: OK'; then
    printf '%s\n' "$OUTTXT" >&2
    $ERRFN "rpm -Kv did not confirm a verified Header OpenPGP signature on $(basename "$rpm")"
  fi
  if ! has_ire "$OUTTXT" 'SHA256 digest: OK'; then
    printf '%s\n' "$OUTTXT" >&2
    $ERRFN "rpm -Kv did not confirm SHA256 digest OK on $(basename "$rpm")"
  fi
  matched=0
  while IFS= read -r kf; do
    [ -n "$kf" ] || continue
    kf=$(hex_lower "$kf")
    k8=${kf:32:8}
    k16=${kf:24:16}
    if has_ire "$OUTTXT" "Header .*signature.*key ID (${k16}|${k8}).*: OK"; then
      matched=1
      break
    fi
  done <<<"$key_fprs"
  if [ "$matched" -ne 1 ]; then
    printf '%s\n' "$OUTTXT" >&2
    $ERRFN "rpm -Kv signature key ID did not match pinned key(s) on $(basename "$rpm")"
  fi
  rec "rpm -Kv OK: $(basename "$rpm")"
  rec "$OUTTXT"
}

# Verify the complete signed repository tree (used both at the end of `sign` and by `verify`).
verify_repo_tree() { # REPO_ROOT PUBKEY_ASC PIN_FPR PIN_SUBKEY VER_CI_SUMS
  local repo pub_asc pin_fpr pin_sub ci_sums
  local keyring rpmdb key_fprs
  local deb_rel deb_file rpm_rel rpm_file
  local apt_dist rel_file rel_gpg inrel pkgs pkgs_gz repomd repomd_asc
  local expected_deb_sha256 expected_deb_sha512 expected_deb_size
  local actual_deb_sha256 actual_deb_sha512 actual_deb_size
  local rel_entries parsed_repomd data_count f_hash f_size f_path actual_h actual_s
  local ci_wren_hash
  repo=$1
  pub_asc=$2
  pin_fpr=$3
  pin_sub=$4
  ci_sums=$5

  keyring=$WORK/verify.gpg
  rpmdb=$WORK/verify-rpmdb
  prepare_verified_pubkey "$pub_asc" "$pin_fpr" "$pin_sub" "$keyring" "$rpmdb"

  if [ -n "$pin_sub" ]; then
    key_fprs=$pin_sub
  else
    key_fprs=$(awk -F: '{ print $2 }' <<<"$PUB_SIGN_ENTRIES")
  fi

  # 1. Published keyring files must match the pinned public key.
  [ -f "$repo/wren-archive-keyring.asc" ] || $ERRFN "missing wren-archive-keyring.asc in repository"
  [ -f "$repo/wren-archive-keyring.gpg" ] || $ERRFN "missing wren-archive-keyring.gpg in repository"
  local pub_check_gpg=$WORK/repo-key-check.gpg
  local pub_check_rpmdb=$WORK/repo-key-rpmdb
  prepare_verified_pubkey "$repo/wren-archive-keyring.asc" "$pin_fpr" "$pin_sub" "$pub_check_gpg" "$pub_check_rpmdb"
  # Re-verify dearmored keyring exports the same single primary key fingerprint.
  local bin_home=$WORK/bin-key-check
  rm -rf "$bin_home"
  mkdir -p "$bin_home"
  chmod 0700 "$bin_home"
  capture env GNUPGHOME="$bin_home" "$GPG" --batch --no-tty --quiet --import "$repo/wren-archive-keyring.gpg"
  [ "$RC" -eq 0 ] || $ERRFN "wren-archive-keyring.gpg is not a valid binary OpenPGP keyring"
  capture env GNUPGHOME="$bin_home" "$GPG" --batch --no-tty --with-colons --list-keys --with-fingerprint
  local bin_fprs
  bin_fprs=$(awk -F: '$1 == "pub" { want = 1; next } $1 == "sub" { want = 0; next } $1 == "fpr" && want == 1 { print toupper($10); want = 0 }' <<<"$OUTTXT")
  [ "$bin_fprs" = "$pin_fpr" ] || $ERRFN "wren-archive-keyring.gpg primary fingerprint ($bin_fprs) does not match pinned ($pin_fpr)"

  # 2. Verify APT signatures (Release.gpg + InRelease) and metadata chain to .deb.
  deb_rel="pool/${COMPONENT}/w/wren/wren_${VERSION}_amd64.deb"
  deb_file="$repo/apt/$deb_rel"
  apt_dist="$repo/apt/dists/$SUITE"
  rel_file="$apt_dist/Release"
  rel_gpg="$apt_dist/Release.gpg"
  inrel="$apt_dist/InRelease"
  pkgs="$apt_dist/$COMPONENT/binary-amd64/Packages"
  pkgs_gz="$apt_dist/$COMPONENT/binary-amd64/Packages.gz"

  for _req in "$deb_file" "$rel_file" "$rel_gpg" "$inrel" "$pkgs" "$pkgs_gz"; do
    [ -f "$_req" ] || $ERRFN "missing expected apt file: ${_req#"$repo"/}"
  done

  verify_gpgv_sig "$keyring" "$pin_fpr" "$pin_sub" detached "$rel_gpg" "$rel_file"
  verify_gpgv_sig "$keyring" "$pin_fpr" "$pin_sub" clearsign "$inrel" "$WORK/inrelease-body.txt"
  if ! cmp -s "$rel_file" "$WORK/inrelease-body.txt"; then
    $ERRFN "signed body of InRelease differs from Release"
  fi

  # Verify every SHA256 and SHA512 line in Release matches the file on disk.
  rel_entries=$WORK/release-entries.txt
  awk '
    /^SHA256:$/ { sec = "sha256"; next }
    /^SHA512:$/ { sec = "sha512"; next }
    /^[^ ]/     { sec = ""; next }
    sec != "" && /^ / {
      print sec " " $1 " " $2 " " $3
    }
  ' "$rel_file" >"$rel_entries"

  local seen_pkgs_256=0 seen_pkgs_gz_256=0 seen_pkgs_512=0 seen_pkgs_gz_512=0
  local r_algo
  while IFS=' ' read -r r_algo f_hash f_size f_path; do
    [ -n "$r_algo" ] || continue
    case $f_path in
      /* | *..* | '') $ERRFN "unsafe path in Release: $f_path" ;;
    esac
    [ -f "$apt_dist/$f_path" ] || $ERRFN "Release references missing file: $f_path"
    actual_s=$(stat -c '%s' "$apt_dist/$f_path")
    [ "$actual_s" = "$f_size" ] || $ERRFN "Release size mismatch for $f_path (expected $f_size, got $actual_s)"
    if [ "$r_algo" = sha256 ]; then
      actual_h=$(hash_or_die "$apt_dist/$f_path")
      [ "$actual_h" = "$f_hash" ] || $ERRFN "Release SHA256 mismatch for $f_path"
      [ "$f_path" = "${COMPONENT}/binary-amd64/Packages" ] && seen_pkgs_256=1
      [ "$f_path" = "${COMPONENT}/binary-amd64/Packages.gz" ] && seen_pkgs_gz_256=1
    else
      actual_h=$(hash512_of "$apt_dist/$f_path") || $ERRFN "cannot compute SHA-512 of $f_path"
      [ "$actual_h" = "$f_hash" ] || $ERRFN "Release SHA512 mismatch for $f_path"
      [ "$f_path" = "${COMPONENT}/binary-amd64/Packages" ] && seen_pkgs_512=1
      [ "$f_path" = "${COMPONENT}/binary-amd64/Packages.gz" ] && seen_pkgs_gz_512=1
    fi
  done <"$rel_entries"
  if [ "$seen_pkgs_256" -ne 1 ] || [ "$seen_pkgs_gz_256" -ne 1 ] || [ "$seen_pkgs_512" -ne 1 ] || [ "$seen_pkgs_gz_512" -ne 1 ]; then
    $ERRFN "Release is missing SHA256/SHA512 entries for Packages or Packages.gz"
  fi

  gzip -dc "$pkgs_gz" >"$WORK/packages-gunzip"
  cmp -s "$pkgs" "$WORK/packages-gunzip" || $ERRFN "Packages.gz does not decompress to Packages"

  local pkg_filename
  pkg_filename=$(awk -F': ' '$1 == "Filename" { print $2; exit }' "$pkgs")
  expected_deb_size=$(awk -F': ' '$1 == "Size" { print $2; exit }' "$pkgs")
  expected_deb_sha256=$(awk -F': ' '$1 == "SHA256" { print $2; exit }' "$pkgs")
  expected_deb_sha512=$(awk -F': ' '$1 == "SHA512" { print $2; exit }' "$pkgs")
  [ "$pkg_filename" = "$deb_rel" ] || $ERRFN "Packages Filename is '$pkg_filename', expected '$deb_rel'"
  actual_deb_size=$(stat -c '%s' "$deb_file")
  actual_deb_sha256=$(hash_or_die "$deb_file")
  actual_deb_sha512=$(hash512_of "$deb_file") || $ERRFN "cannot compute SHA-512 of $deb_file"
  [ "$actual_deb_size" = "$expected_deb_size" ] || $ERRFN "Packages Size does not match .deb"
  [ "$actual_deb_sha256" = "$expected_deb_sha256" ] || $ERRFN "Packages SHA256 does not match .deb"
  [ "$actual_deb_sha512" = "$expected_deb_sha512" ] || $ERRFN "Packages SHA512 does not match .deb"

  # 3. Verify RPM signature, repomd.xml.asc, and repomd.xml metadata checksums.
  rpm_rel="wren-${VERSION}-1.x86_64.rpm"
  rpm_file="$repo/rpm/$rpm_rel"
  repomd="$repo/rpm/repodata/repomd.xml"
  repomd_asc="$repo/rpm/repodata/repomd.xml.asc"
  for _req in "$rpm_file" "$repomd" "$repomd_asc"; do
    [ -f "$_req" ] || $ERRFN "missing expected rpm file: ${_req#"$repo"/}"
  done

  verify_gpgv_sig "$keyring" "$pin_fpr" "$pin_sub" detached "$repomd_asc" "$repomd"
  verify_signed_rpm "$rpm_file" "$rpmdb" "$key_fprs"

  parsed_repomd=$WORK/repomd-entries.txt
  awk '
    /<data[ >]/ { in_data = 1; csum = ""; href = "" }
    in_data && /<checksum type="sha256">/ {
      s = $0
      sub(/^.*<checksum type="sha256">/, "", s)
      sub(/<\/checksum>.*$/, "", s)
      csum = tolower(s)
    }
    in_data && /<location href="/ {
      s = $0
      sub(/^.*<location href="/, "", s)
      sub(/".*$/, "", s)
      href = s
    }
    in_data && /<\/data>/ {
      if (csum == "" || href == "") { exit 2 }
      print csum " " href
      in_data = 0
    }
  ' "$repomd" >"$parsed_repomd" || $ERRFN "failed to parse SHA-256 entries in repomd.xml"

  data_count=$(awk 'NF { c++ } END { print c + 0 }' "$parsed_repomd")
  [ "$data_count" -ge 3 ] || $ERRFN "repomd.xml holds fewer than 3 metadata entries ($data_count)"
  while IFS=' ' read -r f_hash f_path; do
    [ -n "$f_hash" ] || continue
    case $f_path in
      repodata/*) ;;
      *) $ERRFN "unexpected repomd.xml href outside repodata/: $f_path" ;;
    esac
    case $f_path in *..* | /*) $ERRFN "unsafe repomd.xml href: $f_path" ;; esac
    [ -f "$repo/rpm/$f_path" ] || $ERRFN "repomd.xml references missing file: $f_path"
    actual_h=$(hash_or_die "$repo/rpm/$f_path")
    [ "$actual_h" = "$f_hash" ] || $ERRFN "repomd.xml SHA-256 mismatch for $f_path"
  done <"$parsed_repomd"

  # 4. Inspect both published packages' contents and prove /usr/bin/wren parity (and CI parity).
  inspect_deb "$deb_file" "$WORK/v-deb"
  inspect_rpm "$rpm_file" "$WORK/v-rpm" signed "$rpmdb"
  if [ "$DEB_WREN_HASH" != "$RPM_WREN_HASH" ]; then
    $ERRFN "/usr/bin/wren differs between published .deb ($DEB_WREN_HASH) and .rpm ($RPM_WREN_HASH)"
  fi
  if [ -n "$ci_sums" ]; then
    ci_wren_hash=$(lookup_sum_strict "$ci_sums" wren) || $ERRFN "--ci-sums lacks a valid 'wren' entry"
    if [ "$DEB_WREN_HASH" != "$ci_wren_hash" ]; then
      $ERRFN "published /usr/bin/wren ($DEB_WREN_HASH) does NOT match CI ($ci_wren_hash)"
    fi
  fi

  # 5. Verify top-level SHA256SUMS covers every required artifact and matches disk.
  [ -f "$repo/SHA256SUMS" ] || $ERRFN "missing SHA256SUMS in repository root"
  local s_hash s_path
  while IFS= read -r s_line; do
    [ -n "$s_line" ] || continue
    s_hash=${s_line%%  *}
    s_path=${s_line#*  }
    [[ "$s_hash" =~ ^[0-9a-f]{64}$ ]] || $ERRFN "malformed line in SHA256SUMS"
    case $s_path in /* | *..* | '') $ERRFN "unsafe path in SHA256SUMS: $s_path" ;; esac
    [ -f "$repo/$s_path" ] || $ERRFN "SHA256SUMS lists missing file: $s_path"
    actual_h=$(hash_or_die "$repo/$s_path")
    [ "$actual_h" = "$s_hash" ] || $ERRFN "SHA256SUMS mismatch for $s_path"
  done <"$repo/SHA256SUMS"
  for _must in \
    "wren-archive-keyring.asc" \
    "wren-archive-keyring.gpg" \
    "apt/$deb_rel" \
    "apt/dists/$SUITE/Release" \
    "apt/dists/$SUITE/Release.gpg" \
    "apt/dists/$SUITE/InRelease" \
    "rpm/$rpm_rel" \
    "rpm/repodata/repomd.xml" \
    "rpm/repodata/repomd.xml.asc"; do
    lookup_sum_strict "$repo/SHA256SUMS" "$_must" >/dev/null || $ERRFN "SHA256SUMS omits $_must"
  done
}

# ============================================================================================
# VERIFY MODE
# ============================================================================================

if [ "$MODE" = verify ]; then
  ERRFN=fail
  step V1 "verify signed Linux packages and repository metadata"
  verify_repo_tree "$REPO_DIR" "$PUBKEY" "$FPR" "$SUBKEY_FPR" "$CI_SUMS"
  echo "wren-linux-sign: VERIFIED: $REPO_DIR (version $VERSION, primary $FPR)"
  exit 0
fi

# ============================================================================================
# SIGN MODE
# ============================================================================================

ERRFN=die

# P2: copy hash lists once so they cannot change after verification.
step P2 "check input hashes and package contents"
CI_COPY=$WORK/ci-sums.txt
cp "$CI_SUMS" "$CI_COPY" || die "cannot copy --ci-sums"
CI_WREN_HASH=$(lookup_sum_strict "$CI_COPY" wren) || die "--ci-sums lacks a valid 'wren' entry"

DEB_IN_HASH=$(hash_or_die "$DEB")
RPM_IN_HASH=$(hash_or_die "$RPM")
DEB_NAME=$(basename "$DEB")
RPM_NAME=$(basename "$RPM")

# If sibling SHA256SUMS exists beside --deb or --rpm, verify the input matches it.
if [ -f "$DEB_DIR/SHA256SUMS" ]; then
  DEB_SIB_HASH=$(lookup_sum_strict "$DEB_DIR/SHA256SUMS" "$DEB_NAME" 2>/dev/null || true)
  if [ -n "$DEB_SIB_HASH" ] && [ "$DEB_SIB_HASH" != "$DEB_IN_HASH" ]; then
    die "--deb hash ($DEB_IN_HASH) does not match sibling SHA256SUMS ($DEB_SIB_HASH)"
  fi
fi
if [ -f "$RPM_DIR/SHA256SUMS" ]; then
  RPM_SIB_HASH=$(lookup_sum_strict "$RPM_DIR/SHA256SUMS" "$RPM_NAME" 2>/dev/null || true)
  if [ -n "$RPM_SIB_HASH" ] && [ "$RPM_SIB_HASH" != "$RPM_IN_HASH" ]; then
    die "--rpm hash ($RPM_IN_HASH) does not match sibling SHA256SUMS ($RPM_SIB_HASH)"
  fi
fi

# Refuse already-signed input RPM (sign only unsigned builds of build.sh).
EMPTY_RPMDB=$WORK/empty-rpmdb
mkdir -p "$EMPTY_RPMDB"
capture "$RPM_BIN" --dbpath "$EMPTY_RPMDB" -Kv "$RPM"
if has_ire "$OUTTXT" 'signature'; then
  die "--rpm already carries a signature; sign only the unsigned build"
fi

# Unpack and inspect both packages against expected-files.txt and CI's wren hash.
inspect_deb "$DEB" "$WORK/in-deb"
inspect_rpm "$RPM" "$WORK/in-rpm" unsigned
if ! cmp -s "$WORK/in-deb/usr/bin/wren" "$WORK/in-rpm/usr/bin/wren"; then
  die "/usr/bin/wren differs between --deb ($DEB_WREN_HASH) and --rpm ($RPM_WREN_HASH)"
fi
if [ "$DEB_WREN_HASH" != "$CI_WREN_HASH" ]; then
  die "/usr/bin/wren ($DEB_WREN_HASH) does NOT match CI's --ci-sums ($CI_WREN_HASH); do NOT sign"
fi

# P3: verify pinned OpenPGP key in GNUPGHOME and determine exact signing key/subkey fingerprint.
step P3 "verify pinned OpenPGP key"
EXPORTED_PUB=$WORK/exported-pub.asc
rm -f "$EXPORTED_PUB"
capture env GNUPGHOME="$GPG_HOME" "$GPG" --batch --no-tty --yes --armor --export -o "$EXPORTED_PUB" "$FPR"
if [ "$RC" -ne 0 ] || [ ! -s "$EXPORTED_PUB" ] || ! grep -Fq 'BEGIN PGP PUBLIC KEY BLOCK' "$EXPORTED_PUB"; then
  die "primary OpenPGP key $FPR not found in GNUPGHOME"
fi

PREP_GPG=$WORK/prep.gpg
PREP_RPMDB=$WORK/prep-rpmdb
prepare_verified_pubkey "$EXPORTED_PUB" "$FPR" "$SUBKEY_FPR" "$PREP_GPG" "$PREP_RPMDB"

if [ -n "$PUBKEY" ]; then
  PIN_CHECK_GPG=$WORK/pin-pub.gpg
  PIN_CHECK_RPMDB=$WORK/pin-pub-rpmdb
  prepare_verified_pubkey "$PUBKEY" "$FPR" "$SUBKEY_FPR" "$PIN_CHECK_GPG" "$PIN_CHECK_RPMDB"
fi

# Choose the single signing key fingerprint:
# - If WREN_LINUX_SIGN_SUBKEY_FPR is pinned, use it.
# - Else prefer an active [S] subkey (there must be exactly one if multiple exist); fall back to [S] primary.
if [ -n "$SUBKEY_FPR" ]; then
  SIGN_FPR=$SUBKEY_FPR
else
  SUB_CANDIDATES=$(awk -F: '$1 == "sub" { print $2 }' <<<"$PUB_SIGN_ENTRIES")
  SUB_COUNT=$(printf '%s\n' "$SUB_CANDIDATES" | awk 'NF { c++ } END { print c + 0 }')
  if [ "$SUB_COUNT" -eq 1 ]; then
    SIGN_FPR=$SUB_CANDIDATES
  elif [ "$SUB_COUNT" -gt 1 ]; then
    die "multiple active [S] subkeys exist under $FPR; pin one with WREN_LINUX_SIGN_SUBKEY_FPR"
  else
    SIGN_FPR=$(awk -F: '$1 == "pub" { print $2; exit }' <<<"$PUB_SIGN_ENTRIES")
  fi
fi
[ -n "$SIGN_FPR" ] || die "could not determine active signing key fingerprint under $FPR"

# Check secret key stub/key is available in GNUPGHOME for SIGN_FPR.
capture env GNUPGHOME="$GPG_HOME" "$GPG" --batch --no-tty --with-colons --list-secret-keys --with-fingerprint --with-subkey-fingerprints "$FPR"
if [ "$RC" -ne 0 ] || ! grep -Fq ":$SIGN_FPR:" <<<"$OUTTXT"; then
  die "secret key (or smart-card stub) for signing key $SIGN_FPR is not available in GNUPGHOME"
fi

# Print summary.
echo "wren-linux-sign: summary"
echo "  version:          $VERSION"
echo "  unsigned deb:     $DEB_IN_HASH  $DEB_NAME"
echo "  unsigned rpm:     $RPM_IN_HASH  $RPM_NAME"
echo "  /usr/bin/wren:    $DEB_WREN_HASH  (matches CI --ci-sums)"
echo "  primary key fpr:  $FPR"
echo "  signing key fpr:  $SIGN_FPR"
echo "  apt suite/comp:   $SUITE / $COMPONENT (Origin: $ORIGIN, Label: $LABEL)"
echo "  signatures (4):   1) rpm/wren-${VERSION}-1.x86_64.rpm"
echo "                    2) apt/dists/${SUITE}/Release.gpg"
echo "                    3) apt/dists/${SUITE}/InRelease"
echo "                    4) rpm/repodata/repomd.xml.asc"
echo "  expected touches: 4 (on an OpenPGP card with touch policy 'on')"
echo "  output folder:    $OUT"

if [ "$PLAN_ONLY" -eq 1 ]; then
  echo "wren-linux-sign: plan only; nothing signed and nothing written to output"
  exit 0
fi

# Interactive confirmation gate (attended signing, design 8.5).
{ : <"$TTY"; } 2>/dev/null || die "interactive signing requires a terminal ($TTY)"
if [ -c "$TTY" ]; then
  printf 'wren-linux-sign: type yes to sign 4 artefacts with key %s: ' "$SIGN_FPR" >"$TTY" 2>/dev/null || true
else
  printf 'wren-linux-sign: type yes to sign 4 artefacts with key %s: ' "$SIGN_FPR" >&2
fi
ANSWER=
IFS= read -r ANSWER <"$TTY" || ANSWER=
if [ "$ANSWER" != yes ]; then
  echo "wren-linux-sign: aborted (answer was not 'yes'); nothing signed" >&2
  exit 2
fi

# --------------------------------------------------------------------------------------------
# S1 to S5: stage, sign (4 OpenPGP signatures), verify everything, then publish to $OUT.
# --------------------------------------------------------------------------------------------

ERRFN=fail
STAGE=$WORK/stage
PUB_DEB_REL="pool/${COMPONENT}/w/wren/wren_${VERSION}_amd64.deb"
PUB_RPM_REL="wren-${VERSION}-1.x86_64.rpm"
APT_ROOT=$STAGE/apt
APT_DIST=$APT_ROOT/dists/$SUITE
APT_BIN=$APT_DIST/$COMPONENT/binary-amd64
RPM_ROOT=$STAGE/rpm

mkdir -p "$APT_ROOT/pool/$COMPONENT/w/wren" "$APT_BIN" "$RPM_ROOT"

rec "version: $VERSION"
rec "primary_key_fpr: $FPR"
rec "signing_key_fpr: $SIGN_FPR"
rec "unsigned_deb_sha256: $DEB_IN_HASH"
rec "unsigned_rpm_sha256: $RPM_IN_HASH"
rec "wren_binary_sha256: $DEB_WREN_HASH"
rec "gpg_version: $("$GPG" --version | head -n 1)"
rec "rpm_version: $("$RPM_BIN" --version | head -n 1)"

# Export public keyrings into stage.
cp "$EXPORTED_PUB" "$STAGE/wren-archive-keyring.asc"
chmod 0644 "$STAGE/wren-archive-keyring.asc"
cp "$PREP_GPG" "$STAGE/wren-archive-keyring.gpg"
chmod 0644 "$STAGE/wren-archive-keyring.gpg"

# Copy unsigned .deb (stripped of .unsigned; deb integrity is authenticated via signed APT Release).
cp "$DEB" "$APT_ROOT/$PUB_DEB_REL"
chmod 0644 "$APT_ROOT/$PUB_DEB_REL"
cmp -s "$DEB" "$APT_ROOT/$PUB_DEB_REL" || fail "staged .deb differs from input .deb"

# S1: Sign RPM (signature 1 of 4).
step S1 "sign RPM package (1 of 4)"
cp "$RPM" "$RPM_ROOT/$PUB_RPM_REL"
chmod 0644 "$RPM_ROOT/$PUB_RPM_REL"
capture env GNUPGHOME="$GPG_HOME" "$RPMSIGN" \
  --define "_gpg_name ${SIGN_FPR}!" \
  --define "_gpg_path $GPG_HOME" \
  --define "_gpg_digest_algo sha256" \
  --addsign "$RPM_ROOT/$PUB_RPM_REL"
[ "$RC" -eq 0 ] || { printf '%s\n' "$OUTTXT" >&2; fail "rpmsign --addsign failed"; }

# Immediately prove RPM signature checks out AND payload /usr/bin/wren is untouched.
verify_signed_rpm "$RPM_ROOT/$PUB_RPM_REL" "$PREP_RPMDB" "$SIGN_FPR"
inspect_rpm "$RPM_ROOT/$PUB_RPM_REL" "$WORK/post-sign-rpm" signed "$PREP_RPMDB"
if [ "$RPM_WREN_HASH" != "$CI_WREN_HASH" ]; then
  fail "signed RPM /usr/bin/wren ($RPM_WREN_HASH) differs from CI ($CI_WREN_HASH)"
fi

# S2: Build APT Packages, Packages.gz, Release, and sign Release.gpg (2 of 4) and InRelease (3 of 4).
step S2 "build APT metadata and sign Release.gpg (2 of 4) and InRelease (3 of 4)"
DEB_SIZE=$(stat -c '%s' "$APT_ROOT/$PUB_DEB_REL")
DEB_SHA256=$(hash_or_die "$APT_ROOT/$PUB_DEB_REL")
DEB_SHA512=$(hash512_of "$APT_ROOT/$PUB_DEB_REL") || fail "cannot compute SHA-512 of staged .deb"

{
  "$DPKG_DEB" -f "$APT_ROOT/$PUB_DEB_REL" | awk 'NF { last = NR } { lines[NR] = $0 } END { for (i = 1; i <= last; i++) print lines[i] }'
  printf 'Filename: %s\n' "$PUB_DEB_REL"
  printf 'Size: %s\n' "$DEB_SIZE"
  printf 'SHA256: %s\n' "$DEB_SHA256"
  printf 'SHA512: %s\n' "$DEB_SHA512"
  printf '\n'
} >"$APT_BIN/Packages"
chmod 0644 "$APT_BIN/Packages"
gzip -n -9 -c "$APT_BIN/Packages" >"$APT_BIN/Packages.gz"
chmod 0644 "$APT_BIN/Packages.gz"

PKGS_SIZE=$(stat -c '%s' "$APT_BIN/Packages")
PKGS_SHA256=$(hash_or_die "$APT_BIN/Packages")
PKGS_SHA512=$(hash512_of "$APT_BIN/Packages") || fail "cannot compute SHA-512 of Packages"
PKGS_GZ_SIZE=$(stat -c '%s' "$APT_BIN/Packages.gz")
PKGS_GZ_SHA256=$(hash_or_die "$APT_BIN/Packages.gz")
PKGS_GZ_SHA512=$(hash512_of "$APT_BIN/Packages.gz") || fail "cannot compute SHA-512 of Packages.gz"
REL_DATE=$(LC_ALL=C date -u '+%a, %d %b %Y %H:%M:%S UTC')

cat >"$APT_DIST/Release" <<EOF
Origin: $ORIGIN
Label: $LABEL
Suite: $SUITE
Codename: $SUITE
Architectures: amd64
Components: $COMPONENT
Date: $REL_DATE
SHA256:
 $PKGS_SHA256 $PKGS_SIZE $COMPONENT/binary-amd64/Packages
 $PKGS_GZ_SHA256 $PKGS_GZ_SIZE $COMPONENT/binary-amd64/Packages.gz
SHA512:
 $PKGS_SHA512 $PKGS_SIZE $COMPONENT/binary-amd64/Packages
 $PKGS_GZ_SHA512 $PKGS_GZ_SIZE $COMPONENT/binary-amd64/Packages.gz
EOF
chmod 0644 "$APT_DIST/Release"

capture env GNUPGHOME="$GPG_HOME" "$GPG" --yes --digest-algo SHA256 --armor --detach-sign \
  -u "${SIGN_FPR}!" -o "$APT_DIST/Release.gpg" "$APT_DIST/Release"
[ "$RC" -eq 0 ] || { printf '%s\n' "$OUTTXT" >&2; fail "gpg detached sign failed on Release"; }
chmod 0644 "$APT_DIST/Release.gpg"

capture env GNUPGHOME="$GPG_HOME" "$GPG" --yes --digest-algo SHA256 --clearsign \
  -u "${SIGN_FPR}!" -o "$APT_DIST/InRelease" "$APT_DIST/Release"
[ "$RC" -eq 0 ] || { printf '%s\n' "$OUTTXT" >&2; fail "gpg clearsign failed on Release"; }
chmod 0644 "$APT_DIST/InRelease"

# S3: Build DNF/YUM repodata and sign repomd.xml.asc (4 of 4).
step S3 "build DNF metadata and sign repomd.xml.asc (4 of 4)"
capture "$CREATEREPO" --quiet --checksum sha256 "$RPM_ROOT"
[ "$RC" -eq 0 ] || { printf '%s\n' "$OUTTXT" >&2; fail "createrepo_c failed"; }
[ -f "$RPM_ROOT/repodata/repomd.xml" ] || fail "createrepo_c did not create repodata/repomd.xml"

capture env GNUPGHOME="$GPG_HOME" "$GPG" --yes --digest-algo SHA256 --armor --detach-sign \
  -u "${SIGN_FPR}!" -o "$RPM_ROOT/repodata/repomd.xml.asc" "$RPM_ROOT/repodata/repomd.xml"
[ "$RC" -eq 0 ] || { printf '%s\n' "$OUTTXT" >&2; fail "gpg detached sign failed on repomd.xml"; }
chmod 0644 "$RPM_ROOT/repodata/repomd.xml.asc"

# S4: Write SHA256SUMS, unsigned-SHA256SUMS.txt, and programs-SHA256SUMS.txt, then full self-verify.
step S4 "write hash lists and run full repository verification"
SUM_FILES=()
while IFS= read -r rel_f; do
  [ -n "$rel_f" ] || continue
  SUM_FILES+=("$rel_f")
done < <(cd "$STAGE" && find . -type f | sed 's|^\./||' | LC_ALL=C sort)
sums_write "$STAGE" "${SUM_FILES[@]}" || fail "sums_write failed on staged output"

{
  printf '%s  %s\n' "$DEB_IN_HASH" "$DEB_NAME"
  printf '%s  %s\n' "$RPM_IN_HASH" "$RPM_NAME"
} | LC_ALL=C sort >"$STAGE/unsigned-SHA256SUMS.txt"
cp "$CI_COPY" "$STAGE/programs-SHA256SUMS.txt"
chmod 0644 "$STAGE/SHA256SUMS" "$STAGE/unsigned-SHA256SUMS.txt" "$STAGE/programs-SHA256SUMS.txt"

verify_repo_tree "$STAGE" "$EXPORTED_PUB" "$FPR" "$SIGN_FPR" "$CI_COPY"

# S5: Publish staged tree to $OUT only after every verification check passed.
step S5 "publish verified signed output to $OUT"
cp "$REC" "$STAGE/sign-record.txt"
chmod 0600 "$STAGE/sign-record.txt"
mkdir -p "$OUT"
cp -a "$STAGE/." "$OUT/"

echo "wren-linux-sign: SIGNED AND VERIFIED: $OUT (version $VERSION, primary $FPR, signing key $SIGN_FPR)"
