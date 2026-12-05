#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Tests of `packaging/repro/rebuild-verify.sh` (design sections 8.3, 8.6 and 12 step 11).
#
#   sh packaging/repro/test/test-rebuild-verify.sh
#
# Uses a throwaway local git repository and stub gpg/cargo scripts on PATH so the tests run offline
# with zero real keys and zero network calls on Linux, macOS, and Windows Git Bash.

set -u

here=$(cd "$(dirname "$0")" && pwd -P) || exit 2
src=$(cd "$here/.." && pwd -P) || exit 2
tmp=$(mktemp -d) || exit 2
trap 'rm -rf "$tmp"' EXIT

pass=0
fail=0

ok() { pass=$((pass + 1)); }
bad() {
  fail=$((fail + 1))
  echo "FAIL: $1"
  [ -f "$tmp/out" ] && sed 's/^/  out: /' "$tmp/out"
  [ -f "$tmp/err" ] && sed 's/^/  err: /' "$tmp/err"
}

rv=$src/rebuild-verify.sh
PIN_FPR="0123456789ABCDEF0123456789ABCDEF01234567"
OTHER_FPR="FEDCBA9876543210FEDCBA9876543210FEDCBA98"
SUB_FPR="1111222233334444555566667777888899990000"

# Stub gpg and cargo in $tmp/bin so tests never depend on external keyrings or network.
# Stub gpg reads WREN_TEST_GPG_MODE to simulate valid primary sig, valid subkey sig, wrong signer,
# bad signature, expired signature, multiple keys in key-file, and tag creation.
mkdir -p "$tmp/bin"
cat >"$tmp/bin/gpg" <<'EOF'
#!/bin/sh
mode=${WREN_TEST_GPG_MODE:-valid-primary}
status_fd=2
action=
for arg in "$@"; do
  case $arg in
    --status-fd=1) status_fd=1 ;;
    --status-fd=2) status_fd=2 ;;
    --import) action=import ;;
    --fingerprint) action=fingerprint ;;
    --verify) action=verify ;;
    -bsau|-bsa|-s|--sign) action=sign ;;
  esac
