#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests of sign.sh with stubs, without a token, a certificate or the network (design 7.2, 8.1, 8.5).
#
#   sign-tests.sh --pkg F --version V --programs DIR
#       A Mac, no root, nothing written outside its work folder. F is the UNSIGNED package of build.sh
#       with its SHA256SUMS and programs-SHA256SUMS.txt beside it. DIR is the programs folder of
#       build-programs.sh macos-universal (its SHA256SUMS is CI's list in this test).
#
# It makes a copy of sign.sh in which the constants block (the tool paths, the checkout, the terminal)
# is replaced by stubs, and checks that no real tool path is left. The stubs:
#   codesign    "--sign X" runs the real codesign with "--sign -" and the other options, and logs; an
#               app it "signed" with another identity is shown with a fixed Developer ID display
#               (test Team ID TEST000000); "--verify" runs the real one without the requirement
#   productsign logs, then copies the input to the output
#   pkgbuild    logs, then the real one
#   pkgutil --check-signature, security, spctl, xcrun (notarytool and stapler): fixed answers
#   the terminal: a file holding "yes" (or "no")
# The notary key is an empty file named AuthKey_TEST.p8 that this test makes. It is not a key.
# Each check prints "PASS|FAIL|SKIP|NOTE name: detail". Exit codes: 0 pass, 1 a check failed, 64
# usage, 77 a guard refused. POSIX sh.

# shellcheck disable=SC2086 # the word splitting of $ARGS is intended
set -u
HERE=$(cd "$(dirname "$0")" && pwd -P)
MAC=$(cd "$HERE/.." && pwd -P)
ROOT=$(cd "$MAC/../.." && pwd -P)
# shellcheck source=packaging/macos/test/common.sh
. "$HERE/common.sh"
# shellcheck source=packaging/repro/lib.sh
. "$ROOT/packaging/repro/lib.sh"

APP_PATH=/Applications/Wren.app
PLIST_PATH=/Library/LaunchAgents/com.wrendns.wren.plist
PKGID=com.wrendns.wren.pkg

usage() {
  echo "usage: sign-tests.sh --pkg F --version V --programs DIR" >&2
  exit 64
}

PKG=
VERSION=
PROGRAMS=
while [ "$#" -gt 0 ]; do
  [ "$#" -ge 2 ] || usage
  case $1 in
    --pkg) PKG=$2 ;;
    --version) VERSION=$2 ;;
    --programs) PROGRAMS=$2 ;;
    *) usage ;;
  esac
  shift 2
done
{ [ -n "$PKG" ] && [ -n "$VERSION" ] && [ -n "$PROGRAMS" ]; } || usage
[ "$(uname -s)" = Darwin ] || { echo "sign-tests: this needs a Mac" >&2; exit 77; }
if [ "$(id -u)" -eq 0 ]; then echo "sign-tests: must not run as root" >&2; exit 77; fi
if [ -e "$APP_PATH" ] || [ -L "$APP_PATH" ] || [ -e "$PLIST_PATH" ] || [ -L "$PLIST_PATH" ] || pkgutil --pkg-info "$PKGID" >/dev/null 2>&1; then
  echo "sign-tests: Wren is installed on this Mac (app, launch agent or receipt): refused" >&2
  exit 77
fi
[ -f "$PKG" ] || { echo "sign-tests: no such package: $PKG" >&2; exit 64; }
[ -f "$PROGRAMS/SHA256SUMS" ] || { echo "sign-tests: no SHA256SUMS in the programs folder" >&2; exit 64; }
PKGDIR=$(cd "$(dirname "$PKG")" && pwd -P)
PKGNAME=$(basename "$PKG")
if [ ! -f "$PKGDIR/SHA256SUMS" ] || [ ! -f "$PKGDIR/programs-SHA256SUMS.txt" ]; then
  echo "sign-tests: the package folder needs SHA256SUMS and programs-SHA256SUMS.txt" >&2
  exit 64
fi

make_work "${RUNNER_TEMP:-${TMPDIR:-/tmp}}" || { echo "sign-tests: no work folder" >&2; exit 1; }

BIN=$WORK/bin
STUBDIR=$WORK/stub
STUB_LOG=$WORK/stub.log
KEYDIR=$WORK/keys
TTYFILE=$WORK/tty
IN=$WORK/in
mkdir -p "$BIN" "$STUBDIR" "$KEYDIR" "$IN" "$WORK/copy"
: >"$KEYDIR/AuthKey_TEST.p8"
cp "$PKG" "$PKGDIR/SHA256SUMS" "$PKGDIR/programs-SHA256SUMS.txt" "$IN/"
export STUB_LOG STUB_DIR="$STUBDIR"

APP_ID="Developer ID Application: Test (TEST000000)"
INST_ID="Developer ID Installer: Test (TEST000000)"
G2=$(sed -n 's/^G2_SHA256=//p' "$MAC/sign.sh")
CERT_PIN=$(printf 'test-certificate' | shasum -a 256 | cut -d' ' -f1)
FP_PIN=000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f

# --- the stubs ---

cat >"$BIN/codesign" <<'EOF'
#!/bin/sh
# Test stub of codesign. See sign-tests.sh.
REAL=/usr/bin/codesign
mark() { printf '%s' "$1" | cksum | cut -d' ' -f1; }
last=; for a in "$@"; do last=$a; done
if [ "$1" = --sign ]; then
  ident=$2
  if [ "$ident" = - ]; then
    echo "codesign-adhoc|$*" >>"$STUB_LOG"
    if [ -n "${STUB_FLIP:-}" ]; then
      # A test: one byte of __TEXT of the named slice is changed before the real signing, so the
      # signature is valid and only the comparison with the input can find the change.
      p=$last/Contents/MacOS/wren
      fo=$(lipo -detailed_info "$p" | awk -v a="$STUB_FLIP" '$1 == "architecture" { f = ($2 == a) } f && $1 == "offset" { print $2; exit }')
      to=$(otool -arch "$STUB_FLIP" -l "$p" | awk '/sectname __text/ { f = 1 } f && $1 == "offset" { print $2; exit }')
      b=$(od -An -tu1 -j $((fo + to + 64)) -N 1 "$p" | tr -d ' ')
      printf "$(printf '\%03o' $(((b + 1) % 256)))" | dd of="$p" bs=1 seek=$((fo + to + 64)) conv=notrunc 2>/dev/null
    fi
    exec "$REAL" "$@"
  fi
  echo "codesign-id|$*" >>"$STUB_LOG"
  case ${STUB_CODESIGN:-} in
    errint) echo "$last: errSecInternalComponent" >&2; exit 1 ;;
    errchain)
      echo "Warning: unable to build chain to self-signed root for signer \"$ident\"" >&2
      echo "$last: errSecInternalComponent" >&2
      exit 1 ;;
  esac
  shift 2
  "$REAL" --sign - "$@" || exit $?
  printf '%s' "$ident" >"$STUB_DIR/signed.$(mark "$last")"
  exit 0
