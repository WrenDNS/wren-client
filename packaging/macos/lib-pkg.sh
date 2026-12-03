# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Shared package code of build.sh and sign.sh (design 7.2, 8.3). Source it; do not run it. Both
# scripts build the package through these functions, so the signed package is built exactly as the
# unsigned one.
#
#   . "$ROOT/packaging/macos/lib-pkg.sh"
#
# The caller sets, before it calls a function:
#   MAC          the folder packaging/macos (component.plist is read from it)
#   ROOT         the checkout (packaging/repro/scan-paths.sh is read from it)
#   PKGBUILD PRODUCTBUILD PKGUTIL XATTR   the tools. build.sh sets the bare names it has always
#                used; sign.sh sets them in its constants block, so a test can swap them.
#
# The functions print no prefix of their own. They return non-zero, and set PKG_ERR to a plain
# message when the failure is a check of theirs (PKG_ERR is empty when a tool failed: the tool has
# printed its own text, and the return value is the tool's). The caller prints its "wren-pkg:" or
# "wren-sign:" line and chooses the exit code.

# shellcheck disable=SC2034 # read by the callers
PKG_ERR=

# The result of gate E0 (does the package change the owner or mode of /Applications?). 0: the
# Bom entry of /Applications stays as pkgbuild writes it. 1: fallback (a), the component says
# overwrite-permissions="false", so the existing folder keeps its owner and mode. build.sh builds
# with it, and sign.sh refuses an input that disagrees.
# shellcheck disable=SC2034 # read by the callers
APPLICATIONS_KEEP_PERMISSIONS=0

pkg_fail() {
  PKG_ERR=$1
  return 1
}

# pkg_tree_check STAGE WORK LIST...
# Compares the staged tree (mode and path of every node) with the lists (mode, owner, path; the
# owner is not compared: the builder is not root, and pkgbuild --ownership recommended writes
# root:wheel). Writes WORK/staged.txt, WORK/expected.txt and WORK/tree.diff. A difference is printed
# on standard error, and the return value is 1.
pkg_tree_check() {
  _pt_stage=$1
  _pt_work=$2
  shift 2
  (cd "$_pt_stage" && find . -exec stat -f '%Lp %N' {} + | LC_ALL=C sort -k2) >"$_pt_work/staged.txt" || return 1
  grep -hv '^#' "$@" | awk '{ print $1 " " $3 }' | LC_ALL=C sort -k2 >"$_pt_work/expected.txt" || return 1
  if ! diff "$_pt_work/expected.txt" "$_pt_work/staged.txt" >"$_pt_work/tree.diff"; then
    cat "$_pt_work/tree.diff" >&2
    return 1
  fi
}

# pkg_normalise STAMP DIR...
# Every file gets the time STAMP (YYYYMMDDhhmm.ss), and no extended attribute stays. TZ=UTC0 is
# needed: touch -t reads local time, and the Bom must not depend on the zone.
pkg_normalise() {
  _pn_stamp=$1
  shift
  "$XATTR" -cr "$@" || return $?
  find "$@" -exec env TZ=UTC0 touch -h -t "$_pn_stamp" {} +
}

# pkg_assemble STAGE SCRIPTS VERSION KEEP_PERMS DISTRIBUTION WORK OUTFILE
# pkgbuild the component into WORK/wren-component.pkg, optionally rewrite its overwrite-permissions
# (KEEP_PERMS 1: gate E0 fallback a), then productbuild with DISTRIBUTION into OUTFILE. WORK is
# the package path of productbuild.
pkg_assemble() {
  _pa_stage=$1
  _pa_scripts=$2
  _pa_version=$3
  _pa_keep=$4
  _pa_dist=$5
  _pa_work=$6
  _pa_out=$7
  "$PKGBUILD" --root "$_pa_stage" --component-plist "$MAC/component.plist" --scripts "$_pa_scripts" \
    --identifier com.wrendns.wren.pkg --version "$_pa_version" --install-location / \
    --ownership recommended --min-os-version 13.0 --compression latest --quiet "$_pa_work/wren-component.pkg" || return $?

  if [ "$_pa_keep" = 1 ]; then
    "$PKGUTIL" --expand "$_pa_work/wren-component.pkg" "$_pa_work/cx" || return $?
    grep -q 'overwrite-permissions="true"' "$_pa_work/cx/PackageInfo" || pkg_fail "PackageInfo has no overwrite-permissions=\"true\" to change" || return 1
    sed 's/overwrite-permissions="true"/overwrite-permissions="false"/' "$_pa_work/cx/PackageInfo" >"$_pa_work/cx/PackageInfo.new" || return $?
    mv "$_pa_work/cx/PackageInfo.new" "$_pa_work/cx/PackageInfo" || return $?
    rm -f "$_pa_work/wren-component.pkg"
    "$PKGUTIL" --flatten "$_pa_work/cx" "$_pa_work/wren-component.pkg" || return $?
    "$PKGUTIL" --expand "$_pa_work/wren-component.pkg" "$_pa_work/cx-check" || return $?
    grep -q 'overwrite-permissions="false"' "$_pa_work/cx-check/PackageInfo" || pkg_fail "the flattened component does not keep permissions" || return 1
    if grep -q 'overwrite-permissions="true"' "$_pa_work/cx-check/PackageInfo"; then
      pkg_fail "the flattened component still overwrites permissions" || return 1
    fi
    rm -rf "$_pa_work/cx" "$_pa_work/cx-check"
  fi

  "$PRODUCTBUILD" --quiet --distribution "$_pa_dist" --package-path "$_pa_work" "$_pa_out"
}