done
emit_status() {
  if [ "$status_fd" = 1 ]; then
    printf '%s\n' "$1"
  else
    printf '%s\n' "$1" >&2
  fi
}
case $action in
  import)
    mkdir -p "${GNUPGHOME:?}"
    printf '%s\n' "$mode" >"$GNUPGHOME/imported"
    exit 0
    ;;
  fingerprint)
    case $mode in
      two-keys)
        echo "pub:u:4096:1:0123456789ABCDEF:1700000000:::"
        echo "fpr:::::::::0123456789ABCDEF0123456789ABCDEF01234567:"
        echo "pub:u:4096:1:FEDCBA9876543210:1700000000:::"
        echo "fpr:::::::::FEDCBA9876543210FEDCBA9876543210FEDCBA98:"
        ;;
      wrong-keyfile)
        echo "pub:u:4096:1:FEDCBA9876543210:1700000000:::"
        echo "fpr:::::::::FEDCBA9876543210FEDCBA9876543210FEDCBA98:"
        ;;
      *)
        echo "pub:u:4096:1:0123456789ABCDEF:1700000000:::"
        echo "fpr:::::::::0123456789ABCDEF0123456789ABCDEF01234567:"
        echo "sub:u:4096:1:1111222233334444:1700000000:::"
        echo "fpr:::::::::1111222233334444555566667777888899990000:"
        ;;
    esac
    exit 0
    ;;
  sign)
    cat >/dev/null
    emit_status "[GNUPG:] SIG_CREATED D 1 8 00 1700000000 0123456789ABCDEF0123456789ABCDEF01234567"
    echo "-----BEGIN PGP SIGNATURE-----"
    echo "stub-signature-payload"
    echo "-----END PGP SIGNATURE-----"
    exit 0
    ;;
  verify)
    cat >/dev/null
    emit_status "[GNUPG:] NEWSIG"
    case $mode in
      valid-primary)
        emit_status "[GNUPG:] GOODSIG 0123456789ABCDEF Release Key <release@example.invalid>"
        emit_status "[GNUPG:] VALIDSIG 0123456789ABCDEF0123456789ABCDEF01234567 2026-12-01 1796083200 0 4 0 1 8 00 0123456789ABCDEF0123456789ABCDEF01234567"
        emit_status "[GNUPG:] TRUST_UNDEFINED 0 pgp"
        exit 0
        ;;
      valid-subkey)
        emit_status "[GNUPG:] GOODSIG 1111222233334444 Release Key <release@example.invalid>"
        emit_status "[GNUPG:] VALIDSIG 1111222233334444555566667777888899990000 2026-12-01 1796083200 0 4 0 1 8 00 0123456789ABCDEF0123456789ABCDEF01234567"
        emit_status "[GNUPG:] TRUST_UNDEFINED 0 pgp"
        exit 0
        ;;
      wrong-signer)
        emit_status "[GNUPG:] GOODSIG FEDCBA9876543210 Other Key <other@example.invalid>"
        emit_status "[GNUPG:] VALIDSIG FEDCBA9876543210FEDCBA9876543210FEDCBA98 2026-12-01 1796083200 0 4 0 1 8 00 FEDCBA9876543210FEDCBA9876543210FEDCBA98"
        emit_status "[GNUPG:] TRUST_UNDEFINED 0 pgp"
        exit 0
        ;;
      expired-sig)
        emit_status "[GNUPG:] EXPSIG 0123456789ABCDEF Release Key <release@example.invalid>"
        emit_status "[GNUPG:] VALIDSIG 0123456789ABCDEF0123456789ABCDEF01234567 2026-12-01 1796083200 1796083201 4 0 1 8 00 0123456789ABCDEF0123456789ABCDEF01234567"
        emit_status "[GNUPG:] TRUST_UNDEFINED 0 pgp"
        exit 0
        ;;
      badsig)
        emit_status "[GNUPG:] BADSIG 0123456789ABCDEF Release Key <release@example.invalid>"
        exit 1
        ;;
    esac
    exit 1
    ;;
esac
exit 0
EOF
chmod +x "$tmp/bin/gpg"

cat >"$tmp/bin/cargo" <<'EOF'
#!/bin/sh
if [ -n "${WREN_TEST_CARGO_LOG:-}" ]; then
  printf '%s\n' "$*" >>"$WREN_TEST_CARGO_LOG"
fi
exit 0
EOF
chmod +x "$tmp/bin/cargo"

# Build a synthetic git repository with a fake build-programs.sh and a signed tag + lightweight tag.
repo=$tmp/repo
mkdir -p "$repo/packaging/repro"
cp "$src/lib.sh" "$repo/packaging/repro/lib.sh"
cat >"$repo/packaging/repro/build-programs.sh" <<'EOF'
#!/bin/sh
set -eu
set_name=$1
out_dir=$2
if [ "${CARGO_NET_OFFLINE:-}" != "true" ]; then
  echo "build-programs stub: expected CARGO_NET_OFFLINE=true" >&2
  exit 1
fi
here=$(cd "$(dirname "$0")" && pwd -P)
. "$here/lib.sh"
mkdir -p "$out_dir"
case $set_name in
  windows-x86_64)
    printf 'stub-wren-exe-v0.1.0\n' >"$out_dir/wren.exe"
    printf 'stub-wren-ca-v0.1.0\n' >"$out_dir/wren_msi_ca.dll"
    sums_write "$out_dir" wren.exe wren_msi_ca.dll
    ;;
  macos-universal)
    mkdir -p "$out_dir/thin/aarch64" "$out_dir/thin/x86_64"
    printf 'stub-wren-uni-v0.1.0\n' >"$out_dir/wren"
    printf 'stub-wren-arm64-v0.1.0\n' >"$out_dir/thin/aarch64/wren"
    printf 'stub-wren-x64-v0.1.0\n' >"$out_dir/thin/x86_64/wren"
    sums_write "$out_dir" wren thin/aarch64/wren thin/x86_64/wren
    ;;
  linux-x86_64)
    printf 'stub-wren-lnx-v0.1.0\n' >"$out_dir/wren"
    sums_write "$out_dir" wren
    ;;
  *)
    exit 64
    ;;
