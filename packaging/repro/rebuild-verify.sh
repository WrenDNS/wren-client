#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Independent offline rebuild from an owner-signed release tag (design sections 8.3, 8.6 and 12
# step 11).
#
#   sh packaging/repro/rebuild-verify.sh [options]
#     --repo <url-or-path>     Git repository holding the signed release tag
#     --tag <tag>              Signed release tag to verify and build
#     --key-file <file>        Public key file of the owner's release-tag key (or WREN_TAG_KEY_FILE):
#                              ASCII-armored OpenPGP key (.asc) or single-line SSH public key (.pub)
#     --fingerprint <fpr>      Pinned fingerprint (or WREN_TAG_KEY_FINGERPRINT):
#                              40-hex OpenPGP primary fingerprint or SHA256:<base64> SSH fingerprint
#     --key-format <fmt>       Optional: auto (default), openpgp, or ssh (or WREN_TAG_KEY_FORMAT)
#     --set <set>              Build set: windows-x86_64, macos-universal, or linux-x86_64
#     --ci-sums <file>         CI's independent SHA256SUMS file for <set>
#     --out <dir>              Output folder (must not exist or must be empty)
#     --plan-only              Verify tag signature and CI hashes, then exit 0 without building
#     --skip-fetch             Skip `cargo fetch --locked` (use when CARGO_HOME is already offline)
#
# Runs as the build account only. It refuses to start when signing or cloud credential variables
# are present in the environment (design 8.3: the build account never holds a signing credential).
# All work (isolated GNUPGHOME or temporary SSH allowed_signers, throwaway clone, target folder,
# optional throwaway CARGO_HOME) happens under a temporary folder that is deleted on exit. Nothing
# is written to --out unless the tag signature verifies against the pinned key fingerprint AND
# every rebuilt program hash equals CI's independent --ci-sums byte for byte.
#
# Exit codes: 0 verified (and built unless --plan-only), 64 refused or bad arguments, 1 failure.
# Works with dash, BSD tools (macOS) and Git Bash.

set -eu

HERE=$(cd "$(dirname "$0")" && pwd -P)
# Source lib.sh from this checkout before inspecting any fetched commit.
# shellcheck source=packaging/repro/lib.sh
. "$HERE/lib.sh"

usage() {
  cat >&2 <<'EOF'
usage: rebuild-verify.sh [--plan-only] [--skip-fetch] [--key-format auto|openpgp|ssh]
         --repo <url-or-path> --tag <tag>
         --key-file <pub.asc|key.pub> --fingerprint <40-hex|SHA256:...>
         --set <windows-x86_64|macos-universal|linux-x86_64>
         --ci-sums <file> --out <dir>
EOF
  exit 64
}

die_refuse() {
  echo "rebuild-verify: $*" >&2
  exit 64
}

die_fail() {
  echo "rebuild-verify: FAILED: $*" >&2
  exit 1
}

REPO=
TAG=
KEY_FILE=${WREN_TAG_KEY_FILE:-}
FPR_RAW=${WREN_TAG_KEY_FINGERPRINT:-}
KEY_FORMAT=${WREN_TAG_KEY_FORMAT:-auto}
SET=
CI_SUMS=
OUT=
PLAN_ONLY=0
SKIP_FETCH=0

while [ "$#" -gt 0 ]; do
  case $1 in
    --repo)
      [ "$#" -ge 2 ] || usage
      REPO=$2
      shift 2
      ;;
    --tag)
      [ "$#" -ge 2 ] || usage
      TAG=$2
      shift 2
      ;;
    --key-file)
      [ "$#" -ge 2 ] || usage
      KEY_FILE=$2
      shift 2
      ;;
    --fingerprint)
      [ "$#" -ge 2 ] || usage
      FPR_RAW=$2
      shift 2
      ;;
    --key-format)
      [ "$#" -ge 2 ] || usage
      KEY_FORMAT=$2
      shift 2
      ;;
    --set)
      [ "$#" -ge 2 ] || usage
      SET=$2
      shift 2
      ;;
    --ci-sums)
      [ "$#" -ge 2 ] || usage
      CI_SUMS=$2
      shift 2
      ;;
    --out)
      [ "$#" -ge 2 ] || usage
      OUT=$2
      shift 2
      ;;
    --plan-only)
      PLAN_ONLY=1
      shift
      ;;
    --skip-fetch)
      SKIP_FETCH=1
      shift
      ;;
    -h | --help)
      usage
      ;;
    *)
      echo "rebuild-verify: unknown argument: $1" >&2
      usage
      ;;
  esac
