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
# The check does not call "codesign --remove-signature" (what that command leaves behind depends on
# the version of codesign and on whether the linker had already signed the slice) and does not parse
# otool text (which omits raw padding and reserved fields inside load commands). Instead it reads
# the thin 64-bit Mach-O header and load commands directly as raw bytes with od and awk, masks only
# LC_CODE_SIGNATURE and the two __LINKEDIT sizes (both verified by value), and compares every other
# byte of the file up to the signature.

# bytes_of FILE FROM TO OUT: writes the exact bytes [FROM, TO) of FILE to OUT and verifies the
# length. Safe under bash "set -o pipefail" (tail may exit on SIGPIPE when head stops early).
bytes_of() {
  _bo_f=$1
  _bo_from=$2
  _bo_to=$3
  _bo_out=$4
  _bo_n=$((_bo_to - _bo_from))
  if ! { [ "$_bo_from" -ge 0 ] && [ "$_bo_n" -ge 0 ]; }; then return 1; fi
  if [ "$_bo_n" -eq 0 ]; then
    : >"$_bo_out"
    return 0
  fi
  { tail -c +$((_bo_from + 1)) "$_bo_f" 2>/dev/null || true; } | head -c "$_bo_n" >"$_bo_out" || return 1
  [ "$(wc -c <"$_bo_out" | tr -d ' ')" -eq "$_bo_n" ]
}

# is_all_zero FILE: returns 0 iff FILE is readable and every byte is 0x00 (locale-independent).
is_all_zero() {
  [ -r "$1" ] || return 1
  od -An -v -tu1 <"$1" | awk '{ for (i = 1; i <= NF; i++) if ($i != 0) exit 1 }'
}