esac
echo "set: $set_name" >"$out_dir/build-info.txt"
EOF
chmod +x "$repo/packaging/repro/build-programs.sh"

git -C "$repo" init -q
git -C "$repo" config user.name "Release Test"
git -C "$repo" config user.email "release@example.invalid"
git -C "$repo" config commit.gpgsign false
git -C "$repo" config tag.gpgsign false
git -C "$repo" add packaging/repro/lib.sh packaging/repro/build-programs.sh
git -C "$repo" commit -q -m "Initial release commit"
PATH="$tmp/bin:$PATH" git -C "$repo" -c "gpg.program=$tmp/bin/gpg" -c "gpg.format=openpgp" \
  tag -s -u "$PIN_FPR" -m "Release v0.1.0" v0.1.0
git -C "$repo" tag v0.1.0-lightweight

key_file=$tmp/tag-key.asc
printf '%s\n' '-----BEGIN PGP PUBLIC KEY BLOCK-----' 'stub-public-key' '-----END PGP PUBLIC KEY BLOCK-----' >"$key_file"

# Precompute expected SHA256SUMS for the stub outputs.
# shellcheck source=packaging/repro/lib.sh
. "$src/lib.sh"
mkdir -p "$tmp/ref-win" "$tmp/ref-mac/thin/aarch64" "$tmp/ref-mac/thin/x86_64" "$tmp/ref-lnx"
printf 'stub-wren-exe-v0.1.0\n' >"$tmp/ref-win/wren.exe"
printf 'stub-wren-ca-v0.1.0\n' >"$tmp/ref-win/wren_msi_ca.dll"
sums_write "$tmp/ref-win" wren.exe wren_msi_ca.dll
ci_win=$tmp/ref-win/SHA256SUMS

printf 'stub-wren-uni-v0.1.0\n' >"$tmp/ref-mac/wren"
printf 'stub-wren-arm64-v0.1.0\n' >"$tmp/ref-mac/thin/aarch64/wren"
printf 'stub-wren-x64-v0.1.0\n' >"$tmp/ref-mac/thin/x86_64/wren"
sums_write "$tmp/ref-mac" wren thin/aarch64/wren thin/x86_64/wren
ci_mac=$tmp/ref-mac/SHA256SUMS

printf 'stub-wren-lnx-v0.1.0\n' >"$tmp/ref-lnx/wren"
sums_write "$tmp/ref-lnx" wren
ci_lnx=$tmp/ref-lnx/SHA256SUMS

ci_bad=$tmp/ci-bad.sums
sed 's/^./0/; s/^0/1/' "$ci_win" >"$ci_bad"

# Make a clean environment helper that strips any real signing/cloud credential vars.
run_rv() {
  # $1 = gpg mode, remaining = extra env VAR=VAL pairs (no spaces), then -- then script args
  gpg_mode=$1
  shift
  extra_envs=
  while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do
    extra_envs="$extra_envs $1"
    shift
  done
  shift
  unset_args=
  env | LC_ALL=C grep -iE '^(WREN_WIN_SIGN_|WREN_LINUX_SIGN_|WREN_NOTARY_|WREN_SIGN_|AZURE_CLIENT_|AZURE_TENANT_ID=|AZURE_FEDERATED_TOKEN_FILE=|AZURE_USERNAME=|AZURE_PASSWORD=|AZURE_CONFIG_DIR=|ARM_CLIENT_|ARM_OIDC_|APPLE_ID=|APP_STORE_CONNECT_)' | cut -d= -f1 >"$tmp/unset_vars" || true
  while IFS= read -r v; do
    [ -n "$v" ] && unset_args="$unset_args -u $v"
  done <"$tmp/unset_vars"
  # shellcheck disable=SC2086
  env $unset_args "PATH=$tmp/bin:$PATH" "WREN_TEST_GPG_MODE=$gpg_mode" \
      $extra_envs sh "$rv" "$@" >"$tmp/out" 2>"$tmp/err"
}