done

# Resolve relative paths before moving directories.
abs_existing_file() {
  _a_dir=$(dirname "$1")
  _a_base=$(basename "$1")
  _a_abs=$(cd "$_a_dir" 2>/dev/null && pwd -P) || return 1
  printf '%s/%s\n' "${_a_abs%/}" "$_a_base"
}

abs_out_dir() {
  case $1 in
    /* | [A-Za-z]:*) printf '%s\n' "$1" ;;
    *) printf '%s/%s\n' "${PWD%/}" "$1" ;;
  esac
}

windows=0
case $(uname -s) in
  MINGW* | MSYS* | CYGWIN*) windows=1 ;;
esac

# 1. Build/sign account separation: refuse any signing or cloud credential environment variable.
# Only variable names are printed, never their values.
grep_flags=-E
if [ "$windows" = 1 ]; then grep_flags=-iE; fi
bad_sign_env=$(env | LC_ALL=C grep "$grep_flags" '^(WREN_WIN_SIGN_|WREN_LINUX_SIGN_|WREN_NOTARY_|WREN_SIGN_|AZURE_CLIENT_|AZURE_TENANT_ID=|AZURE_FEDERATED_TOKEN_FILE=|AZURE_USERNAME=|AZURE_PASSWORD=|AZURE_CONFIG_DIR=|ARM_CLIENT_|ARM_OIDC_|APPLE_ID=|APP_STORE_CONNECT_)' | cut -d= -f1 || true)
if [ -n "$bad_sign_env" ]; then
  echo "rebuild-verify: signing or cloud credential environment variables are set in the build environment:" >&2
  # shellcheck disable=SC2086
  printf '  %s\n' $bad_sign_env >&2
  echo "Run the rebuild as the separate build account with no signing credentials (design 8.3)." >&2
  exit 64
fi

# 2. Validate required arguments and set.
[ -n "$REPO" ] || die_refuse "missing --repo"
[ -n "$TAG" ] || die_refuse "missing --tag"
[ -n "$KEY_FILE" ] || die_refuse "missing --key-file (or WREN_TAG_KEY_FILE)"
[ -n "$FPR_RAW" ] || die_refuse "missing --fingerprint (or WREN_TAG_KEY_FINGERPRINT)"
[ -n "$SET" ] || die_refuse "missing --set"
[ -n "$CI_SUMS" ] || die_refuse "missing --ci-sums"
[ -n "$OUT" ] || die_refuse "missing --out"

case $TAG in
  -* | *..* | */* | *[!A-Za-z0-9._+-]*)
    die_refuse "bad --tag '$TAG' (letters, digits, '.', '_', '+', '-' only; no leading '-' or '..')"
    ;;
esac

case $KEY_FORMAT in
  auto)
    case $FPR_RAW in
      SHA256:*) KEY_FORMAT=ssh ;;
      *) KEY_FORMAT=openpgp ;;
    esac
    ;;
  openpgp | ssh) ;;
  *)
    die_refuse "unknown --key-format '$KEY_FORMAT' (expected auto, openpgp, or ssh)"
    ;;
esac

if [ "$KEY_FORMAT" = openpgp ]; then
  FPR=$(printf '%s' "$FPR_RAW" | tr 'a-f' 'A-F' | tr -d ' ')
  case $FPR in
    *[!0-9A-F]*) die_refuse "bad --fingerprint: OpenPGP fingerprint must be 40 hexadecimal characters" ;;
  esac
  if [ "${#FPR}" -ne 40 ]; then
    die_refuse "bad --fingerprint: OpenPGP fingerprint must be 40 hexadecimal characters (got ${#FPR})"
  fi
else
  FPR=$FPR_RAW
  case $FPR in
    SHA256:*)
      _fpr_body=${FPR#SHA256:}
      _fpr_body=${_fpr_body%=}
      case $_fpr_body in
        '' | *[!A-Za-z0-9+/]*)
          die_refuse "bad --fingerprint: SSH fingerprint must be SHA256:<base64>"
          ;;
      esac
      if [ "${#_fpr_body}" -ne 43 ]; then
        die_refuse "bad --fingerprint: SSH fingerprint must be SHA256:<43-base64-chars> (got ${#_fpr_body})"
      fi
      ;;
    *)
      die_refuse "bad --fingerprint: SSH fingerprint must start with SHA256:"
      ;;
  esac
