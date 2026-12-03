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