expect_rv() {
  name=$1
  want=$2
  holds=$3
  shift 3
  run_rv "$@"
  got=$?
  if [ "$got" -eq "$want" ] && { [ -z "$holds" ] || grep -q -F -- "$holds" "$tmp/err" || grep -q -F -- "$holds" "$tmp/out"; }; then
    ok
  else
    bad "$name (wanted exit $want holding '$holds', got $got)"
  fi
}

# 1. Build/sign account separation refusals (exit 64, names offending var, never prints secret value).
expect_rv "refuse WREN_WIN_SIGN_ACCOUNT" 64 "  WREN_WIN_SIGN_ACCOUNT" valid-primary WREN_WIN_SIGN_ACCOUNT=secret-acct -- \
  --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "$PIN_FPR" --set windows-x86_64 --ci-sums "$ci_win" --out "$tmp/o-ref1"
if ! grep -q 'secret-acct' "$tmp/err"; then ok; else bad "signing env refusal printed secret value"; fi

expect_rv "refuse WREN_NOTARY_KEY" 64 "  WREN_NOTARY_KEY" valid-primary WREN_NOTARY_KEY=secret-notary -- \
  --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "$PIN_FPR" --set windows-x86_64 --ci-sums "$ci_win" --out "$tmp/o-ref2"

expect_rv "refuse AZURE_CLIENT_SECRET" 64 "  AZURE_CLIENT_SECRET" valid-primary AZURE_CLIENT_SECRET=secret-az -- \
  --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "$PIN_FPR" --set windows-x86_64 --ci-sums "$ci_win" --out "$tmp/o-ref3"

expect_rv "refuse WREN_LINUX_SIGN_FPR" 64 "  WREN_LINUX_SIGN_FPR" valid-primary WREN_LINUX_SIGN_FPR=secret-lnx-fpr -- \
  --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "$PIN_FPR" --set linux-x86_64 --ci-sums "$ci_lnx" --out "$tmp/o-ref3b"
if ! grep -q 'secret-lnx-fpr' "$tmp/err"; then ok; else bad "WREN_LINUX_SIGN_FPR refusal printed value"; fi

# 2. Argument refusals (exit 64).
expect_rv "bad fingerprint length" 64 "40 hexadecimal" valid-primary -- \
  --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "012345" --set windows-x86_64 --ci-sums "$ci_win" --out "$tmp/o-ref4"

expect_rv "bad tag traversal" 64 "bad --tag" valid-primary -- \
  --repo "$repo" --tag "../v0.1.0" --key-file "$key_file" --fingerprint "$PIN_FPR" --set windows-x86_64 --ci-sums "$ci_win" --out "$tmp/o-ref5"

expect_rv "unknown set" 64 "unknown --set" valid-primary -- \
  --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "$PIN_FPR" --set bad-set --ci-sums "$ci_win" --out "$tmp/o-ref6"

mkdir -p "$tmp/non-empty"
: >"$tmp/non-empty/existing"
expect_rv "non-empty out dir" 64 "not empty" valid-primary -- \
  --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "$PIN_FPR" --set windows-x86_64 --ci-sums "$ci_win" --out "$tmp/non-empty"