fi
want_d=0 want_r=0 want_x= want_v=0
for a in "$@"; do
  case $a in
    -d) want_d=1 ;;
    -r-) want_r=1 ;;
    --extract-certificates=*) want_x=${a#*=} ;;
    --verify) want_v=1 ;;
  esac
done
if [ "$want_d" = 1 ] && [ -f "$STUB_DIR/signed.$(mark "$last")" ]; then
  ident=$(cat "$STUB_DIR/signed.$(mark "$last")")
  echo "codesign-display|$*" >>"$STUB_LOG"
  if [ "$want_r" = 1 ]; then
    echo 'designated => anchor apple generic and identifier "com.wrendns.wren" and (certificate leaf[field.1.2.840.113635.100.6.1.9] /* exists */ or certificate 1[field.1.2.840.113635.100.6.2.6] /* exists */ and certificate leaf[field.1.2.840.113635.100.6.1.13] /* exists */ and certificate leaf[subject.OU] = TEST000000)'
    exit 0
  fi
  if [ -n "$want_x" ]; then
    printf 'test-certificate' >"${want_x}0"
    exit 0
  fi
  cat >&2 <<EOT
Executable=$last/Contents/MacOS/wren
Identifier=com.wrendns.wren
Format=app bundle with Mach-O thin
CodeDirectory v=20500 size=1000 flags=0x10000(runtime) hashes=10+3 location=embedded
Authority=$ident
Authority=Developer ID Certification Authority
Authority=Apple Root CA
Timestamp=Dec 3, 2026 at 10:00:00
TeamIdentifier=TEST000000
EOT
  exit 0
fi
if [ "$want_v" = 1 ]; then
  echo "codesign-verify|$*" >>"$STUB_LOG"
  skip=0
  for a in "$@"; do
    shift
    case $a in
      -R | --test-requirement) skip=1 ;;
      -R=* | --test-requirement=*) ;;
      *) if [ "$skip" = 1 ]; then skip=0; else set -- "$@" "$a"; fi ;;
    esac
  done
fi
exec "$REAL" "$@"
EOF

cat >"$BIN/productsign" <<'EOF'
#!/bin/sh
echo "productsign|$*" >>"$STUB_LOG"
n=$#
out=$(eval "echo \${$n}")
in=$(eval "echo \${$((n - 1))}")
if [ "${STUB_PRODUCTSIGN:-}" = fail ]; then echo "productsign: error: could not sign" >&2; exit 1; fi
if [ "${STUB_PRODUCTSIGN:-}" = partial ]; then echo "partial" >"$out"; echo "productsign: error: could not sign" >&2; exit 1; fi
if [ "${STUB_PRODUCTSIGN:-}" = digits ]; then echo "productsign: error: cannot write /tmp/tmp.4017403xyz" >&2; exit 1; fi
cp "$in" "$out"
EOF

cat >"$BIN/pkgbuild" <<'EOF'
#!/bin/sh
echo "pkgbuild|$*" >>"$STUB_LOG"
exec /usr/bin/pkgbuild "$@"
EOF
cat >"$BIN/productbuild" <<'EOF'
#!/bin/sh
exec /usr/bin/productbuild "$@"
EOF
cat >"$BIN/pkgutil" <<'EOF'
#!/bin/sh
exec /usr/sbin/pkgutil "$@"
EOF

cat >"$BIN/checksig" <<'EOF'
#!/bin/sh
# Stub of "pkgutil --check-signature".
last=; for a in "$@"; do last=$a; done
echo "checksig|$*" >>"$STUB_LOG"
case $last in
  *.unsigned.pkg | *.adhoc.pkg)
    echo "Package \"$(basename "$last")\":"
    echo "   Status: no signature"
    exit 1 ;;
esac
echo "Package \"$(basename "$last")\":"
echo "   Status: signed by a developer certificate issued by Apple for distribution"
if grep -q '^staple-staple|' "$STUB_LOG"; then echo "   Notarization: trusted by the Apple notary service"; fi
echo "   Signed with a trusted timestamp on: 2026-12-03 10:00:00 +0000"
echo "   Certificate Chain:"
echo "    1. Developer ID Installer: Test (TEST000000)"
echo "       Expires: 2028-01-02 10:00:00 +0000"
echo "       SHA256 Fingerprint:"
echo "           00 01 02 03 04 05 06 07 08 09 0A 0B 0C 0D 0E 0F"
echo "           10 11 12 13 14 15 16 17 18 19 1A 1B 1C 1D 1E 1F"
echo "       ------------------------------------------------------------------------"
echo "    2. Developer ID Certification Authority"
echo "       Expires: 2031-09-17 00:00:00 +0000"
echo "       SHA256 Fingerprint:"
echo "           F1 6C D3 C5 4C 7F 83 CE A4 BF 1A 3E 6A 08 19 C8"
echo "           AA A8 E4 A1 52 8F D1 44 71 5F 35 06 43 D2 DF 3A"
echo "       ------------------------------------------------------------------------"
echo "    3. Apple Root CA"
echo "       Expires: 2035-02-09 00:00:00 +0000"
EOF

cat >"$BIN/security" <<'EOF'
#!/bin/sh
echo "security|$*" >>"$STUB_LOG"
[ "${STUB_SECURITY:-}" = none ] && exit 0
echo "keychain: \"/test/login.keychain-db\""
echo "SHA-256 hash: $STUB_G2"
echo "SHA-1 hash: 5B45F61068B29FCC8FFFF1A7E99B78DA9E9C4635"
EOF

