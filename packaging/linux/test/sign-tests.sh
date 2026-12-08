#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# End-to-end offline tests of packaging/linux/sign.sh (design sections 7.3, 8.1, 8.2, 8.3, 8.5, 8.6;
# build step 11). Runs on Linux without root, without hardware cards, and without network access.
#
#   bash packaging/linux/test/sign-tests.sh
#
# Generates an ephemeral certify-only primary OpenPGP key + [S] signing subkey (mirroring the
# hardware-card key hierarchy), builds synthetic unsigned .deb and .rpm packages matching
# packaging/linux/test/expected-files.txt, runs real rpmsign, createrepo_c, gpg, gpgv, dpkg-deb
# and rpm verification, and tests precondition refusals, prompt abort, and tamper detection.

set -u

HERE=$(cd "$(dirname "$0")" && pwd -P) || exit 2
LINUX=$(cd "$HERE/.." && pwd -P) || exit 2
ROOT=$(cd "$LINUX/../.." && pwd -P) || exit 2
SIGN_SRC=$LINUX/sign.sh

if [ "$(uname -s)" != Linux ]; then
  echo "sign-tests: this test suite runs on Linux only" >&2
  exit 77
fi
if [ "$(id -u)" -eq 0 ]; then
  echo "sign-tests: must not run as root" >&2
  exit 77
fi

for tool in bash awk sed grep sort cut tr gzip tar mktemp stat sha256sum sha512sum gpg gpgv dpkg-deb rpm rpmbuild rpmsign rpm2cpio cpio createrepo_c; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "sign-tests: required tool missing on PATH: $tool" >&2
    exit 2
  fi
done

# Use a short path under /tmp so gpg-agent UNIX sockets stay well under the 108-byte sun_path limit.
umask 022
WORK=$(mktemp -d /tmp/wren-lsign.XXXXXX) || exit 2
trap 'gpgconf --homedir "$WORK/gnupg" --kill gpg-agent 2>/dev/null || true; gpgconf --homedir "$WORK/gnupg-b" --kill gpg-agent 2>/dev/null || true; rm -rf "$WORK"' EXIT
chmod 0700 "$WORK"

# shellcheck source=packaging/repro/lib.sh
. "$ROOT/packaging/repro/lib.sh"

PASS=0
FAIL=0

ok() {
  PASS=$((PASS + 1))
  echo "PASS: $1"
}

bad() {
  FAIL=$((FAIL + 1))
  echo "FAIL: $1" >&2
  if [ -f "$WORK/last.out" ]; then sed 's/^/  out: /' "$WORK/last.out" >&2; fi
  if [ -f "$WORK/last.err" ]; then sed 's/^/  err: /' "$WORK/last.err" >&2; fi
}

check_cmd() { # NAME CMD...
  local name=$1
  shift
  if "$@" >"$WORK/last.out" 2>"$WORK/last.err"; then
    ok "$name"
  else
    bad "$name"
  fi
}

# --------------------------------------------------------------------------------------------
# 1. Static syntax and security invariant checks on packaging/linux/sign.sh.
# --------------------------------------------------------------------------------------------

check_cmd "bash -n sign.sh" bash -n "$SIGN_SRC"
check_cmd "bash -n sign-tests.sh" bash -n "$HERE/sign-tests.sh"
if command -v shellcheck >/dev/null 2>&1; then
  check_cmd "shellcheck sign.sh" shellcheck -s bash -x "$SIGN_SRC"
  check_cmd "shellcheck sign-tests.sh" shellcheck -s bash -x "$HERE/sign-tests.sh"
fi

if head -n 5 "$SIGN_SRC" | grep -q 'SPDX-License-Identifier: AGPL-3.0-or-later'; then
  ok "sign.sh carries AGPL SPDX header"
else
  bad "sign.sh missing AGPL SPDX header"
fi

if ! grep -Eq -- '(--passphrase|--nogpgcheck|\bcargo\b|\brustc\b|\bdocker\b|\bcurl\b|\bwget\b)' "$SIGN_SRC"; then
  ok "sign.sh has no passphrase flags, build tools, or network fetchers"
else
  bad "sign.sh matched forbidden command or flag"
fi

# --------------------------------------------------------------------------------------------
# 2. Build ephemeral OpenPGP keys (Primary [C] + Subkey [S], plus unrelated Key B).
# --------------------------------------------------------------------------------------------