expect_rv "ci-sums missing required file" 64 "lacks an entry" valid-primary -- \
  --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "$PIN_FPR" --set macos-universal --ci-sums "$ci_win" --out "$tmp/o-ref7"

# 3. Tag / key-file verification failures (exit 1, writes nothing to --out).
expect_rv "key-file with 2 primary keys refused" 1 "exactly 1 primary" two-keys -- \
  --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "$PIN_FPR" --set windows-x86_64 --ci-sums "$ci_win" --out "$tmp/o-f1"

expect_rv "key-file with wrong fingerprint refused" 1 "does not match pinned" wrong-keyfile -- \
  --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "$PIN_FPR" --set windows-x86_64 --ci-sums "$ci_win" --out "$tmp/o-f2"

expect_rv "lightweight unsigned tag refused" 1 "annotated signed tag" valid-primary -- \
  --repo "$repo" --tag v0.1.0-lightweight --key-file "$key_file" --fingerprint "$PIN_FPR" --set windows-x86_64 --ci-sums "$ci_win" --out "$tmp/o-f3"

expect_rv "BADSIG refused" 1 "git verify-tag failed" badsig -- \
  --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "$PIN_FPR" --set windows-x86_64 --ci-sums "$ci_win" --out "$tmp/o-f4"

expect_rv "EXPSIG refused" 1 "EXPSIG" expired-sig -- \
  --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "$PIN_FPR" --set windows-x86_64 --ci-sums "$ci_win" --out "$tmp/o-f5"

expect_rv "wrong signer primary fingerprint refused" 1 "expected pinned" wrong-signer -- \
  --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "$PIN_FPR" --set windows-x86_64 --ci-sums "$ci_win" --out "$tmp/o-f6"

# 4. --plan-only: verifies tag, calls cargo 0 times, does not create --out.
cargo_log=$tmp/cargo.log
expect_rv "plan-only succeeds" 0 "plan only" valid-primary WREN_TEST_CARGO_LOG="$cargo_log" -- \
  --plan-only --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "$PIN_FPR" --set windows-x86_64 --ci-sums "$ci_win" --out "$tmp/o-plan"
if [ ! -e "$tmp/o-plan" ] && [ ! -e "$cargo_log" ]; then ok; else bad "--plan-only created --out or ran cargo"; fi

# 5. Full offline rebuild (windows-x86_64, primary key sig) matches CI and writes outputs + record.
expect_rv "full windows rebuild matches CI" 0 "matches CI byte for byte" valid-primary WREN_TEST_CARGO_LOG="$cargo_log" -- \
  --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "$PIN_FPR" --set windows-x86_64 --ci-sums "$ci_win" --out "$tmp/o-win"
if [ -f "$tmp/o-win/wren.exe" ] && [ -f "$tmp/o-win/wren_msi_ca.dll" ] &&
   [ -f "$tmp/o-win/SHA256SUMS" ] && [ -f "$tmp/o-win/rebuild-record.txt" ] &&
   grep -q '^fetch --locked$' "$cargo_log" &&
   grep -q "^pinned_tag_key_fingerprint: $PIN_FPR$" "$tmp/o-win/rebuild-record.txt"; then
  ok
else
  bad "windows rebuild output or cargo fetch --locked missing"
fi

# 6. Full offline rebuild (macos-universal, subkey sig bound to pinned primary, --skip-fetch).
rm -f "$cargo_log"
expect_rv "macos subkey rebuild with --skip-fetch" 0 "matches CI byte for byte" valid-subkey WREN_TEST_CARGO_LOG="$cargo_log" -- \
  --skip-fetch --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "$PIN_FPR" --set macos-universal --ci-sums "$ci_mac" --out "$tmp/o-mac"
if [ -f "$tmp/o-mac/wren" ] && [ -f "$tmp/o-mac/thin/aarch64/wren" ] && [ -f "$tmp/o-mac/thin/x86_64/wren" ] && [ ! -e "$cargo_log" ]; then
  ok