fi

case $SET in
  windows-x86_64)
    EXPECTED_FILES="wren.exe wren_msi_ca.dll"
    ;;
  macos-universal)
    EXPECTED_FILES="wren thin/aarch64/wren thin/x86_64/wren"
    ;;
  linux-x86_64)
    EXPECTED_FILES="wren"
    ;;
  *)
    die_refuse "unknown --set '$SET' (expected windows-x86_64, macos-universal, or linux-x86_64)"
    ;;
esac

if [ ! -f "$KEY_FILE" ] || [ ! -r "$KEY_FILE" ]; then
  die_refuse "cannot read --key-file: $KEY_FILE"
fi
KEY_FILE=$(abs_existing_file "$KEY_FILE") || die_refuse "cannot resolve --key-file: $KEY_FILE"

if [ ! -f "$CI_SUMS" ] || [ ! -r "$CI_SUMS" ]; then
  die_refuse "cannot read --ci-sums: $CI_SUMS"
fi
CI_SUMS=$(abs_existing_file "$CI_SUMS") || die_refuse "cannot resolve --ci-sums: $CI_SUMS"

OUT=$(abs_out_dir "$OUT")
if [ -e "$OUT" ]; then
  if [ ! -d "$OUT" ] || [ -n "$(ls -A "$OUT" 2>/dev/null)" ]; then
    die_refuse "the --out folder exists and is not empty: $OUT"
  fi
fi

# If --repo is a local directory path, resolve it before chdir.
if [ -d "$REPO" ]; then
  REPO=$(cd "$REPO" && pwd -P)
fi

command -v git >/dev/null 2>&1 || die_refuse "git not found on PATH"
gpg_bin=
ssh_keygen_bin=
if [ "$KEY_FORMAT" = openpgp ]; then
  gpg_bin=$(command -v gpg 2>/dev/null || true)
  [ -n "$gpg_bin" ] || die_refuse "gpg not found on PATH"
else
  if [ -n "${WREN_SSH_KEYGEN:-}" ]; then
    ssh_keygen_bin=$WREN_SSH_KEYGEN
  else
    ssh_keygen_bin=$(command -v ssh-keygen 2>/dev/null || true)
  fi
  [ -n "$ssh_keygen_bin" ] || die_refuse "ssh-keygen not found on PATH"
  if [ ! -x "$ssh_keygen_bin" ] && ! command -v "$ssh_keygen_bin" >/dev/null 2>&1; then
    die_refuse "ssh-keygen is not executable: $ssh_keygen_bin"
  fi
fi

# 3. Validate CI SHA256SUMS format and confirm every expected file for --set is listed.
parse_sums() {
  _ps_file=$1
  _ps_out=$2
  : >"$_ps_out"
  awk '
    /^[[:space:]]*$/ { next }
    {
      hash = tolower(substr($0, 1, 64))
      if (length(hash) != 64 || hash !~ /^[0-9a-f]+$/) {
        print "malformed line " NR > "/dev/stderr"
        exit 1
      }
      rest = substr($0, 65)
      if (rest !~ /^[ \t]+\*?[^ \t]/) {
        print "malformed line " NR > "/dev/stderr"
        exit 1
      }
      sub(/^[ \t]+\*?/, "", rest)
      sub(/[ \t\r]+$/, "", rest)
      if (rest == "") {
        print "empty file name on line " NR > "/dev/stderr"
        exit 1
      }
      if (seen[rest]++) {
        print "duplicate entry " rest > "/dev/stderr"
        exit 1
      }
      print hash "  " rest
    }
  ' "$_ps_file" >"$_ps_out"
}

lookup_sum() {
  awk -v target="$2" '
    {
      h = substr($0, 1, 64)
      n = substr($0, 67)
      if (n == target) { print h; found = 1; exit 0 }
    }
    END { if (!found) exit 1 }
  ' "$1"
}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

ci_parsed=$work/ci.sums
if ! parse_sums "$CI_SUMS" "$ci_parsed"; then
  die_refuse "malformed --ci-sums file: $CI_SUMS"
fi
for f in $EXPECTED_FILES; do
  if ! lookup_sum "$ci_parsed" "$f" >/dev/null; then
    die_refuse "--ci-sums lacks an entry for '$f' (required for set $SET)"
  fi
done