cat >"$BIN/spctl" <<'EOF'
#!/bin/sh
case $1 in
  --status)
    echo "spctl-status|$*" >>"$STUB_LOG"
    if [ "${STUB_SPCTL:-}" = disabled ]; then echo "assessments disabled"; else echo "assessments enabled"; fi ;;
  --assess)
    echo "spctl-assess|$*" >>"$STUB_LOG"
    last=; for a in "$@"; do last=$a; done
    echo "$last: accepted"
    echo "source=Notarized Developer ID" ;;
esac
EOF

cat >"$BIN/xcrun" <<'EOF'
#!/bin/sh
tool=$1
sub=$2
case $tool in
  notarytool)
    case $sub in
      --version) echo "notary-version|$*" >>"$STUB_LOG"; echo "1.1.4 (43)"; exit 0 ;;
    esac
    echo "notary-$sub|$*" >>"$STUB_LOG"
    id=11111111-2222-3333-4444-555555555555
    case $sub in
      history)
        if [ "${STUB_NOTARY:-}" = refused ]; then echo "Error: HTTP status code: 401. Invalid credentials." >&2; exit 1; fi
        echo '{"history":[]}' ;;
      submit)
        shasum -a 256 "$3" | cut -d' ' -f1 >"$STUB_DIR/submitted.sha"
        [ "${STUB_NOTARY:-}" = noisy ] && echo "Warning: a progress line on standard error" >&2
        echo "{\"id\":\"$id\",\"message\":\"Successfully uploaded file\"}" ;;
      wait)
        [ "${STUB_NOTARY:-}" = noisy ] && echo "Warning: a progress line on standard error" >&2
        if [ "${STUB_NOTARY:-}" = waitfail ]; then echo "Error: the network connection was lost" >&2; exit 1; fi
        echo "{\"id\":\"$3\",\"status\":\"Accepted\"}" ;;
      info)
        st=Accepted
        [ "${STUB_NOTARY:-}" = invalid ] && st=Invalid
        [ "${STUB_NOTARY:-}" = waitfail ] && st="In Progress"
        [ "${STUB_NOTARY:-}" = noisy ] && echo "Warning: a progress line on standard error" >&2
        echo "{\"id\":\"$3\",\"status\":\"$st\"}" ;;
      log)
        st=Accepted
        [ "${STUB_NOTARY:-}" = invalid ] && st=Invalid
        sha=${STUB_SHA:-}
        [ -z "$sha" ] && sha=$(cat "$STUB_DIR/submitted.sha")
        if [ "$st" = Invalid ]; then
          echo "{\"jobId\":\"$3\",\"status\":\"Invalid\",\"sha256\":\"$sha\",\"issues\":[{\"severity\":\"error\",\"code\":null,\"message\":\"test issue\"}]}" >"$4"
        else
          echo "{\"jobId\":\"$3\",\"status\":\"Accepted\",\"sha256\":\"$sha\",\"issues\":null}" >"$4"
        fi ;;
    esac ;;
  stapler)
    echo "staple-$sub|$*" >>"$STUB_LOG"
    if [ "$sub" = staple ]; then echo "The staple and validate action worked!"; else echo "The validate action worked!"; fi ;;