else
  bad "macos rebuild output missing or --skip-fetch still called cargo"
fi

# 7. CI hash mismatch refuses to write --out and exits 1.
expect_rv "CI hash mismatch fails closed" 1 "do NOT sign" valid-primary -- \
  --skip-fetch --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "$PIN_FPR" --set windows-x86_64 --ci-sums "$ci_bad" --out "$tmp/o-mismatch"
if [ ! -e "$tmp/o-mismatch" ]; then ok; else bad "CI mismatch still created --out"; fi

# 8. SSH release-tag verification (FIDO2 / OpenSSH format, owner-steps Part 2c(ii)).
expect_rv "unknown key-format refused" 64 "unknown --key-format" valid-primary -- \
  --key-format bogus --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "$PIN_FPR" --set linux-x86_64 --ci-sums "$ci_lnx" --out "$tmp/o-sref1"

expect_rv "short SSH fingerprint refused" 64 "43-base64-chars" valid-primary -- \
  --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "SHA256:tooshort" --set linux-x86_64 --ci-sums "$ci_lnx" --out "$tmp/o-sref2"

expect_rv "explicit ssh format rejects hex fingerprint" 64 "must start with SHA256:" valid-primary -- \
  --key-format ssh --repo "$repo" --tag v0.1.0 --key-file "$key_file" --fingerprint "$PIN_FPR" --set linux-x86_64 --ci-sums "$ci_lnx" --out "$tmp/o-sref3"