GPGHOME_A=$WORK/gnupg
mkdir -p "$GPGHOME_A"
chmod 0700 "$GPGHOME_A"
export GNUPGHOME=$GPGHOME_A

# Primary certify-only key (matching owner-steps.md Part 2c(i): certify-only primary + [S] subkey).
gpg --batch --no-tty --passphrase '' --quick-generate-key "Wren Test Signer <wren-test@example.invalid>" rsa2048 cert never \
  >"$WORK/gpg-gen.out" 2>"$WORK/gpg-gen.err" || { cat "$WORK/gpg-gen.err" >&2; exit 1; }

PRIMARY_FPR=$(gpg --batch --no-tty --with-colons --list-keys --with-fingerprint | awk -F: '
  $1 == "pub" { want = 1; next }
  $1 == "fpr" && want == 1 { print toupper($10); exit }
')
[ "${#PRIMARY_FPR}" -eq 40 ] || { echo "failed to generate primary key" >&2; exit 1; }

gpg --batch --no-tty --passphrase '' --quick-add-key "$PRIMARY_FPR" rsa2048 sign never \
  >>"$WORK/gpg-gen.out" 2>>"$WORK/gpg-gen.err" || { cat "$WORK/gpg-gen.err" >&2; exit 1; }

SUBKEY_FPR=$(gpg --batch --no-tty --with-colons --list-keys --with-fingerprint --with-subkey-fingerprints "$PRIMARY_FPR" | awk -F: '
  $1 == "sub" { want = 1; next }
  $1 == "fpr" && want == 1 { print toupper($10); exit }
')
[ "${#SUBKEY_FPR}" -eq 40 ] || { echo "failed to generate signing subkey" >&2; exit 1; }

gpg --batch --no-tty --armor --export "$PRIMARY_FPR" >"$WORK/pub-a.asc"

# Second unrelated key (Key B) in its own GNUPGHOME.
GPGHOME_B=$WORK/gnupg-b
mkdir -p "$GPGHOME_B"
chmod 0700 "$GPGHOME_B"
GNUPGHOME=$GPGHOME_B gpg --batch --no-tty --passphrase '' --quick-generate-key "Other Signer <other@example.invalid>" rsa2048 sign,cert never \
  >"$WORK/gpg-b.out" 2>"$WORK/gpg-b.err" || { cat "$WORK/gpg-b.err" >&2; exit 1; }
OTHER_FPR=$(GNUPGHOME=$GPGHOME_B gpg --batch --no-tty --with-colons --list-keys --with-fingerprint | awk -F: '
  $1 == "pub" { want = 1; next }
  $1 == "fpr" && want == 1 { print toupper($10); exit }
')
GNUPGHOME=$GPGHOME_B gpg --batch --no-tty --armor --export "$OTHER_FPR" >"$WORK/pub-b.asc"
cat "$WORK/pub-a.asc" "$WORK/pub-b.asc" >"$WORK/pub-both.asc"

# --------------------------------------------------------------------------------------------
# 3. Build synthetic unsigned .deb and .rpm matching packaging/linux/test/expected-files.txt.
# --------------------------------------------------------------------------------------------

VERSION=0.1.0
mkdir -p "$WORK/payload" "$WORK/in" "$WORK/ci"
printf 'wren-synthetic-test-binary-%s\n' "$VERSION" >"$WORK/payload/wren"
chmod 0755 "$WORK/payload/wren"
sums_write "$WORK/payload" wren
cp "$WORK/payload/SHA256SUMS" "$WORK/ci/SHA256SUMS"
sed 's/^./0/; s/^0/1/' "$WORK/ci/SHA256SUMS" >"$WORK/ci/BAD-SHA256SUMS"

build_synthetic_deb() { # OUT_DEB VER EXTRA_FILE(0|1)
  local out_deb=$1 ver=$2 extra=$3
  local stage=$WORK/deb-stage
  rm -rf "$stage"
  mkdir -p "$stage/DEBIAN" "$stage/usr/bin" "$stage/usr/share/applications" \
    "$stage/etc/xdg/autostart" "$stage/usr/share/doc/wren"
  install -m 0755 "$WORK/payload/wren" "$stage/usr/bin/wren"
  printf '[Desktop Entry]\nName=Wren\n' >"$stage/usr/share/applications/wren.desktop"
  chmod 0644 "$stage/usr/share/applications/wren.desktop"
  printf '[Desktop Entry]\nName=Wren\n' >"$stage/etc/xdg/autostart/wren.desktop"
  chmod 0644 "$stage/etc/xdg/autostart/wren.desktop"
  local side
  for side in 16 22 24 32 48 64 128 256; do
    mkdir -p "$stage/usr/share/icons/hicolor/${side}x${side}/apps"
    printf 'png-%s\n' "$side" >"$stage/usr/share/icons/hicolor/${side}x${side}/apps/wren.png"
    chmod 0644 "$stage/usr/share/icons/hicolor/${side}x${side}/apps/wren.png"
  done
  printf 'AGPL-3.0-or-later\n' >"$stage/usr/share/doc/wren/copyright"
  chmod 0644 "$stage/usr/share/doc/wren/copyright"
  if [ "$extra" -eq 1 ]; then
    printf 'unexpected\n' >"$stage/usr/share/doc/wren/extra.txt"
    chmod 0644 "$stage/usr/share/doc/wren/extra.txt"
  fi
  cat >"$stage/DEBIAN/control" <<EOF
Package: wren
Version: ${ver}
Architecture: amd64
Maintainer: Wren test <noreply@example.invalid>
Installed-Size: 64
Depends: libc6 (>= 2.36), hicolor-icon-theme
Section: utils
Priority: optional
Description: Synthetic Wren test package.
EOF
  chmod 0644 "$stage/DEBIAN/control"
  dpkg-deb --root-owner-group -Zxz --build "$stage" "$out_deb" >/dev/null
}

build_synthetic_rpm() { # OUT_RPM VER
  local out_rpm=$1 ver=$2
  local top=$WORK/rpm-top
  rm -rf "$top"
  mkdir -p "$top/BUILD" "$top/RPMS" "$top/SPECS" "$top/SRPMS" "$top/BUILDROOT" "$top/TMP"
  {
    cat <<EOF
%global __os_install_post %{nil}
%global debug_package %{nil}
AutoReqProv: no

Name: wren
Version: ${ver}
Release: 1
Summary: Synthetic Wren test package.
License: AGPL-3.0-or-later
Packager: Wren test <noreply@example.invalid>
BuildArch: x86_64

%description
Synthetic Wren test package.

%install
rm -rf %{buildroot}
install -D -m 0755 $WORK/payload/wren %{buildroot}/usr/bin/wren
mkdir -p %{buildroot}/usr/share/applications %{buildroot}/etc/xdg/autostart %{buildroot}/usr/share/doc/wren
printf '[Desktop Entry]\nName=Wren\n' > %{buildroot}/usr/share/applications/wren.desktop
chmod 0644 %{buildroot}/usr/share/applications/wren.desktop
printf '[Desktop Entry]\nName=Wren\n' > %{buildroot}/etc/xdg/autostart/wren.desktop
chmod 0644 %{buildroot}/etc/xdg/autostart/wren.desktop
printf 'AGPL-3.0-or-later\n' > %{buildroot}/usr/share/doc/wren/copyright
chmod 0644 %{buildroot}/usr/share/doc/wren/copyright
EOF
    local side
    for side in 16 22 24 32 48 64 128 256; do
      printf 'mkdir -p %%{buildroot}/usr/share/icons/hicolor/%sx%s/apps\n' "$side" "$side"
      printf "printf 'png-%s\\\\n' > %%{buildroot}/usr/share/icons/hicolor/%sx%s/apps/wren.png\n" "$side" "$side" "$side"
      printf 'chmod 0644 %%{buildroot}/usr/share/icons/hicolor/%sx%s/apps/wren.png\n' "$side" "$side"
    done
    cat <<EOF

%files
%attr(0755,root,root) /usr/bin/wren
%attr(0644,root,root) /usr/share/applications/wren.desktop
%attr(0644,root,root) /etc/xdg/autostart/wren.desktop
EOF
    for side in 16 22 24 32 48 64 128 256; do
      echo "%attr(0644,root,root) /usr/share/icons/hicolor/${side}x${side}/apps/wren.png"
    done
    cat <<EOF
%dir %attr(0755,root,root) /usr/share/doc/wren
%license %attr(0644,root,root) /usr/share/doc/wren/copyright
EOF
  } >"$top/SPECS/wren.spec"

  rpmbuild -bb --quiet \
    --target x86_64 \
    --define "_topdir $top" \
    --define "_tmppath $top/TMP" \
    --define "_buildhost localhost" \
    "$top/SPECS/wren.spec"
  cp "$top/RPMS/x86_64/wren-${ver}-1.x86_64.rpm" "$out_rpm"
}

DEB_IN=$WORK/in/wren_${VERSION}_amd64.unsigned.deb
RPM_IN=$WORK/in/wren-${VERSION}-1.x86_64.unsigned.rpm
build_synthetic_deb "$DEB_IN" "$VERSION" 0
build_synthetic_rpm "$RPM_IN" "$VERSION"
sums_write "$WORK/in" "$(basename "$DEB_IN")" "$(basename "$RPM_IN")"

# Extra-file deb & wrong-version deb for negative checks.
DEB_EXTRA=$WORK/extra-in/wren_${VERSION}_amd64.unsigned.deb
mkdir -p "$WORK/extra-in"
build_synthetic_deb "$DEB_EXTRA" "$VERSION" 1
DEB_WRONGVER=$WORK/ver-in/wren_0.2.0_amd64.unsigned.deb
mkdir -p "$WORK/ver-in"
build_synthetic_deb "$DEB_WRONGVER" "0.2.0" 0

# Prepare test copy of sign.sh with ROOT pinned to repo root and TTY pointed at $WORK/tty.
TTYFILE=$WORK/tty
SIGN_TEST=$WORK/sign-test.sh
awk -v root="$ROOT" -v tty="$TTYFILE" '
  /^# --- constants ---$/ {
    print
    print "ROOT=" root
    print "TTY=" tty
    skip = 1
    next
  }
  /^# --- end constants ---$/ {
    skip = 0
    print
    next
  }
  !skip { print }
' "$SIGN_SRC" >"$SIGN_TEST"
chmod 0700 "$SIGN_TEST"

expect_run() { # NAME WANT_RC HOLDS CMD...
  local name=$1 want=$2 holds=$3
  shift 3
  local rc=0
  "$@" >"$WORK/last.out" 2>"$WORK/last.err" || rc=$?
  if [ "$rc" -eq "$want" ] && { [ -z "$holds" ] || grep -Fq -- "$holds" "$WORK/last.err" || grep -Fq -- "$holds" "$WORK/last.out"; }; then
    ok "$name"
  else
    bad "$name (wanted exit $want containing '$holds', got $rc)"
  fi
}

# --------------------------------------------------------------------------------------------
# 4. Precondition & refusal tests (exit 64, nothing written).
# --------------------------------------------------------------------------------------------

expect_run "refuse bad version" 64 "bad --version" \
  env WREN_LINUX_SIGN_FPR="$PRIMARY_FPR" WREN_LINUX_SIGN_OUT="$WORK/o-badver" \
  bash "$SIGN_TEST" sign --deb "$DEB_IN" --rpm "$RPM_IN" --version "0.1..0" --ci-sums "$WORK/ci/SHA256SUMS" --plan-only

expect_run "refuse missing WREN_LINUX_SIGN_FPR" 64 "WREN_LINUX_SIGN_FPR is not set" \
  env -u WREN_LINUX_SIGN_FPR WREN_LINUX_SIGN_OUT="$WORK/o-nofpr" \
  bash "$SIGN_TEST" sign --deb "$DEB_IN" --rpm "$RPM_IN" --version "$VERSION" --ci-sums "$WORK/ci/SHA256SUMS" --plan-only

expect_run "refuse malformed fingerprint" 64 "40 hexadecimal" \
  env WREN_LINUX_SIGN_FPR="12345" WREN_LINUX_SIGN_OUT="$WORK/o-shortfpr" \
  bash "$SIGN_TEST" sign --deb "$DEB_IN" --rpm "$RPM_IN" --version "$VERSION" --ci-sums "$WORK/ci/SHA256SUMS" --plan-only

expect_run "refuse unsafe apt suite" 64 "bad apt suite" \
  env WREN_LINUX_SIGN_FPR="$PRIMARY_FPR" WREN_LINUX_APT_SUITE="../bad" WREN_LINUX_SIGN_OUT="$WORK/o-suite" \
  bash "$SIGN_TEST" sign --deb "$DEB_IN" --rpm "$RPM_IN" --version "$VERSION" --ci-sums "$WORK/ci/SHA256SUMS" --plan-only

expect_run "refuse --ci-sums inside package folder" 64 "must not be a file of the package folder" \
  env WREN_LINUX_SIGN_FPR="$PRIMARY_FPR" WREN_LINUX_SIGN_OUT="$WORK/o-cisame" \
  bash "$SIGN_TEST" sign --deb "$DEB_IN" --rpm "$RPM_IN" --version "$VERSION" --ci-sums "$WORK/in/SHA256SUMS" --plan-only

expect_run "refuse --deb inside signing checkout" 64 "lies under the checkout" \
  env WREN_LINUX_SIGN_FPR="$PRIMARY_FPR" WREN_LINUX_SIGN_OUT="$WORK/o-inroot" \
  bash "$SIGN_TEST" sign --deb "$ROOT/LICENSE" --rpm "$RPM_IN" --version "$VERSION" --ci-sums "$WORK/ci/SHA256SUMS" --plan-only

mkdir -p "$WORK/o-nonempty"
: >"$WORK/o-nonempty/existing"
expect_run "refuse non-empty output folder" 64 "not empty" \
  env WREN_LINUX_SIGN_FPR="$PRIMARY_FPR" WREN_LINUX_SIGN_OUT="$WORK/o-nonempty" \
  bash "$SIGN_TEST" sign --deb "$DEB_IN" --rpm "$RPM_IN" --version "$VERSION" --ci-sums "$WORK/ci/SHA256SUMS" --plan-only

# Group-writable copy of sign-test.sh must be refused by owner_ok.
cp "$SIGN_TEST" "$WORK/sign-gwrite.sh"
chmod 0720 "$WORK/sign-gwrite.sh"
expect_run "refuse group-writable sign script" 64 "writable by group or others" \
  env WREN_LINUX_SIGN_FPR="$PRIMARY_FPR" WREN_LINUX_SIGN_OUT="$WORK/o-gwrite" \
  bash "$WORK/sign-gwrite.sh" sign --deb "$DEB_IN" --rpm "$RPM_IN" --version "$VERSION" --ci-sums "$WORK/ci/SHA256SUMS" --plan-only

expect_run "refuse CI wren hash mismatch" 64 "do NOT sign" \
  env WREN_LINUX_SIGN_FPR="$PRIMARY_FPR" WREN_LINUX_SIGN_OUT="$WORK/o-badci" \
  bash "$SIGN_TEST" sign --deb "$DEB_IN" --rpm "$RPM_IN" --version "$VERSION" --ci-sums "$WORK/ci/BAD-SHA256SUMS" --plan-only

expect_run "refuse deb with unexpected extra file" 64 "expected-files.txt" \
  env WREN_LINUX_SIGN_FPR="$PRIMARY_FPR" WREN_LINUX_SIGN_OUT="$WORK/o-extra" \
  bash "$SIGN_TEST" sign --deb "$DEB_EXTRA" --rpm "$RPM_IN" --version "$VERSION" --ci-sums "$WORK/ci/SHA256SUMS" --plan-only

expect_run "refuse deb with wrong version" 64 "deb Version is '0.2.0'" \
  env WREN_LINUX_SIGN_FPR="$PRIMARY_FPR" WREN_LINUX_SIGN_OUT="$WORK/o-ver" \
  bash "$SIGN_TEST" sign --deb "$DEB_WRONGVER" --rpm "$RPM_IN" --version "$VERSION" --ci-sums "$WORK/ci/SHA256SUMS" --plan-only

expect_run "refuse unknown primary fingerprint" 64 "not found in GNUPGHOME" \
  env WREN_LINUX_SIGN_FPR="$OTHER_FPR" WREN_LINUX_SIGN_OUT="$WORK/o-otherfpr" \
  bash "$SIGN_TEST" sign --deb "$DEB_IN" --rpm "$RPM_IN" --version "$VERSION" --ci-sums "$WORK/ci/SHA256SUMS" --plan-only

expect_run "refuse unknown subkey fingerprint" 64 "not an active [S] key" \
  env WREN_LINUX_SIGN_FPR="$PRIMARY_FPR" WREN_LINUX_SIGN_SUBKEY_FPR="$OTHER_FPR" WREN_LINUX_SIGN_OUT="$WORK/o-badsub" \
  bash "$SIGN_TEST" sign --deb "$DEB_IN" --rpm "$RPM_IN" --version "$VERSION" --ci-sums "$WORK/ci/SHA256SUMS" --plan-only

# Sibling SHA256SUMS tampering check.
mkdir -p "$WORK/bad-sib"
cp "$DEB_IN" "$RPM_IN" "$WORK/bad-sib/"
sed 's/^./0/; s/^0/1/' "$WORK/in/SHA256SUMS" >"$WORK/bad-sib/SHA256SUMS"
expect_run "refuse mismatched sibling SHA256SUMS" 64 "does not match sibling SHA256SUMS" \
  env WREN_LINUX_SIGN_FPR="$PRIMARY_FPR" WREN_LINUX_SIGN_OUT="$WORK/o-sib" \
  bash "$SIGN_TEST" sign --deb "$WORK/bad-sib/$(basename "$DEB_IN")" --rpm "$WORK/bad-sib/$(basename "$RPM_IN")" \
  --version "$VERSION" --ci-sums "$WORK/ci/SHA256SUMS" --plan-only

# --------------------------------------------------------------------------------------------
# 5. --plan-only and interactive 'no' refusal.
# --------------------------------------------------------------------------------------------

expect_run "plan-only succeeds and prints summary" 0 "expected touches: 4" \
  env WREN_LINUX_SIGN_FPR="$PRIMARY_FPR" WREN_LINUX_SIGN_SUBKEY_FPR="$SUBKEY_FPR" WREN_LINUX_SIGN_OUT="$WORK/o-plan" \
  bash "$SIGN_TEST" sign --deb "$DEB_IN" --rpm "$RPM_IN" --version "$VERSION" --ci-sums "$WORK/ci/SHA256SUMS" --plan-only
if [ ! -e "$WORK/o-plan" ]; then ok "plan-only created no output folder"; else bad "plan-only created output folder"; fi

printf 'no\n' >"$TTYFILE"
expect_run "non-yes prompt answer aborts with exit 2" 2 "aborted" \
  env WREN_LINUX_SIGN_FPR="$PRIMARY_FPR" WREN_LINUX_SIGN_OUT="$WORK/o-abort" \
  bash "$SIGN_TEST" sign --deb "$DEB_IN" --rpm "$RPM_IN" --version "$VERSION" --ci-sums "$WORK/ci/SHA256SUMS"
if [ ! -e "$WORK/o-abort" ]; then ok "aborted sign created no output folder"; else bad "aborted sign created output folder"; fi

# --------------------------------------------------------------------------------------------
# 6. Full end-to-end live sign (certify-only primary + [S] subkey) and output checks.
# --------------------------------------------------------------------------------------------

SIGNED_OUT=$WORK/out-signed
printf 'yes\n' >"$TTYFILE"
expect_run "full sign succeeds end to end" 0 "SIGNED AND VERIFIED" \
  env WREN_LINUX_SIGN_FPR="$PRIMARY_FPR" WREN_LINUX_SIGN_SUBKEY_FPR="$SUBKEY_FPR" \
      WREN_LINUX_SIGN_PUBKEY="$WORK/pub-a.asc" WREN_LINUX_SIGN_OUT="$SIGNED_OUT" \
  bash "$SIGN_TEST" sign --deb "$DEB_IN" --rpm "$RPM_IN" --version "$VERSION" --ci-sums "$WORK/ci/SHA256SUMS"

for rel in \
  wren-archive-keyring.asc \
  wren-archive-keyring.gpg \
  "apt/pool/main/w/wren/wren_${VERSION}_amd64.deb" \
  apt/dists/stable/main/binary-amd64/Packages \
  apt/dists/stable/main/binary-amd64/Packages.gz \
  apt/dists/stable/Release \
  apt/dists/stable/Release.gpg \
  apt/dists/stable/InRelease \
  "rpm/wren-${VERSION}-1.x86_64.rpm" \
  rpm/repodata/repomd.xml \
  rpm/repodata/repomd.xml.asc \
  SHA256SUMS \
  unsigned-SHA256SUMS.txt \
  programs-SHA256SUMS.txt \
  sign-record.txt; do
  if [ -f "$SIGNED_OUT/$rel" ]; then
    ok "output contains $rel"
  else
    bad "output missing $rel"
  fi
done

if cmp -s "$DEB_IN" "$SIGNED_OUT/apt/pool/main/w/wren/wren_${VERSION}_amd64.deb"; then
  ok "published .deb is byte-identical to unsigned input .deb"
else
  bad "published .deb differs from input .deb"
fi

if [ "$(stat -c '%a' "$SIGNED_OUT/sign-record.txt")" = 600 ] && ! grep -Fq "$WORK" "$SIGNED_OUT/sign-record.txt"; then
  ok "sign-record.txt is mode 600 and leaks no local work path"
else
  bad "sign-record.txt mode or path sanitization check failed"
fi

# Refusing an already-signed RPM as input to sign.
expect_run "refuse already-signed RPM input" 64 "already carries a signature" \
  env WREN_LINUX_SIGN_FPR="$PRIMARY_FPR" WREN_LINUX_SIGN_OUT="$WORK/o-resign" \
  bash "$SIGN_TEST" sign --deb "$DEB_IN" --rpm "$SIGNED_OUT/rpm/wren-${VERSION}-1.x86_64.rpm" \
  --version "$VERSION" --ci-sums "$WORK/ci/SHA256SUMS" --plan-only

# --------------------------------------------------------------------------------------------
# 7. Standalone verify mode: valid runs + 9 tamper-detection checks.
# --------------------------------------------------------------------------------------------

expect_run "verify succeeds with primary + subkey pin + ci-sums" 0 "VERIFIED:" \
  bash "$SIGN_TEST" verify --repo-dir "$SIGNED_OUT" --version "$VERSION" \
  --pubkey "$WORK/pub-a.asc" --fingerprint "$PRIMARY_FPR" --subkey-fingerprint "$SUBKEY_FPR" \
  --ci-sums "$WORK/ci/SHA256SUMS"

expect_run "verify succeeds with primary pin only" 0 "VERIFIED:" \
  bash "$SIGN_TEST" verify --repo-dir "$SIGNED_OUT" --version "$VERSION" \
  --pubkey "$WORK/pub-a.asc" --fingerprint "$PRIMARY_FPR"

expect_run "verify refuses wrong key/fingerprint (Key B)" 1 "does not match pinned" \
  bash "$SIGN_TEST" verify --repo-dir "$SIGNED_OUT" --version "$VERSION" \
  --pubkey "$WORK/pub-b.asc" --fingerprint "$PRIMARY_FPR"

expect_run "verify refuses signed repo against Key B" 1 "does not match pinned" \
  bash "$SIGN_TEST" verify --repo-dir "$SIGNED_OUT" --version "$VERSION" \
  --pubkey "$WORK/pub-b.asc" --fingerprint "$OTHER_FPR"

expect_run "verify refuses multi-key pubkey file" 1 "exactly 1 primary" \
  bash "$SIGN_TEST" verify --repo-dir "$SIGNED_OUT" --version "$VERSION" \
  --pubkey "$WORK/pub-both.asc" --fingerprint "$PRIMARY_FPR"

expect_run "verify refuses wrong CI sums" 1 "does NOT match CI" \
  bash "$SIGN_TEST" verify --repo-dir "$SIGNED_OUT" --version "$VERSION" \
  --pubkey "$WORK/pub-a.asc" --fingerprint "$PRIMARY_FPR" --ci-sums "$WORK/ci/BAD-SHA256SUMS"

make_tamper_copy() {
  rm -rf "$WORK/tamper"
  cp -a "$SIGNED_OUT" "$WORK/tamper"
}

make_tamper_copy
printf '\n# tampered\n' >>"$WORK/tamper/apt/dists/stable/Release"
expect_run "tamper: modified Release fails verify" 1 "gpgv verification failed" \
  bash "$SIGN_TEST" verify --repo-dir "$WORK/tamper" --version "$VERSION" \
  --pubkey "$WORK/pub-a.asc" --fingerprint "$PRIMARY_FPR"

make_tamper_copy
sed -i 's/Origin: Wren/Origin: Tampered/' "$WORK/tamper/apt/dists/stable/InRelease"
expect_run "tamper: modified InRelease fails verify" 1 "gpgv verification failed" \
  bash "$SIGN_TEST" verify --repo-dir "$WORK/tamper" --version "$VERSION" \
  --pubkey "$WORK/pub-a.asc" --fingerprint "$PRIMARY_FPR"

make_tamper_copy
printf '<!-- tampered -->\n' >>"$WORK/tamper/rpm/repodata/repomd.xml"
expect_run "tamper: modified repomd.xml fails verify" 1 "gpgv verification failed" \
  bash "$SIGN_TEST" verify --repo-dir "$WORK/tamper" --version "$VERSION" \
  --pubkey "$WORK/pub-a.asc" --fingerprint "$PRIMARY_FPR"

make_tamper_copy
cp "$RPM_IN" "$WORK/tamper/rpm/wren-${VERSION}-1.x86_64.rpm"
expect_run "tamper: unsigned RPM swapped into repo fails verify" 1 "did not confirm a verified Header OpenPGP signature" \
  bash "$SIGN_TEST" verify --repo-dir "$WORK/tamper" --version "$VERSION" \
  --pubkey "$WORK/pub-a.asc" --fingerprint "$PRIMARY_FPR"

make_tamper_copy
printf 'X' >>"$WORK/tamper/apt/pool/main/w/wren/wren_${VERSION}_amd64.deb"
expect_run "tamper: modified .deb fails verify" 1 "Packages Size does not match" \
  bash "$SIGN_TEST" verify --repo-dir "$WORK/tamper" --version "$VERSION" \
  --pubkey "$WORK/pub-a.asc" --fingerprint "$PRIMARY_FPR"

make_tamper_copy
cp "$WORK/pub-b.asc" "$WORK/tamper/wren-archive-keyring.asc"
gpg --batch --no-tty --yes --dearmor -o "$WORK/tamper/wren-archive-keyring.gpg" "$WORK/pub-b.asc"
expect_run "tamper: keyring swapped to Key B fails gpgv signature check" 1 "gpgv verification failed" \
  bash "$SIGN_TEST" verify --repo-dir "$WORK/tamper" --version "$VERSION" \
  --pubkey "$WORK/pub-b.asc" --fingerprint "$OTHER_FPR"

make_tamper_copy
# Change the first hex digit for certain: 0 becomes 1, anything else becomes 0.
sed -i '1s/^0/x/; 1s/^[^x]/0/; 1s/^x/1/' "$WORK/tamper/SHA256SUMS"
expect_run "tamper: modified SHA256SUMS fails verify" 1 "SHA256SUMS mismatch" \
  bash "$SIGN_TEST" verify --repo-dir "$WORK/tamper" --version "$VERSION" \
  --pubkey "$WORK/pub-a.asc" --fingerprint "$PRIMARY_FPR"

# --------------------------------------------------------------------------------------------
# 8. Custom apt suite/component + multi-subkey ambiguity check.
# --------------------------------------------------------------------------------------------

CUSTOM_OUT=$WORK/out-custom
printf 'yes\n' >"$TTYFILE"
expect_run "custom apt suite and component sign succeeds" 0 "SIGNED AND VERIFIED" \
  env WREN_LINUX_SIGN_FPR="$PRIMARY_FPR" WREN_LINUX_SIGN_OUT="$CUSTOM_OUT" \
      WREN_LINUX_APT_SUITE=testing WREN_LINUX_APT_COMPONENT=updates \
  bash "$SIGN_TEST" sign --deb "$DEB_IN" --rpm "$RPM_IN" --version "$VERSION" --ci-sums "$WORK/ci/SHA256SUMS"

expect_run "custom apt suite and component verify succeeds" 0 "VERIFIED:" \
  bash "$SIGN_TEST" verify --repo-dir "$CUSTOM_OUT" --version "$VERSION" \
  --pubkey "$WORK/pub-a.asc" --fingerprint "$PRIMARY_FPR" --suite testing --component updates

# Add a second [S] subkey under PRIMARY_FPR: unpinned sign must refuse; pinned subkey must pass.
gpg --batch --no-tty --passphrase '' --quick-add-key "$PRIMARY_FPR" rsa2048 sign never \
  >>"$WORK/gpg-gen.out" 2>>"$WORK/gpg-gen.err" || { cat "$WORK/gpg-gen.err" >&2; exit 1; }

expect_run "refuse ambiguous multiple [S] subkeys without WREN_LINUX_SIGN_SUBKEY_FPR" 64 "multiple active [S] subkeys" \
  env WREN_LINUX_SIGN_FPR="$PRIMARY_FPR" WREN_LINUX_SIGN_OUT="$WORK/o-ambig" \
  bash "$SIGN_TEST" sign --deb "$DEB_IN" --rpm "$RPM_IN" --version "$VERSION" --ci-sums "$WORK/ci/SHA256SUMS" --plan-only

expect_run "pinned WREN_LINUX_SIGN_SUBKEY_FPR resolves multi-subkey ambiguity" 0 "plan only" \
  env WREN_LINUX_SIGN_FPR="$PRIMARY_FPR" WREN_LINUX_SIGN_SUBKEY_FPR="$SUBKEY_FPR" WREN_LINUX_SIGN_OUT="$WORK/o-disambig" \
  bash "$SIGN_TEST" sign --deb "$DEB_IN" --rpm "$RPM_IN" --version "$VERSION" --ci-sums "$WORK/ci/SHA256SUMS" --plan-only

echo "linux sign-tests: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