# 4. Prepare isolated key verification state and assert --key-file holds exactly 1 pinned key.
gnupg_dir=
allowed_signers=
if [ "$KEY_FORMAT" = openpgp ]; then
  gnupg_dir=$work/gnupg
  mkdir -p "$gnupg_dir"
  chmod 700 "$gnupg_dir" 2>/dev/null || true

  if ! GNUPGHOME="$gnupg_dir" "$gpg_bin" --batch --no-tty --quiet --import "$KEY_FILE" >"$work/import.out" 2>"$work/import.err"; then
    cat "$work/import.err" >&2
    die_fail "gpg failed to import --key-file"
  fi

  pub_fprs=$(GNUPGHOME="$gnupg_dir" "$gpg_bin" --batch --no-tty --with-colons --fingerprint | awk -F: '
    $1 == "pub" { want = 1; next }
    $1 == "sub" { want = 0; next }
    $1 == "fpr" && want == 1 { print toupper($10); want = 0 }
  ')
  pub_count=$(printf '%s\n' "$pub_fprs" | awk 'NF { c++ } END { print c + 0 }')
  if [ "$pub_count" -ne 1 ]; then
    die_fail "--key-file must contain exactly 1 primary OpenPGP key (found $pub_count)"
  fi
  if [ "$pub_fprs" != "$FPR" ]; then
    die_fail "--key-file primary fingerprint ($pub_fprs) does not match pinned --fingerprint ($FPR)"
  fi
else
  ssh_pub_lines=$work/ssh-pub-lines.txt
  awk '
    { sub(/\r$/, "") }
    /^[[:space:]]*$/ || /^[[:space:]]*#/ { next }
    { print }
  ' "$KEY_FILE" >"$ssh_pub_lines"
  ssh_key_count=$(awk 'END { print NR + 0 }' "$ssh_pub_lines")
  if [ "$ssh_key_count" -ne 1 ]; then
    die_fail "--key-file must contain exactly 1 SSH public key (found $ssh_key_count)"
  fi
  ssh_pub_type=$(awk '{ print $1 }' "$ssh_pub_lines")
  ssh_pub_blob=$(awk '{ print $2 }' "$ssh_pub_lines")
  case $ssh_pub_type in
    sk-ssh-ed25519@openssh.com | sk-ecdsa-sha2-nistp256@openssh.com | ssh-ed25519 | ecdsa-sha2-nistp256 | ecdsa-sha2-nistp384 | ecdsa-sha2-nistp521 | ssh-rsa) ;;
    *) die_fail "--key-file has unsupported SSH key type '$ssh_pub_type'" ;;
  esac
  case $ssh_pub_blob in
    '' | *[!A-Za-z0-9+/=]*) die_fail "--key-file has malformed SSH public key data" ;;
  esac
  printf '%s %s\n' "$ssh_pub_type" "$ssh_pub_blob" >"$work/tag.pub"
  tag_pub_path=$work/tag.pub
  if [ "$windows" = 1 ] && command -v cygpath >/dev/null 2>&1; then
    tag_pub_path=$(cygpath -m "$work/tag.pub")
  fi
  if ! "$ssh_keygen_bin" -lf "$tag_pub_path" >"$work/ssh-fp.out" 2>"$work/ssh-fp.err"; then
    cat "$work/ssh-fp.err" >&2
    die_fail "ssh-keygen failed to read --key-file"
  fi
  ssh_fp_count=$(awk 'NF { c++ } END { print c + 0 }' "$work/ssh-fp.out")
  if [ "$ssh_fp_count" -ne 1 ]; then
    die_fail "--key-file must contain exactly 1 SSH public key (ssh-keygen reported $ssh_fp_count)"
  fi
  pub_fpr=$(awk '{ sub(/\r$/, ""); print $2; exit 0 }' "$work/ssh-fp.out")
  if [ "$pub_fpr" != "$FPR" ]; then
    die_fail "--key-file SSH fingerprint ($pub_fpr) does not match pinned --fingerprint ($FPR)"
  fi
  allowed_signers=$work/allowed_signers
  printf 'wren-release namespaces="git" %s %s\n' "$ssh_pub_type" "$ssh_pub_blob" >"$allowed_signers"
fi

# 5. Fetch the single release tag into a throwaway repository and verify its signature.
src_dir=$work/src
mkdir -p "$src_dir"
git init -q "$src_dir"
if ! git -C "$src_dir" fetch -q --no-tags --depth 1 "$REPO" "refs/tags/$TAG:refs/tags/$TAG"; then
  die_fail "could not fetch tag '$TAG' from repository"