esac
EOF
chmod 755 "$BIN"/*

# The copy of sign.sh with the stub constants (the C15 pattern).
COPY=$WORK/copy/sign.sh
cat >"$WORK/constants.txt" <<EOF
ROOT=$ROOT
CODESIGN=$BIN/codesign
PRODUCTSIGN=$BIN/productsign
PKGBUILD=$BIN/pkgbuild
PRODUCTBUILD=$BIN/productbuild
PKGUTIL=$BIN/pkgutil
CHECKSIG=$BIN/checksig
SPCTL=$BIN/spctl
SECURITY=$BIN/security
XCRUN=$BIN/xcrun
TTY=$TTYFILE
G2_SHA256=$G2
EOF
awk -v f="$WORK/constants.txt" '
  /^# --- constants ---$/ { print; while ((getline l < f) > 0) print l; skip = 1; next }
  /^# --- end constants ---$/ { skip = 0 }
  !skip { print }' "$MAC/sign.sh" >"$COPY"
chmod 755 "$COPY"
export STUB_G2="$G2"

safe_copy() {
  if sed -n '/^# --- end constants ---$/,$p' "$COPY" | grep -nE '/usr/(bin|sbin)/|/dev/tty' >"$WORK/safe.hit"; then
    fail "S01" "the copy of sign.sh still holds a real tool path: $(head -n 2 "$WORK/safe.hit" | tr '\n' ' ')"
  elif sed -n '/^# --- constants ---$/,/^# --- end constants ---$/p' "$COPY" | grep -nE '/usr/(bin|sbin)/|/dev/tty' >"$WORK/safe.hit"; then
    fail "S01" "the constants of the copy hold a real tool path: $(head -n 2 "$WORK/safe.hit" | tr '\n' ' ')"
  else
    pass "S01" "the copy of sign.sh holds no real tool path"
  fi
}
safe_copy

# --- running ---

KEYFILE=$KEYDIR/AuthKey_TEST.p8
base_env() {
  export WREN_SIGN_APP_IDENTITY="$APP_ID" WREN_SIGN_INSTALLER_IDENTITY="$INST_ID" WREN_SIGN_TEAM_ID=TEST000000
  export WREN_NOTARY_KEY="$KEYFILE" WREN_NOTARY_KEY_ID=TESTKEY123 WREN_NOTARY_ISSUER=00000000-0000-0000-0000-000000000000
}
base_env
OUTN=0
# run_sign NAME [VAR=VALUE]... -- ARGS...: runs the copy with the given variables exported for this run
# only. C_RC is the exit code, $RUNOUT the output, $STUB_LOG the calls.
run_sign() {
  RUN_NAME=$1
  shift
  rs_vars=
  while [ "$#" -gt 0 ] && [ "$1" != -- ]; do
    export "${1?}"
    rs_vars="$rs_vars ${1%%=*}"
    shift
  done
  shift
  : >"$STUB_LOG"
  rm -f "$STUBDIR"/signed.* "$STUBDIR/submitted.sha"
  OUTN=$((OUTN + 1))
  RUNOUT=$WORK/run-$OUTN.txt
  bash "$COPY" "$@" >"$RUNOUT" 2>&1
  C_RC=$?
  for rs_v in $rs_vars; do unset "$rs_v"; done
  base_env
}
t_rc() { if [ "$C_RC" -eq "$1" ]; then pass "S02" "$RUN_NAME: exit $1"; else fail "S02" "$RUN_NAME: want exit $1, got $C_RC ($(tail -n 3 "$RUNOUT" | tr '\n' ' '))"; fi; }
t_out() { if grep -qF -- "$1" "$RUNOUT"; then pass "S02" "$RUN_NAME: output holds '$1'"; else fail "S02" "$RUN_NAME: output has no '$1' ($(tail -n 3 "$RUNOUT" | tr '\n' ' '))"; fi; }
t_log() { if grep -qF -- "$1" "$STUB_LOG"; then pass "S02" "$RUN_NAME: the calls hold '$1'"; else fail "S02" "$RUN_NAME: no call '$1' (calls: $(cut -d'|' -f1 "$STUB_LOG" | tr '\n' ' '))"; fi; }
t_nolog() { if grep -qE -- "$1" "$STUB_LOG"; then fail "S02" "$RUN_NAME: unexpected call matching '$1'"; else pass "S02" "$RUN_NAME: no call matching '$1'"; fi; }
t_count() { # KEY WANT
  tc_n=$(grep -c "^$1|" "$STUB_LOG")
  if [ "$tc_n" -eq "$2" ]; then pass "S02" "$RUN_NAME: $2 call(s) of $1"; else fail "S02" "$RUN_NAME: want $2 call(s) of $1, got $tc_n"; fi
}
t_noout() { if [ -e "$1" ]; then fail "S02" "$RUN_NAME: $1 was created"; else pass "S02" "$RUN_NAME: $(basename "$1") was not created"; fi; }

OUT1=$WORK/out-main
ARGS="--pkg $IN/$PKGNAME --version $VERSION --ci-sums $PROGRAMS/SHA256SUMS"
: >"$TTYFILE"
echo yes >"$TTYFILE"

# --- the good run ---
run_sign "good run" WREN_SIGN_OUT=$OUT1 -- developer-id $ARGS
t_rc 0
t_out "PIN prompts 3 (step 1: 1, step 2: 2); touches 4 (step 1: 2, step 2: 2)"
t_out "Touch the token each time it blinks"
t_out "SIGNED AND NOTARISED: wren-$VERSION.pkg"
t_out "certificate NOT pinned (name only)"
for tg_h in "$(hash_of "$IN/$PKGNAME")" "$(awk '$2 == "wren" { print $1 }' "$PROGRAMS/SHA256SUMS")"; do
  t_out "$tg_h"
done
# The hashes of the sealed and the covered files, from the unsigned package.
rm -rf "$WORK/ex"
pkgutil --expand-full "$IN/$PKGNAME" "$WORK/ex" >/dev/null 2>&1
exp=$WORK/ex/wren-component.pkg
for tg_f in Payload/Applications/Wren.app/Contents/Info.plist Payload/Applications/Wren.app/Contents/Resources/Wren.icns \
  Payload/Applications/Wren.app/Contents/Resources/LICENSE Payload/Applications/Wren.app/Contents/Resources/uninstall \
  Scripts/preinstall Scripts/postinstall Payload/Library/LaunchAgents/com.wrendns.wren.plist; do
  t_out "$(hash_of "$exp/$tg_f")"
done
GOOD_KEYS=$(cut -d'|' -f1 "$STUB_LOG" | grep -E '^(spctl-status|security|codesign-adhoc|codesign-id|pkgbuild|productsign|notary-(history|submit|wait|info|log)|staple-(staple|validate)|spctl-assess)$' | tr '\n' ' ')
WANT_KEYS="security spctl-status codesign-adhoc pkgbuild notary-history codesign-id pkgbuild productsign notary-submit notary-wait notary-info notary-log staple-staple staple-validate spctl-assess spctl-assess "
if [ "$GOOD_KEYS" = "$WANT_KEYS" ]; then pass "S03" "the call order is right"; else fail "S03" "the call order is: $GOOD_KEYS (want: $WANT_KEYS)"; fi
t_log "codesign-id|--sign $APP_ID --timestamp --options runtime --identifier com.wrendns.wren "
t_log "codesign-adhoc|--sign - --timestamp --options runtime --identifier com.wrendns.wren "
if grep -E '^codesign-(id|adhoc)\|' "$STUB_LOG" | grep -qE -e '--deep|--force|--entitlements|--keychain'; then fail "S03" "a signing call has --deep, --force, --entitlements or --keychain"; else pass "S03" "no signing call has --deep, --force, --entitlements or --keychain"; fi
t_log "productsign|--sign $INST_ID --timestamp "
t_log "notary-submit|notarytool submit $OUT1/wren-$VERSION.not-notarised.pkg --output-format json --key $KEYFILE --key-id TESTKEY123 --issuer 00000000-0000-0000-0000-000000000000"
t_log "--timeout 2h --output-format json --key $KEYFILE"
t_log "notary-log|notarytool log 11111111-2222-3333-4444-555555555555 $OUT1/notary-log.json "
t_log "staple-staple|stapler staple $OUT1/wren-$VERSION.not-notarised.pkg"
t_log "spctl-assess|--assess --type install --verbose=4 $OUT1/wren-$VERSION.not-notarised.pkg"
for tg_f in wren-$VERSION.pkg SHA256SUMS unsigned-SHA256SUMS.txt programs-SHA256SUMS.txt signed-programs-SHA256SUMS.txt sign-record.txt notary-info.json notary-log.json notary-submission.json; do
  if [ -f "$OUT1/$tg_f" ]; then pass "S04" "good run: $tg_f is written"; else fail "S04" "good run: $tg_f is missing"; fi
done
if [ ! -e "$OUT1/wren-$VERSION.not-notarised.pkg" ]; then pass "S04" "good run: the not-notarised file is renamed"; else fail "S04" "good run: not-notarised file is still there"; fi
# The package of the good run is the real assembled package with its signed app (ad-hoc under the stub).
rm -rf "$WORK/gx"
pkgutil --expand-full "$OUT1/wren-$VERSION.pkg" "$WORK/gx" >/dev/null 2>&1
if [ -d "$WORK/gx/wren-component.pkg/Payload/Applications/Wren.app/Contents/_CodeSignature" ]; then pass "S04" "good run: the app in the package carries a seal"; else fail "S04" "good run: no _CodeSignature in the package"; fi
if grep -q "$WORK" "$OUT1/sign-record.txt"; then fail "S04" "good run: the record holds a path of the work folder"; else pass "S04" "good run: the record holds no path of the work folder"; fi

# --- a pinned run ---
run_sign "pinned run" WREN_SIGN_APP_CERT_SHA256=$CERT_PIN WREN_SIGN_INSTALLER_CERT_SHA256=$FP_PIN WREN_SIGN_OUT=$WORK/out-pin -- developer-id $ARGS
t_rc 0
t_out "app certificate pinned"
t_out "installer certificate pinned"
run_sign "wrong app pin" WREN_SIGN_APP_CERT_SHA256="$(printf 'x' | shasum -a 256 | cut -d' ' -f1)" WREN_SIGN_OUT=$WORK/out-pin2 -- developer-id $ARGS
t_rc 1
t_out "not the pinned one"
t_nolog '^productsign\|'
t_noout "$WORK/out-pin2"
run_sign "wrong installer pin" WREN_SIGN_INSTALLER_CERT_SHA256="$(printf 'x' | shasum -a 256 | cut -d' ' -f1)" WREN_SIGN_OUT=$WORK/out-pin3 -- developer-id $ARGS
t_rc 1
t_out "not the pinned one"
t_nolog '^notary-submit\|'
t_noout "$WORK/out-pin3/wren-$VERSION.not-notarised.pkg"

# --- failure cases ---
run_sign "codesign errSecInternalComponent" STUB_CODESIGN=errint WREN_SIGN_OUT=$WORK/out-f1 -- developer-id $ARGS
t_rc 1
t_out "touch"
t_out "6982"
t_count pkgbuild 1
t_nolog '^productsign\|'
t_noout "$WORK/out-f1"
run_sign "codesign with the chain warning" STUB_CODESIGN=errchain WREN_SIGN_OUT=$WORK/out-f2 -- developer-id $ARGS
t_rc 1
t_out "G2"
t_count pkgbuild 1
t_nolog '^productsign\|'
run_sign "productsign fails" STUB_PRODUCTSIGN=fail WREN_SIGN_OUT=$WORK/out-f3 -- developer-id $ARGS
t_rc 1
t_nolog '^notary-(submit|wait|info|log)\|'
run_sign "productsign leaves a partial file" STUB_PRODUCTSIGN=partial WREN_SIGN_OUT=$WORK/out-f3b -- developer-id $ARGS
t_rc 1
t_noout "$WORK/out-f3b"
run_sign "productsign fails with 401 in a path" STUB_PRODUCTSIGN=digits WREN_SIGN_OUT=$WORK/out-f3c -- developer-id $ARGS
t_rc 1
if grep -q "refused or revoked" "$RUNOUT"; then fail "S05" "digits 401 in a path were taken for a refused key"; else pass "S05" "digits 401 in a path are not a refused key"; fi
run_sign "notary status Invalid" STUB_NOTARY=invalid WREN_SIGN_OUT=$WORK/out-f4 -- developer-id $ARGS
t_rc 1
t_out "Invalid"
t_out "test issue"
t_out "issues: see $WORK/out-f4/notary-log.json"
t_log "notary-log|"
t_nolog '^staple-staple\|'
if [ -f "$WORK/out-f4/wren-$VERSION.not-notarised.pkg" ]; then pass "S05" "Invalid: the package is kept"; else fail "S05" "Invalid: the package was not kept"; fi
echo no >"$TTYFILE"
run_sign "the person answers no" WREN_SIGN_OUT=$WORK/out-f5 -- developer-id $ARGS
t_rc 2
t_nolog '^codesign-id\|'
t_nolog '^productsign\|'
t_noout "$WORK/out-f5"
echo yes >"$TTYFILE"
rm -f "$TTYFILE"
run_sign "no terminal" WREN_SIGN_OUT=$WORK/out-f6 -- developer-id $ARGS
t_rc 64
t_out "needs a person at the Mac"
t_nolog '^codesign-id\|'
t_noout "$WORK/out-f6"
echo yes >"$TTYFILE"
run_sign "no G2" STUB_SECURITY=none WREN_SIGN_OUT=$WORK/out-f7 -- developer-id $ARGS
t_rc 64
t_out "G2"
t_nolog '^codesign'
t_noout "$WORK/out-f7"
run_sign "Gatekeeper off" STUB_SPCTL=disabled WREN_SIGN_OUT=$WORK/out-f8 -- developer-id $ARGS
t_rc 64
t_out "Gatekeeper is off"
t_noout "$WORK/out-f8"
run_sign "notary credentials refused" STUB_NOTARY=refused WREN_SIGN_OUT=$WORK/out-f9 -- developer-id $ARGS
t_rc 64
t_out "refused"
t_nolog '^codesign-id\|'

run_sign "notary writes to standard error" STUB_NOTARY=noisy WREN_SIGN_OUT=$WORK/out-f10 -- developer-id $ARGS
t_rc 0
t_out "SIGNED AND NOTARISED: wren-$VERSION.pkg"
run_sign "notary wait fails, still in progress" STUB_NOTARY=waitfail WREN_SIGN_OUT=$WORK/out-f11 -- developer-id $ARGS
t_rc 1
t_out "Resume without the token: sign.sh notarize --pkg $WORK/out-f11/wren-$VERSION.not-notarised.pkg --version $VERSION --submission-id 11111111-2222-3333-4444-555555555555"
t_nolog '^notary-log\|'
t_nolog '^staple-staple\|'

# --- plan only ---
run_sign "plan only" WREN_SIGN_OUT=$WORK/out-plan -- developer-id $ARGS --plan-only
t_rc 0
t_out "notary credentials: not checked (--plan-only)"
t_out "plan only"
t_nolog '^notary-'
t_nolog '^codesign-id\|'
t_noout "$WORK/out-plan"

# --- a package that is already signed, and the program lists ---
rm -rf "$WORK/sg" "$WORK/sgd"
mkdir -p "$WORK/sgd"
pkgutil --expand-full "$IN/$PKGNAME" "$WORK/sg" >/dev/null 2>&1
# The program is signed as a lone file (in a bundle, codesign would seal the bundle and add _CodeSignature).
cp "$WORK/sg/wren-component.pkg/Payload/Applications/Wren.app/Contents/MacOS/wren" "$WORK/lone-wren"
/usr/bin/codesign --force --sign - "$WORK/lone-wren" >/dev/null 2>&1
cp "$WORK/lone-wren" "$WORK/sg/wren-component.pkg/Payload/Applications/Wren.app/Contents/MacOS/wren"
if pkgutil --flatten-full "$WORK/sg" "$WORK/sgd/$PKGNAME" >/dev/null 2>&1; then
  printf '%s  %s\n' "$(hash_of "$WORK/sgd/$PKGNAME")" "$PKGNAME" >"$WORK/sgd/SHA256SUMS"
  printf '%s  wren\n' "$(hash_of "$WORK/sg/wren-component.pkg/Payload/Applications/Wren.app/Contents/MacOS/wren")" >"$WORK/sgd/programs-SHA256SUMS.txt"
  run_sign "input already signed" WREN_SIGN_OUT=$WORK/out-g1 -- developer-id --pkg "$WORK/sgd/$PKGNAME" --version "$VERSION" --ci-sums "$PROGRAMS/SHA256SUMS" --plan-only
  # The program differs from CI's list here, so this refusal comes from the list; the next one from the signature.
  t_rc 64
  t_nolog '^codesign-id\|'
  cp "$WORK/sgd/programs-SHA256SUMS.txt" "$WORK/sgd/ci.txt"
  mkdir -p "$WORK/cidir"
  cp "$WORK/sgd/ci.txt" "$WORK/cidir/ci.txt"
  run_sign "input already signed (lists agree)" WREN_SIGN_OUT=$WORK/out-g2 -- developer-id --pkg "$WORK/sgd/$PKGNAME" --version "$VERSION" --ci-sums "$WORK/cidir/ci.txt" --plan-only
  t_rc 64
  t_out "already"
  t_nolog '^codesign-id\|'
  t_noout "$WORK/out-g2"
else
  skip "S06" "pkgutil --flatten-full is not available here: the already-signed input is not tried"
fi
mkdir -p "$WORK/cidir"
printf '%s  wren
' 0000000000000000000000000000000000000000000000000000000000000000 >"$WORK/cidir/other.txt"
run_sign "program differs from CI's list" WREN_SIGN_OUT=$WORK/out-g3 -- developer-id --pkg "$IN/$PKGNAME" --version "$VERSION" --ci-sums "$WORK/cidir/other.txt" --plan-only
t_rc 64
t_out "CI's list"
t_noout "$WORK/out-g3"
printf '%s\n' "$(awk '{ print }' "$IN/SHA256SUMS" | sed 's/^./0/')" >"$WORK/badsums"
mkdir -p "$WORK/badpkg"
cp "$IN/$PKGNAME" "$WORK/badpkg/"
cp "$WORK/badsums" "$WORK/badpkg/SHA256SUMS"
cp "$IN/programs-SHA256SUMS.txt" "$WORK/badpkg/"
run_sign "package does not match SHA256SUMS" WREN_SIGN_OUT=$WORK/out-g4 -- adhoc --pkg "$WORK/badpkg/$PKGNAME" --version "$VERSION"
t_rc 64
t_out "SHA256SUMS"
t_noout "$WORK/out-g4"
# A signed package is refused as input: the already signed out folder of the good run.
run_sign "a signed package as input" WREN_SIGN_OUT=$WORK/out-g5 -- adhoc --pkg "$OUT1/wren-$VERSION.pkg" --version "$VERSION"
t_rc 64
t_noout "$WORK/out-g5"

# --- refusals that need the Mac ---
mkdir -p "$WORK/full"
echo x >"$WORK/full/file"
run_sign "output folder not empty" WREN_SIGN_OUT=$WORK/full -- developer-id $ARGS
t_rc 64
t_out "not empty"
t_nolog '^'
run_sign "ci-sums is a file beside the package" WREN_SIGN_OUT=$WORK/out-h2 -- developer-id --pkg "$IN/$PKGNAME" --version "$VERSION" --ci-sums "$IN/programs-SHA256SUMS.txt"
t_rc 64
t_out "CI's own list"
t_noout "$WORK/out-h2"
mkdir -p "$WORK/keys2"
: >"$WORK/keys2/notakey.pem"
run_sign "key not named *.p8" WREN_NOTARY_KEY=$WORK/keys2/notakey.pem WREN_SIGN_OUT=$WORK/out-h3 -- developer-id $ARGS
t_rc 64
t_out "*.p8"
t_noout "$WORK/out-h3"

# --- ad-hoc mode, end to end through the same code ---
run_sign "ad-hoc" WREN_SIGN_OUT=$WORK/out-adhoc -- adhoc --pkg "$IN/$PKGNAME" --version "$VERSION" --ci-sums "$PROGRAMS/SHA256SUMS"
t_rc 0
t_out "AD-HOC: not a release (design 8.1)"
t_nolog '^(codesign-id|productsign|notary-|staple-|spctl-|security)'
if [ -f "$WORK/out-adhoc/wren-$VERSION.adhoc.pkg" ]; then pass "S07" "ad-hoc: the package is written"; else fail "S07" "ad-hoc: no wren-$VERSION.adhoc.pkg"; fi

# --- verify in the folder of the result (the folder is not empty) ---
run_sign "verify in its own output folder" WREN_SIGN_OUT=$WORK/out-adhoc -- verify --pkg "$WORK/out-adhoc/wren-$VERSION.adhoc.pkg" --version "$VERSION" --adhoc
t_rc 0
t_out "verified: wren-$VERSION.adhoc.pkg (adhoc)"

# --- step S3: the signed program differs from the input in the signature only (design 8.3) ---
# End to end: one byte of __TEXT of a slice is changed before the (real, valid) ad-hoc signing.
for s3_a in arm64 x86_64; do
  run_sign "a changed byte in __TEXT of the $s3_a slice" STUB_FLIP=$s3_a WREN_SIGN_OUT="$WORK/out-s3-$s3_a" -- adhoc --pkg "$IN/$PKGNAME" --version "$VERSION" --ci-sums "$PROGRAMS/SHA256SUMS"
  t_rc 1
  t_out "step S3 failed: the signed $s3_a slice differs from the unsigned one beyond its signature"
done
# The comparison itself, on the program of the build (a linker-signed arm64 slice and an unsigned
# x86_64 slice) signed by the real codesign.
# shellcheck source=packaging/macos/lib-pkg.sh
. "$MAC/lib-pkg.sh"
S3D=$WORK/s3
mkdir -p "$S3D"
cp "$PROGRAMS/wren" "$S3D/wren"
if /usr/bin/codesign --force --sign - --options runtime --identifier com.wrendns.wren "$S3D/wren" >/dev/null 2>&1; then
  s3_flip() { # FILE OFFSET: adds 1 to the byte
    s3_b=$(od -An -tu1 -j "$2" -N 1 "$1" | tr -d ' ')
    # shellcheck disable=SC2059 # the format is one octal escape
    printf "$(printf '\%03o' $(((s3_b + 1) % 256)))" | dd of="$1" bs=1 seek="$2" conv=notrunc 2>/dev/null
  }
  s3_try() { # NAME WANT(0|1) SIGNED UNSIGNED
    if slice_signature_only "$3" "$4" "$S3D"; then s3_rc=0; else s3_rc=1; fi
    if [ "$s3_rc" = "$2" ]; then pass "S10" "S3 comparison, $1: ${PKG_ERR:-accepted}"; else fail "S10" "S3 comparison, $1: want $2, got $s3_rc"; fi
  }
  for s3_a in arm64 x86_64; do
    s3_u=$PROGRAMS/thin/aarch64/wren
    [ "$s3_a" = x86_64 ] && s3_u=$PROGRAMS/thin/x86_64/wren
    lipo -thin "$s3_a" "$S3D/wren" -output "$S3D/s-$s3_a"
    s3_try "$s3_a, as signed" 0 "$S3D/s-$s3_a" "$s3_u"
    s3_text=$(otool -l "$S3D/s-$s3_a" | awk '/sectname __text/ { f = 1 } f && $1 == "offset" { print $2; exit }')
    s3_facts=$(macho_inspect "$S3D/s-$s3_a" "$S3D" t)
    s3_le=$(printf '%s\n' "$s3_facts" | cut -d' ' -f7)
    s3_sig=$(printf '%s\n' "$s3_facts" | cut -d' ' -f5)
    # Locate the __LINKEDIT segment command and its vmsize field (+32) directly in the raw bytes,
    # plus a NUL-padding byte inside __LINKEDIT segname[16] (+23, invisible to otool C-string output).
    s3_le_cmd=$(od -An -v -tu1 <"$S3D/t.hlc" | awk '
      function u32(o) { return b[o] + b[o+1]*256 + b[o+2]*65536 + b[o+3]*16777216 }
      { for (i = 1; i <= NF; i++) b[n++] = $i + 0 }
      END {
        pos = 32; ncmds = u32(16)
        for (i = 0; i < ncmds; i++) {
          cmd = u32(pos); csz = u32(pos + 4)
          if (cmd == 25 && b[pos+8]==95 && b[pos+9]==95 && b[pos+10]==76 && b[pos+11]==73 && b[pos+12]==78 && b[pos+13]==75) { print pos; exit }
          pos += csz
        }
      }')
    cp "$S3D/s-$s3_a" "$S3D/x"
    s3_flip "$S3D/x" $((s3_text + 64))
    s3_try "$s3_a, a byte of __TEXT" 1 "$S3D/x" "$s3_u"
    cp "$S3D/s-$s3_a" "$S3D/x"
    s3_flip "$S3D/x" $((s3_le + 8))
    s3_try "$s3_a, a byte of __LINKEDIT before the signature" 1 "$S3D/x" "$s3_u"
    cp "$S3D/s-$s3_a" "$S3D/x"
    s3_flip "$S3D/x" 42
    s3_try "$s3_a, a byte of a load command" 1 "$S3D/x" "$s3_u"
    cp "$S3D/s-$s3_a" "$S3D/x"
    s3_flip "$S3D/x" $((s3_le_cmd + 23))
    s3_try "$s3_a, a NUL-tail byte inside a segment name" 1 "$S3D/x" "$s3_u"
    cp "$S3D/s-$s3_a" "$S3D/x"
    s3_flip "$S3D/x" $((s3_le_cmd + 34))
    s3_try "$s3_a, tampered __LINKEDIT vmsize" 1 "$S3D/x" "$s3_u"
    cp "$S3D/s-$s3_a" "$S3D/x"
    printf 'x' >>"$S3D/x"
    s3_try "$s3_a, a byte after the signature" 1 "$S3D/x" "$s3_u"
    cp "$S3D/s-$s3_a" "$S3D/x"
    printf '\377' | dd of="$S3D/x" bs=1 seek=$((s3_sig - 1)) conv=notrunc 2>/dev/null
    s3_try "$s3_a, a non-UTF-8 byte (0xff) before the signature" 1 "$S3D/x" "$s3_u"
    if [ "$s3_a" = x86_64 ]; then
      s3_try "$s3_a, an unsigned slice as the signed one" 1 "$s3_u" "$s3_u"
      # Non-zero byte in the 16-byte header padding that LC_CODE_SIGNATURE overwrites on x86_64.
      s3_usc=$(macho_inspect "$s3_u" "$S3D" tu | cut -d' ' -f3)
      cp "$s3_u" "$S3D/u-pad"
      s3_flip "$S3D/u-pad" $((32 + s3_usc + 4))
      s3_try "$s3_a, non-zero header padding overwritten by LC_CODE_SIGNATURE" 1 "$S3D/s-$s3_a" "$S3D/u-pad"
    fi
  done
else
  fail "S10" "the real codesign could not sign a copy of the program"
fi
rm -rf "$S3D"

# --- an input that is not the package of this checkout ---
rm -rf "$WORK/tp" "$WORK/tpd"
mkdir -p "$WORK/tpd"
tamper_run() { # NAME WANT_TEXT WANT_RC: flatten $WORK/tp, give it its own SHA256SUMS, run ad-hoc
  rm -f "$WORK/tpd/$PKGNAME"
  if pkgutil --flatten-full "$WORK/tp" "$WORK/tpd/$PKGNAME" >/dev/null 2>&1; then
    printf '%s  %s\n' "$(hash_of "$WORK/tpd/$PKGNAME")" "$PKGNAME" >"$WORK/tpd/SHA256SUMS"
    run_sign "$1" WREN_SIGN_OUT="$WORK/out-tp-$OUTN" -- adhoc --pkg "$WORK/tpd/$PKGNAME" --version "$VERSION"
    t_rc "$3"
    t_out "$2"
  else
    skip "S09" "pkgutil --flatten-full is not available here: $1 is not tried"
  fi
}
pkgutil --expand-full "$IN/$PKGNAME" "$WORK/tp" >/dev/null 2>&1
echo '# changed' >>"$WORK/tp/wren-component.pkg/Scripts/postinstall"
tamper_run "a changed postinstall" "differs from this checkout's own build" 64
t_nolog '^codesign'
rm -rf "$WORK/tp"
pkgutil --expand-full "$IN/$PKGNAME" "$WORK/tp" >/dev/null 2>&1
ln -s /etc/hosts "$WORK/tp/wren-component.pkg/Scripts/extra"
tamper_run "a link in Scripts" "link or a special file" 64
t_nolog '^codesign'

# Metadata-only tampers use --expand / --flatten (without -full) so Bom, Payload and
# PackageInfo stay byte-identical apart from the single XML edit under test.
tamper_meta_run() { # NAME WANT_TEXT WANT_RC: flatten $WORK/tp, give it its own SHA256SUMS, run ad-hoc
  rm -f "$WORK/tpd/$PKGNAME"
  if pkgutil --flatten "$WORK/tp" "$WORK/tpd/$PKGNAME" >/dev/null 2>&1; then
    printf '%s  %s\n' "$(hash_of "$WORK/tpd/$PKGNAME")" "$PKGNAME" >"$WORK/tpd/SHA256SUMS"
    run_sign "$1" WREN_SIGN_OUT="$WORK/out-tp-$OUTN" -- adhoc --pkg "$WORK/tpd/$PKGNAME" --version "$VERSION"
    t_rc "$3"
    t_out "$2"
  else
    skip "S09" "pkgutil --flatten is not available here: $1 is not tried"
  fi
}

rm -rf "$WORK/tp"
pkgutil --expand "$IN/$PKGNAME" "$WORK/tp" >/dev/null 2>&1
sed 's|<title>Wren</title>|<title>Other</title>|' "$WORK/tp/Distribution" >"$WORK/tp/Distribution.new"
mv "$WORK/tp/Distribution.new" "$WORK/tp/Distribution"
tamper_meta_run "a changed Distribution" "step S6 failed" 1

rm -rf "$WORK/tp"
pkgutil --expand "$IN/$PKGNAME" "$WORK/tp" >/dev/null 2>&1
sed -E '/^<pkg-info /s/ generator-version="InstallCmds-[^"]*"/ generator-version="InstallCmds-999.1 (99Z999)"/' "$WORK/tp/wren-component.pkg/PackageInfo" >"$WORK/tp/wren-component.pkg/PackageInfo.new"
mv "$WORK/tp/wren-component.pkg/PackageInfo.new" "$WORK/tp/wren-component.pkg/PackageInfo"
tamper_meta_run "a cross-OS InstallCmds generator-version in PackageInfo" "AD-HOC: not a release" 0

rm -rf "$WORK/tp"
pkgutil --expand "$IN/$PKGNAME" "$WORK/tp" >/dev/null 2>&1
sed 's/auth="root"/auth="none"/' "$WORK/tp/wren-component.pkg/PackageInfo" >"$WORK/tp/wren-component.pkg/PackageInfo.new"
mv "$WORK/tp/wren-component.pkg/PackageInfo.new" "$WORK/tp/wren-component.pkg/PackageInfo"
tamper_meta_run "a changed auth attribute in PackageInfo" "step S6 failed" 1

# --- notarize, without the token ---
mkdir -p "$WORK/nz"
cp "$OUT1/wren-$VERSION.pkg" "$WORK/nz/wren-$VERSION.not-notarised.pkg"
NZSHA=$(hash_of "$WORK/nz/wren-$VERSION.not-notarised.pkg")
rm -f "$STUBDIR/submitted.sha"
run_sign "notarize with a submission ID" STUB_SHA=$NZSHA -- notarize --pkg "$WORK/nz/wren-$VERSION.not-notarised.pkg" --version "$VERSION" --submission-id 11111111-2222-3333-4444-555555555555
t_rc 0
t_nolog '^notary-submit\|'
t_nolog '^codesign|^productsign'
t_log "notary-wait|"
t_log "staple-staple|"
t_out "SIGNED AND NOTARISED: wren-$VERSION.pkg"
if [ -f "$WORK/nz/wren-$VERSION.pkg" ]; then pass "S08" "notarize: wren-$VERSION.pkg is written"; else fail "S08" "notarize: no wren-$VERSION.pkg"; fi
mkdir -p "$WORK/nz2"
cp "$OUT1/wren-$VERSION.pkg" "$WORK/nz2/wren-$VERSION.not-notarised.pkg"
run_sign "notarize with another file's ticket" STUB_SHA="$(printf 'other' | shasum -a 256 | cut -d' ' -f1)" -- notarize --pkg "$WORK/nz2/wren-$VERSION.not-notarised.pkg" --version "$VERSION" --submission-id 11111111-2222-3333-4444-555555555555
t_rc 1
t_out "another file"
t_nolog '^staple-staple\|'
mkdir -p "$WORK/nz4"
cp "$OUT1/wren-$VERSION.pkg" "$WORK/nz4/wren-$VERSION.not-notarised.pkg"
run_sign "notarize submits when no ID is given" -- notarize --pkg "$WORK/nz4/wren-$VERSION.not-notarised.pkg" --version "$VERSION"
t_rc 0
t_log "notary-submit|"
t_log "staple-staple|"
cp "$KEYFILE" "$WORK/nz4/AuthKey_TEST.p8"
run_sign "notarize refuses a key in the output folder" WREN_NOTARY_KEY="$WORK/nz4/AuthKey_TEST.p8" -- notarize --pkg "$WORK/nz4/wren-$VERSION.not-notarised.pkg" --version "$VERSION"
t_rc 64
t_nolog '^'

summary