if command -v ssh-keygen >/dev/null 2>&1; then
  ssh-keygen -q -t ed25519 -N "" -C "wren-release-test" -f "$tmp/ssh-k1"
  ssh-keygen -q -t ed25519 -N "" -C "wren-other-test" -f "$tmp/ssh-k2"
  SSH_FPR1=$(ssh-keygen -lf "$tmp/ssh-k1.pub" | awk '{ sub(/\r$/, ""); print $2; exit 0 }')
  SSH_FPR2=$(ssh-keygen -lf "$tmp/ssh-k2.pub" | awk '{ sub(/\r$/, ""); print $2; exit 0 }')

  expect_rv "explicit openpgp format rejects SSH fingerprint" 64 "40 hexadecimal" valid-primary -- \
    --key-format openpgp --repo "$repo" --tag v0.1.0 --key-file "$tmp/ssh-k1.pub" --fingerprint "$SSH_FPR1" --set linux-x86_64 --ci-sums "$ci_lnx" --out "$tmp/o-sref4"

  # Sign annotated tags with real ssh-keygen (no hardware token needed for ed25519 test keys).
  k1_pub_git=$tmp/ssh-k1.pub
  k2_pub_git=$tmp/ssh-k2.pub
  if command -v cygpath >/dev/null 2>&1; then
    k1_pub_git=$(cygpath -m "$tmp/ssh-k1.pub")
    k2_pub_git=$(cygpath -m "$tmp/ssh-k2.pub")
  fi
  git -C "$repo" -c gpg.format=ssh -c "user.signingkey=$k1_pub_git" tag -s -m "Release v0.1.0 (SSH)" v0.1.0-ssh
  git -C "$repo" -c gpg.format=ssh -c "user.signingkey=$k2_pub_git" tag -s -m "Release v0.1.0 (other SSH)" v0.1.0-ssh-other

  cat "$tmp/ssh-k1.pub" "$tmp/ssh-k2.pub" >"$tmp/ssh-two.pub"
  printf 'ssh-dss AAAAB3NzaC1kc3MAAACBAAAA\n' >"$tmp/ssh-badtype.pub"

  expect_rv "SSH key-file with 2 keys refused" 1 "exactly 1 SSH public key" valid-primary -- \
    --repo "$repo" --tag v0.1.0-ssh --key-file "$tmp/ssh-two.pub" --fingerprint "$SSH_FPR1" --set linux-x86_64 --ci-sums "$ci_lnx" --out "$tmp/o-sf1"

  expect_rv "SSH key-file with unsupported key type refused" 1 "unsupported SSH key type" valid-primary -- \
    --repo "$repo" --tag v0.1.0-ssh --key-file "$tmp/ssh-badtype.pub" --fingerprint "$SSH_FPR1" --set linux-x86_64 --ci-sums "$ci_lnx" --out "$tmp/o-sf2"

  expect_rv "SSH key-file fingerprint mismatch refused" 1 "does not match pinned" valid-primary -- \
    --repo "$repo" --tag v0.1.0-ssh --key-file "$tmp/ssh-k2.pub" --fingerprint "$SSH_FPR1" --set linux-x86_64 --ci-sums "$ci_lnx" --out "$tmp/o-sf3"

  expect_rv "SSH tag signed by unpinned key refused" 1 "git verify-tag failed" valid-primary -- \
    --repo "$repo" --tag v0.1.0-ssh-other --key-file "$tmp/ssh-k1.pub" --fingerprint "$SSH_FPR1" --set linux-x86_64 --ci-sums "$ci_lnx" --out "$tmp/o-sf4"

  expect_rv "OpenPGP tag refused when SSH key format pinned" 1 "expected an SSH-signed tag" valid-primary -- \
    --repo "$repo" --tag v0.1.0 --key-file "$tmp/ssh-k1.pub" --fingerprint "$SSH_FPR1" --set linux-x86_64 --ci-sums "$ci_lnx" --out "$tmp/o-sf5"

  expect_rv "SSH tag refused when OpenPGP key format pinned" 1 "expected an OpenPGP-signed tag" valid-primary -- \
    --repo "$repo" --tag v0.1.0-ssh --key-file "$key_file" --fingerprint "$PIN_FPR" --set linux-x86_64 --ci-sums "$ci_lnx" --out "$tmp/o-sf6"

  rm -f "$cargo_log"
  expect_rv "SSH plan-only auto-detect succeeds" 0 "plan only" valid-primary WREN_TEST_CARGO_LOG="$cargo_log" -- \
    --plan-only --repo "$repo" --tag v0.1.0-ssh --key-file "$tmp/ssh-k1.pub" --fingerprint "$SSH_FPR1" --set linux-x86_64 --ci-sums "$ci_lnx" --out "$tmp/o-splan"
  if [ ! -e "$tmp/o-splan" ] && [ ! -e "$cargo_log" ]; then ok; else bad "SSH --plan-only created --out or ran cargo"; fi

  expect_rv "full linux rebuild from SSH-signed tag matches CI" 0 "matches CI byte for byte" valid-primary -- \
    --skip-fetch --key-format ssh --repo "$repo" --tag v0.1.0-ssh --key-file "$tmp/ssh-k1.pub" --fingerprint "$SSH_FPR1" --set linux-x86_64 --ci-sums "$ci_lnx" --out "$tmp/o-lnx"
  if [ -f "$tmp/o-lnx/wren" ] && [ -f "$tmp/o-lnx/SHA256SUMS" ] && [ -f "$tmp/o-lnx/rebuild-record.txt" ] &&
     grep -q '^pinned_tag_key_format: ssh$' "$tmp/o-lnx/rebuild-record.txt" &&
     grep -q "^pinned_tag_key_fingerprint: $SSH_FPR1$" "$tmp/o-lnx/rebuild-record.txt"; then
    ok
  else
    bad "SSH linux rebuild output or rebuild-record.txt missing expected fields"
  fi
  : "$SSH_FPR2"
else
  bad "ssh-keygen not available on PATH for SSH release-tag tests"
fi

# Silence unused variable check for OTHER_FPR / SUB_FPR (kept as documented constants above).
: "$OTHER_FPR" "$SUB_FPR"

echo "test-rebuild-verify: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