fi

tag_type=$(git -C "$src_dir" cat-file -t "refs/tags/$TAG" 2>/dev/null || true)
if [ "$tag_type" != "tag" ]; then
  die_fail "ref 'refs/tags/$TAG' is type '$tag_type', expected an annotated signed tag"
fi

tag_obj=$work/tag.obj
git -C "$src_dir" cat-file tag "refs/tags/$TAG" >"$tag_obj"

verify_rc=0
if [ "$KEY_FORMAT" = openpgp ]; then
  if ! LC_ALL=C grep -q '^-----BEGIN PGP SIGNATURE-----$' "$tag_obj"; then
    die_fail "tag '$TAG' does not carry an OpenPGP signature (expected an OpenPGP-signed tag)"
  fi
  GNUPGHOME="$gnupg_dir" git -C "$src_dir" -c "gpg.program=$gpg_bin" -c "gpg.format=openpgp" \
    verify-tag --raw "$TAG" >"$work/verify.out" 2>"$work/verify.err" || verify_rc=$?
  if [ "$verify_rc" -ne 0 ]; then
    cat "$work/verify.err" >&2
    die_fail "git verify-tag failed on '$TAG' (exit $verify_rc)"
  fi

  if LC_ALL=C grep -Eq '^\[GNUPG:\] (BADSIG|ERRSIG|EXPSIG|EXPKEYSIG|REVKEYSIG|NO_PUBKEY)( |$)' "$work/verify.err"; then
    cat "$work/verify.err" >&2
    die_fail "tag '$TAG' signature status is not clean"
  fi
  if ! LC_ALL=C grep -q '^\[GNUPG:\] GOODSIG ' "$work/verify.err"; then
    cat "$work/verify.err" >&2
    die_fail "tag '$TAG' verification output lacked GOODSIG"
  fi
  sig_primary=$(awk '
    $1 == "[GNUPG:]" && $2 == "VALIDSIG" {
      if (NF >= 12 && $12 != "") { print toupper($12) } else { print toupper($3) }
      exit 0
    }
  ' "$work/verify.err")
  if [ "$sig_primary" != "$FPR" ]; then
    die_fail "tag '$TAG' was signed by primary fingerprint '${sig_primary:-<none>}', expected pinned '$FPR'"
  fi
else
  if ! LC_ALL=C grep -q '^-----BEGIN SSH SIGNATURE-----$' "$tag_obj"; then
    die_fail "tag '$TAG' does not carry an SSH signature (expected an SSH-signed tag)"
  fi
  as_path=$allowed_signers
  if [ "$windows" = 1 ] && command -v cygpath >/dev/null 2>&1; then
    as_path=$(cygpath -m "$allowed_signers")
  fi
  git -C "$src_dir" \
    -c "gpg.format=ssh" \
    -c "gpg.ssh.program=$ssh_keygen_bin" \
    -c "gpg.ssh.allowedSignersFile=$as_path" \
    -c "gpg.ssh.revocationFile=" \
    verify-tag "$TAG" >"$work/verify.out" 2>"$work/verify.err" || verify_rc=$?
  if [ "$verify_rc" -ne 0 ]; then
    cat "$work/verify.err" >&2
    die_fail "git verify-tag failed on '$TAG' (exit $verify_rc)"
  fi
  if LC_ALL=C grep -Eiq '(No principal matched|BAD signature|ERROR)' "$work/verify.err"; then
    cat "$work/verify.err" >&2
    die_fail "tag '$TAG' SSH signature status is not clean"
  fi
  if ! LC_ALL=C grep -Eq '^Good "git" signature for wren-release with [A-Za-z0-9_-]+ key SHA256:' "$work/verify.err"; then
    cat "$work/verify.err" >&2
    die_fail "tag '$TAG' SSH verification output lacked Good \"git\" signature for wren-release"
  fi
  sig_fpr=$(awk '/^Good "git" signature for wren-release with / { sub(/\r$/, ""); print $NF; exit 0 }' "$work/verify.err")
  if [ "$sig_fpr" != "$FPR" ]; then
    die_fail "tag '$TAG' was signed by SSH key '${sig_fpr:-<none>}', expected pinned '$FPR'"
  fi
fi

commit=$(git -C "$src_dir" rev-parse --verify "refs/tags/$TAG^{commit}")
git -C "$src_dir" checkout -q --detach "$commit"

echo "rebuild-verify: verified signed tag $TAG -> commit $commit"
echo "rebuild-verify: pinned $KEY_FORMAT key fingerprint $FPR"
echo "rebuild-verify: set $SET"
for f in $EXPECTED_FILES; do
  ci_h=$(lookup_sum "$ci_parsed" "$f")
  echo "rebuild-verify: expected CI sha256  $ci_h  $f"
done

if [ "$PLAN_ONLY" = 1 ]; then
  echo "rebuild-verify: plan only; no dependency fetch, no build, no output written"
  exit 0
fi

# 6. Fetch locked dependencies (unless --skip-fetch), then build offline in throwaway folders.
if [ "$SKIP_FETCH" = 0 ]; then
  command -v cargo >/dev/null 2>&1 || die_fail "cargo not found on PATH"
  if [ -z "${CARGO_HOME:-}" ]; then
    CARGO_HOME=$work/cargo-home
    export CARGO_HOME
    mkdir -p "$CARGO_HOME"
  fi
  echo "rebuild-verify: fetching locked dependencies (cargo fetch --locked)"
  if ! (cd "$src_dir" && cargo fetch --locked); then
    die_fail "cargo fetch --locked failed"
  fi
fi

build_out=$work/out
build_target=$work/target
echo "rebuild-verify: building set $SET offline (CARGO_NET_OFFLINE=true)"
if ! (
  export CARGO_NET_OFFLINE=true
  export CARGO_TARGET_DIR="$build_target"
  sh "$src_dir/packaging/repro/build-programs.sh" "$SET" "$build_out"
); then
  die_fail "offline build-programs.sh failed for set $SET"
fi

# 7. Compare every rebuilt program hash against BOTH build-programs.sh SHA256SUMS and CI's --ci-sums.
built_sums=$work/built.sums
if [ ! -f "$build_out/SHA256SUMS" ]; then
  die_fail "build-programs.sh did not produce SHA256SUMS"
fi
if ! parse_sums "$build_out/SHA256SUMS" "$built_sums"; then
  die_fail "build-programs.sh produced malformed SHA256SUMS"
fi

mismatch=0
for f in $EXPECTED_FILES; do
  if [ ! -f "$build_out/$f" ]; then
    echo "rebuild-verify: missing rebuilt file: $f" >&2
    mismatch=1
    continue
  fi
  actual_h=$(hash_of "$build_out/$f") || die_fail "cannot hash rebuilt file: $f"
  built_h=$(lookup_sum "$built_sums" "$f" 2>/dev/null || true)
  ci_h=$(lookup_sum "$ci_parsed" "$f")
  if [ "$actual_h" != "$built_h" ]; then
    echo "rebuild-verify: rebuilt $f hash ($actual_h) differs from build SHA256SUMS ($built_h)" >&2
    mismatch=1
  fi
  if [ "$actual_h" != "$ci_h" ]; then
    echo "rebuild-verify: rebuilt $f hash ($actual_h) does NOT match CI ($ci_h)" >&2
    mismatch=1
  fi
done
if [ "$mismatch" -ne 0 ]; then
  die_fail "rebuilt binaries do not match CI SHA256SUMS; do NOT sign"
fi

# 8. Copy verified outputs into --out only after every check has passed.
mkdir -p "$OUT"
for f in $EXPECTED_FILES; do
  f_dir=$(dirname "$f")
  if [ "$f_dir" != "." ]; then
    mkdir -p "$OUT/$f_dir"
  fi
  cp "$build_out/$f" "$OUT/$f"
done
cp "$build_out/SHA256SUMS" "$OUT/SHA256SUMS"
if [ -f "$build_out/build-info.txt" ]; then
  cp "$build_out/build-info.txt" "$OUT/build-info.txt"
fi
{
  echo "tag: $TAG"
  echo "commit: $commit"
  echo "pinned_tag_key_format: $KEY_FORMAT"
  echo "pinned_tag_key_fingerprint: $FPR"
  echo "set: $SET"
  echo "offline: true"
  echo "ci_match: true"
  echo "== SHA256SUMS"
  cat "$OUT/SHA256SUMS"
} >"$OUT/rebuild-record.txt"

echo "rebuild-verify: OK — rebuilt $SET from verified tag $TAG matches CI byte for byte"