# macho_inspect FILE WORKDIR PREFIX: parses a thin 64-bit little-endian Mach-O (arm64 or x86_64)
# directly from raw bytes. Writes the canonical masked header and load-command byte stream to
# WORKDIR/PREFIX.masked (header bytes [0..16) and [24..32), plus every raw byte of every load
# command except LC_CODE_SIGNATURE, masking only the 8-byte vmsize and 8-byte filesize of the one
# __LINKEDIT segment). Prints 11 integers on standard output:
#   cputype ncmds sizeofcmds sig_count sig_off sig_size le_fileoff le_filesize le_vmsize max_end size
# Returns non-zero on any structural fault.
macho_inspect() {
  _mi_f=$1
  _mi_w=$2
  _mi_p=$3
  [ -r "$_mi_f" ] || return 1
  _mi_size=$(wc -c <"$_mi_f" | tr -d ' ')
  if ! { [ -n "$_mi_size" ] && [ "$_mi_size" -ge 32 ]; }; then return 1; fi
  bytes_of "$_mi_f" 0 32 "$_mi_w/$_mi_p.hdr" || return 1
  _mi_hdr=$(od -An -v -tu1 <"$_mi_w/$_mi_p.hdr" | awk -v size="$_mi_size" '
    function u32(o) { return b[o] + b[o+1]*256 + b[o+2]*65536 + b[o+3]*16777216 }
    { for (i = 1; i <= NF; i++) b[n++] = $i + 0 }
    END {
      if (n != 32) exit 1
      magic = u32(0)
      cpu = u32(4)
      ncmds = u32(16)
      scmds = u32(20)
      if (magic != 4277009103) exit 1
      if (cpu != 16777228 && cpu != 16777223) exit 1
      if (ncmds < 1 || scmds < 8 || (scmds % 8) != 0) exit 1
      if (32 + scmds > size || scmds > 1048576) exit 1
      print ncmds, scmds
    }') || return 1
  _mi_scmds=${_mi_hdr#* }
  bytes_of "$_mi_f" 0 $((32 + _mi_scmds)) "$_mi_w/$_mi_p.hlc" || return 1
  od -An -v -tu1 <"$_mi_w/$_mi_p.hlc" | awk -v size="$_mi_size" -v maskout="$_mi_w/$_mi_p.masked" '
    function u32(o) { return b[o] + b[o+1]*256 + b[o+2]*65536 + b[o+3]*16777216 }
    function u64_small(o) {
      if (b[o+4] != 0 || b[o+5] != 0 || b[o+6] != 0 || b[o+7] != 0) { bad = 1; return 0 }
      return u32(o)
    }
    function is_linkedit(o) {
      return (b[o]==95 && b[o+1]==95 && b[o+2]==76 && b[o+3]==73 &&
              b[o+4]==78 && b[o+5]==75 && b[o+6]==69 && b[o+7]==68 &&
              b[o+8]==73 && b[o+9]==84 && b[o+10]==0 && b[o+11]==0 &&
              b[o+12]==0 && b[o+13]==0 && b[o+14]==0 && b[o+15]==0)
    }
    function bump(off, len,   e) {
      if (len > 0) {
        e = off + len
        if (e > max_end) max_end = e
      }
    }
    { for (i = 1; i <= NF; i++) b[n++] = $i + 0 }
    END {
      bad = 0
      if (n < 32) exit 1
      cpu = u32(4)
      ncmds = u32(16)
      scmds = u32(20)
      end = 32 + scmds
      if (n != end) exit 1

      printf "HDR" > maskout
      for (k = 0; k < 16; k++) printf " %d", b[k] > maskout
      for (k = 24; k < 32; k++) printf " %d", b[k] > maskout
      printf "\n" > maskout

      pos = 32
      sig_count = 0; sig_off = 0; sig_size = 0
      le_count = 0; le_off = 0; le_fs = 0; le_vs = 0
      max_end = end

      for (i = 0; i < ncmds; i++) {
        if (pos + 8 > end) { bad = 1; break }
        cmd = u32(pos)
        csz = u32(pos + 4)
        if (csz < 8 || (csz % 8) != 0 || pos + csz > end) { bad = 1; break }

        if (cmd == 29) {
          # LC_CODE_SIGNATURE
          if (csz != 16) { bad = 1; break }
          sig_count++
          sig_off = u32(pos + 8)
          sig_size = u32(pos + 12)
          pos += csz
          continue
        }

        if (cmd == 25) {
          # LC_SEGMENT_64
          if (csz < 72) { bad = 1; break }
          if (is_linkedit(pos + 8)) {
            if (csz != 72 || u32(pos + 64) != 0) { bad = 1; break }
            le_count++
            le_vs = u64_small(pos + 32)
            le_off = u64_small(pos + 40)
            le_fs = u64_small(pos + 48)
            if (bad) break
            printf "CMD" > maskout
            for (k = 0; k < csz; k++) {
              if ((k >= 32 && k < 40) || (k >= 48 && k < 56)) printf " M" > maskout
              else printf " %d", b[pos + k] > maskout
            }
            printf "\n" > maskout
            pos += csz
            continue
          }
          seg_fo = u64_small(pos + 40)
          seg_fs = u64_small(pos + 48)
          if (bad) break
          bump(seg_fo, seg_fs)
        } else if (cmd == 2) {
          # LC_SYMTAB
          if (csz != 24) { bad = 1; break }
          bump(u32(pos + 8), u32(pos + 12) * 16)
          bump(u32(pos + 16), u32(pos + 20))
        } else if (cmd == 11) {
          # LC_DYSYMTAB
          if (csz != 80) { bad = 1; break }
          bump(u32(pos + 32), u32(pos + 36) * 8)
          bump(u32(pos + 40), u32(pos + 44) * 56)
          bump(u32(pos + 48), u32(pos + 52) * 4)
          bump(u32(pos + 56), u32(pos + 60) * 4)
          bump(u32(pos + 64), u32(pos + 68) * 8)
          bump(u32(pos + 72), u32(pos + 76) * 8)
        } else if (cmd == 34 || cmd == 2147483682) {
          # LC_DYLD_INFO / LC_DYLD_INFO_ONLY
          if (csz != 48) { bad = 1; break }
          bump(u32(pos + 8), u32(pos + 12))
          bump(u32(pos + 16), u32(pos + 20))
          bump(u32(pos + 24), u32(pos + 28))
          bump(u32(pos + 32), u32(pos + 36))
          bump(u32(pos + 40), u32(pos + 44))
        } else if (cmd == 30 || cmd == 38 || cmd == 41 || cmd == 43 || cmd == 46 || cmd == 54 || cmd == 2147483699 || cmd == 2147483700) {
          # linkedit_data_command (split info, function starts, data-in-code, dylib DRs, LOH, atom info, exports trie, chained fixups)
          if (csz != 16) { bad = 1; break }
          bump(u32(pos + 8), u32(pos + 12))
        }

        printf "CMD" > maskout
        for (k = 0; k < csz; k++) printf " %d", b[pos + k] > maskout
        printf "\n" > maskout
        pos += csz
      }

      close(maskout)
      if (bad || pos != end || le_count != 1 || sig_count > 1 || max_end > size) exit 1
      print cpu, ncmds, scmds, sig_count, sig_off, sig_size, le_off, le_fs, le_vs, max_end, size
    }'
}

# slice_signature_only SIGNED_THIN UNSIGNED_THIN WORKDIR: returns 0 when the signed slice differs from
# the unsigned one in the signature only. Otherwise returns 1 and sets PKG_ERR. It holds when:
#   1. both are valid thin 64-bit Mach-O slices (arm64 or x86_64) with one __LINKEDIT segment and at
#      most one LC_CODE_SIGNATURE command (exactly one in the signed slice);
#   2. the header differs only in ncmds and sizeofcmds (+1 and +16 when unsigned had no signature
#      command, +0 and +0 when it had a linker signature); when +16, the 16 header-padding bytes
#      in the unsigned slice that LC_CODE_SIGNATURE replaced were all zero;
#   3. every raw byte of every other load command is byte-for-byte equal, except __LINKEDIT vmsize
#      and filesize, which are verified by value (filesize reaches EOF, vmsize is page-aligned);
#   4. the signature lies inside __LINKEDIT at or after every segment and __LINKEDIT data table,
#      ends exactly at the end of __LINKEDIT and of the file, every byte from the end of the load
#      commands to the earlier signature start is equal, and any alignment gap between the two
#      signature starts is under 16 bytes and all zero.
slice_signature_only() {
  PKG_ERR=
  _ss_s=$1
  _ss_u=$2
  _ss_w=$3
  _ss_fs=$(macho_inspect "$_ss_s" "$_ss_w" s) || { pkg_fail "the signed slice is not a valid thin 64-bit Mach-O with one __LINKEDIT segment"; return 1; }
  _ss_fu=$(macho_inspect "$_ss_u" "$_ss_w" u) || { pkg_fail "the unsigned slice is not a valid thin 64-bit Mach-O with one __LINKEDIT segment"; return 1; }
  # shellcheck disable=SC2086 # the 11 numeric fields of each macho_inspect line
  set -- $_ss_fs $_ss_fu
  [ "$#" -eq 22 ] || { pkg_fail "malformed Mach-O inspection result"; return 1; }
  _ss_scpu=$1 _ss_sn=$2 _ss_sc=$3 _ss_ssigc=$4 _ss_so=$5 _ss_sz=$6 _ss_lo=$7 _ss_ls=$8 _ss_lv=$9 _ss_smax=${10} _ss_size=${11}
  _ss_ucpu=${12} _ss_un=${13} _ss_uc=${14} _ss_usigc=${15} _ss_uo=${16} _ss_uz=${17} _ss_ulo=${18} _ss_uls=${19} _ss_ulv=${20} _ss_umax=${21} _ss_usize=${22}
  : "$_ss_ulv" "$_ss_umax"
  [ "$_ss_scpu" -eq "$_ss_ucpu" ] || { pkg_fail "the signed slice architecture differs from the unsigned slice"; return 1; }
  if ! { [ "$_ss_ssigc" -eq 1 ] && [ "$_ss_sz" -gt 0 ]; }; then
    pkg_fail "the signed slice has no code signature"
    return 1
  fi
  if ! { [ $((_ss_so + _ss_sz)) -eq "$_ss_size" ] && [ $((_ss_lo + _ss_ls)) -eq "$_ss_size" ]; }; then
    pkg_fail "the signature of the signed slice does not end at the end of __LINKEDIT and of the file"
    return 1
  fi
  _ss_page=4096
  if [ "$_ss_scpu" -eq 16777228 ]; then _ss_page=16384; fi
  if ! { [ "$_ss_lv" -ge "$_ss_ls" ] && [ "$_ss_lv" -lt $((_ss_ls + 16384)) ] && [ $((_ss_lv % _ss_page)) -eq 0 ]; }; then
    pkg_fail "the __LINKEDIT vmsize of the signed slice does not match its filesize"
    return 1
  fi
  if [ "$_ss_usigc" -eq 1 ]; then
    if ! { [ "$_ss_uz" -gt 0 ] && [ $((_ss_uo + _ss_uz)) -eq "$_ss_usize" ] && [ $((_ss_ulo + _ss_uls)) -eq "$_ss_usize" ]; }; then
      pkg_fail "the linker signature of the unsigned slice does not end at the end of __LINKEDIT and of the file"
      return 1
    fi
    _ss_eu=$_ss_uo
    _ss_dn=0
    _ss_dc=0
  else
    [ $((_ss_ulo + _ss_uls)) -eq "$_ss_usize" ] || { pkg_fail "__LINKEDIT of the unsigned slice does not end at the end of the file"; return 1; }
    _ss_eu=$_ss_usize
    _ss_dn=1
    _ss_dc=16
  fi
  if ! { [ "$_ss_sn" -eq $((_ss_un + _ss_dn)) ] && [ "$_ss_sc" -eq $((_ss_uc + _ss_dc)) ]; }; then
    pkg_fail "the header of the signed slice holds other load command counts than signing explains"
    return 1
  fi
  cmp -s "$_ss_w/s.masked" "$_ss_w/u.masked" ||
    { pkg_fail "the header or load commands differ beyond the signature and the __LINKEDIT sizes"; return 1; }
  if [ "$_ss_dc" -gt 0 ]; then
    bytes_of "$_ss_u" $((32 + _ss_uc)) $((32 + _ss_sc)) "$_ss_w/hpad" ||
      { pkg_fail "cannot read header padding of the unsigned slice"; return 1; }
    is_all_zero "$_ss_w/hpad" ||
      { pkg_fail "adding LC_CODE_SIGNATURE overwrote non-zero bytes after the load commands"; return 1; }
  fi
  _ss_from=$((32 + _ss_sc))
  if ! { [ "$_ss_so" -ge "$_ss_from" ] && [ "$_ss_eu" -ge "$_ss_from" ] && [ "$_ss_so" -ge "$_ss_lo" ] && [ "$_ss_so" -ge "$_ss_smax" ]; }; then
    pkg_fail "the signature offset overlaps the header, segments or __LINKEDIT data"
    return 1
  fi
  _ss_to=$_ss_eu
  _ss_hi=$_ss_so
  if [ "$_ss_so" -lt "$_ss_to" ]; then _ss_to=$_ss_so; _ss_hi=$_ss_eu; fi
  bytes_of "$_ss_s" "$_ss_from" "$_ss_to" "$_ss_w/b-s" || { pkg_fail "cannot read the signed slice bytes"; return 1; }
  bytes_of "$_ss_u" "$_ss_from" "$_ss_to" "$_ss_w/b-u" || { pkg_fail "cannot read the unsigned slice bytes"; return 1; }
  cmp -s "$_ss_w/b-s" "$_ss_w/b-u" || { pkg_fail "the bytes of the slice differ beyond the signature (code, data or __LINKEDIT)"; return 1; }
  if [ "$_ss_hi" -gt "$_ss_to" ]; then
    [ $((_ss_hi - _ss_to)) -lt 16 ] || { pkg_fail "the alignment padding before the signature is 16 bytes or more"; return 1; }
    if [ "$_ss_so" -ge "$_ss_eu" ]; then _ss_long=$_ss_s; else _ss_long=$_ss_u; fi
    bytes_of "$_ss_long" "$_ss_to" "$_ss_hi" "$_ss_w/pad" || { pkg_fail "cannot read the padding before the signature"; return 1; }
    is_all_zero "$_ss_w/pad" || { pkg_fail "the padding before the signature is not zero"; return 1; }
  fi
  return 0
}