# pkg_scan NEEDLES DIR [FILE_TO_REMOVE]
# No path of this machine may be in the files under DIR. scan-paths.sh prints its findings on
# standard output, so they are kept and shown on standard error when it fails. The return value is
# 1 then, and FILE_TO_REMOVE (a package) is removed.
pkg_scan() {
  _ps_scan=$(dirname "$1")/scan.txt
  if ! find "$2" -type f -exec sh "$ROOT/packaging/repro/scan-paths.sh" "$1" {} + >"$_ps_scan"; then
    grep -v '^clean: ' "$_ps_scan" >&2 || true
    if [ -n "${3:-}" ]; then rm -f "$3"; fi
    return 1
  fi
}

# pkg_bom_list BOM: the Bom as "mode owner:group path", the form of test/expected-files.txt (the
# same as bom_list of test/common.sh). A set-id or sticky bit makes a four-digit mode.
pkg_bom_list() {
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

# --------------------------------------------------------------------------------------------
# Signing changed only the signature (design 8.3): used by sign.sh (S3) and the content test C10.
# --------------------------------------------------------------------------------------------
# The check does not call "codesign --remove-signature": what that command leaves behind depends on
# the version of codesign and on whether the linker had already signed the slice (a linker-signed
# arm64 slice, an unsigned x86_64 slice). It reads the Mach-O structure with otool instead.
#
# Layout of a thin 64-bit slice: header (32 bytes; ncmds at 16, sizeofcmds at 20), load commands,
# zero padding, sections, then __LINKEDIT, whose last bytes are the code signature blob, which
# LC_CODE_SIGNATURE points to. Signing adds the command (16 bytes) or, for a linker-signed slice,
# replaces the blob in place, and then moves the signature and sets the __LINKEDIT filesize and
# vmsize to match.

# macho_facts FILE: prints "ncmds sizeofcmds sigoff sigsize linkedit_fileoff linkedit_filesize size",
# with sigoff and sigsize 0 when there is no LC_CODE_SIGNATURE. Prints nothing when FILE is not a
# thin 64-bit Mach-O with a __LINKEDIT segment.
macho_facts() {
  { otool -h "$1" 2>/dev/null; otool -l "$1" 2>/dev/null; } | awk -v size="$(wc -c <"$1" | tr -d ' ')" '
    $1 == "0xfeedfacf" { ncmds = $6; sizeofcmds = $7; magic = 1; next }
    /^Load command/ { lc = ""; next }
    $1 == "cmd" { lc = $2; next }
    lc == "LC_CODE_SIGNATURE" && $1 == "dataoff" { so = $2 }
    lc == "LC_CODE_SIGNATURE" && $1 == "datasize" { sz = $2 }
    $1 == "segname" { seg = $2 }
    seg == "__LINKEDIT" && $1 == "fileoff" { lo = $2 }
    seg == "__LINKEDIT" && $1 == "filesize" { ls = $2; have = 1 }
    END { if (magic && have) print ncmds, sizeofcmds, so + 0, sz + 0, lo, ls, size }'
}

# macho_commands FILE: the load commands as text, without the signature command and without the two
# __LINKEDIT sizes that follow from the signature (filesize, vmsize).
macho_commands() {
  otool -l "$1" | awk '
    NR == 1 { next }
    /^Load command/ { skip = 0; next }
    $1 == "cmd" && $2 == "LC_CODE_SIGNATURE" { skip = 1 }
    skip { next }
    $1 == "segname" { seg = $2 }
    seg == "__LINKEDIT" && ($1 == "vmsize" || $1 == "filesize") { print $1 " (masked)"; next }
    { print }'
}

# bytes_of FILE FROM TO: the bytes FROM (included) to TO (excluded), on standard output.
bytes_of() {
  tail -c +$(($2 + 1)) "$1" | head -c $(($3 - $2))
}

# slice_signature_only SIGNED_THIN UNSIGNED_THIN WORKDIR: returns 0 when the signed slice differs from
# the unsigned one in the signature only. Otherwise returns 1 and sets PKG_ERR. It holds when:
#   1. the header differs only in ncmds and sizeofcmds, by +1 and +16 when the unsigned slice had no
#      signature command, and not at all when it had one (a linker signature);
#   2. the load commands are equal as text, except the signature command and the __LINKEDIT sizes;
#   3. every byte after the load commands, up to where the signature starts in each slice, is equal;
#      what one slice has beyond the other's signature start is zero padding;
#   4. in both slices the signature, when there is one, ends exactly at the end of __LINKEDIT and of
#      the file (so nothing hides behind it, and the sizes that were masked are the real ones).
slice_signature_only() {
  PKG_ERR=
  _ss_s=$1 _ss_u=$2 _ss_w=$3
  _ss_fs=$(macho_facts "$_ss_s")
  _ss_fu=$(macho_facts "$_ss_u")
  [ -n "$_ss_fs" ] && [ -n "$_ss_fu" ] || { pkg_fail "a slice is not a thin 64-bit Mach-O with a __LINKEDIT segment"; return 1; }
  # shellcheck disable=SC2086 # the fields of the facts
  set -- $_ss_fs $_ss_fu
  _ss_sn=$1 _ss_sc=$2 _ss_so=$3 _ss_sz=$4 _ss_lo=$5 _ss_ls=$6 _ss_size=$7
  _ss_un=$8 _ss_uc=$9 _ss_uo=${10} _ss_uz=${11} _ss_ulo=${12} _ss_uls=${13} _ss_usize=${14}
  [ "$_ss_sz" -gt 0 ] || { pkg_fail "the signed slice has no code signature"; return 1; }
  [ $((_ss_so + _ss_sz)) -eq "$_ss_size" ] && [ $((_ss_lo + _ss_ls)) -eq "$_ss_size" ] ||
    { pkg_fail "the signature of the signed slice does not end at the end of __LINKEDIT and of the file"; return 1; }
  if [ "$_ss_uz" -gt 0 ]; then
    [ $((_ss_uo + _ss_uz)) -eq "$_ss_usize" ] && [ $((_ss_ulo + _ss_uls)) -eq "$_ss_usize" ] ||
      { pkg_fail "the linker signature of the unsigned slice does not end at the end of __LINKEDIT and of the file"; return 1; }
    _ss_eu=$_ss_uo
    _ss_dn=0
    _ss_dc=0
  else
    [ $((_ss_ulo + _ss_uls)) -eq "$_ss_usize" ] || { pkg_fail "__LINKEDIT of the unsigned slice does not end at the end of the file"; return 1; }
    _ss_eu=$_ss_usize
    _ss_dn=1
    _ss_dc=16
  fi
  [ "$_ss_sn" -eq $((_ss_un + _ss_dn)) ] && [ "$_ss_sc" -eq $((_ss_uc + _ss_dc)) ] ||
    { pkg_fail "the header of the signed slice holds other load command counts than signing explains"; return 1; }
  macho_commands "$_ss_s" >"$_ss_w/lc-s"
  macho_commands "$_ss_u" >"$_ss_w/lc-u"
  cmp -s "$_ss_w/lc-s" "$_ss_w/lc-u" || { pkg_fail "the load commands differ beyond the signature and the __LINKEDIT sizes"; return 1; }
  # The header without ncmds and sizeofcmds (the offsets are not given to cmp: the cmp of macOS
  # counts its -n limit from the start of the file when -i skips bytes).
  { bytes_of "$_ss_s" 0 16; bytes_of "$_ss_s" 24 32; } >"$_ss_w/h-s"
  { bytes_of "$_ss_u" 0 16; bytes_of "$_ss_u" 24 32; } >"$_ss_w/h-u"
  cmp -s "$_ss_w/h-s" "$_ss_w/h-u" || { pkg_fail "the Mach-O header differs"; return 1; }
  # After the load commands (both lengths: the signed slice has the longer list), up to the first
  # signature start.
  _ss_from=$((32 + _ss_sc))
  [ "$_ss_uc" -le "$_ss_sc" ] || _ss_from=$((32 + _ss_uc))
  _ss_to=$_ss_eu
  _ss_hi=$_ss_so
  if [ "$_ss_so" -lt "$_ss_to" ]; then _ss_to=$_ss_so; _ss_hi=$_ss_eu; fi
  bytes_of "$_ss_s" "$_ss_from" "$_ss_to" >"$_ss_w/b-s"
  bytes_of "$_ss_u" "$_ss_from" "$_ss_to" >"$_ss_w/b-u"
  cmp -s "$_ss_w/b-s" "$_ss_w/b-u" || { pkg_fail "the bytes of the slice differ beyond the signature (code, data or __LINKEDIT)"; return 1; }
  # Between the two signature starts: padding, which must be zero (in the slice that is longer there).
  if [ "$_ss_hi" -gt "$_ss_to" ]; then
    if [ "$_ss_so" -ge "$_ss_eu" ]; then _ss_long=$_ss_s; else _ss_long=$_ss_u; fi
    _ss_nz=$(bytes_of "$_ss_long" "$_ss_to" "$_ss_hi" | tr -d '\000' | wc -c | tr -d ' ')
    [ "$_ss_nz" -eq 0 ] || { pkg_fail "the padding before the signature is not zero"; return 1; }
  fi
  return 0
}
