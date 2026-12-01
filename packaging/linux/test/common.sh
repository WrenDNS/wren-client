# SPDX-License-Identifier: AGPL-3.0-or-later
#
# The checks shared by the Ubuntu and the Fedora tests (design 7.3, 5.1, 5.3, 11.3 check 7). This
# file is sourced, not run. Inside its container the driver (in-ubuntu.sh or in-fedora.sh) first
# sets LOG, MANIFEST, V_OLD and V_NEW, and defines these package functions, each acting on the
# package "wren" with the system's own tool:
#   pkg_install FILE    install a package file
#   pkg_upgrade FILE    install a higher-version package file over the installed one
#   pkg_remove          remove the package, keeping nothing else
#   pkg_reinstall FILE  install the same version again
#   pkg_purge           the last removal (deb: purge; rpm has no purge, so this is a removal)
#   pkg_version         print the installed version, failing when none is installed
#   pkg_files           print every path the package installs
#   pkg_prerm_script    write the installed pre-removal script to /tmp/prerm.sh
#   REMOVE_ARG          the first argument that script gets on a real removal ("remove" or "0")
#   UPGRADE_ARGS        arguments of an upgrade, and the other calls that must do nothing

# The manifest without its comment lines, read by every check below.
grep -v '^#' "$MANIFEST" >/tmp/manifest.list
MANIFEST=/tmp/manifest.list

FAILS=0

say() {
  echo "$*" | tee -a "$LOG"
}

# check DESCRIPTION COMMAND...: one PASS or FAIL line; the command's output goes to the log.
check() {
  desc=$1
  shift
  if "$@" >>"$LOG" 2>&1; then
    say "PASS: $desc"
  else
    say "FAIL: $desc"
    FAILS=$((FAILS + 1))
  fi
}

# The manifest: "mode owner:group path" for every file the package installs (test/expected-files.txt).
manifest_paths() {
  awk '{ print $3 }' "$MANIFEST"
}

check_manifest_modes() {
  status=0
  while read -r mode owner path; do
    got=$(stat -c '%a %U:%G' "$path" 2>/dev/null) || got="missing"
    if [ "$got" != "$mode $owner" ]; then
      echo "$path: got '$got', want '$mode $owner'"
      status=1
    fi
  done <"$MANIFEST"
  return $status
}

check_manifest_absent() {
  for path in $(manifest_paths); do
    if [ -e "$path" ] || [ -L "$path" ]; then
      echo "still present: $path"
      return 1
    fi
  done
  return 0
}

check_not_installed() {
  ! pkg_version >/dev/null 2>&1
}

# The package's paths, with directories left out: exactly the files of the manifest.
check_no_extra_files() {
  pkg_files | while read -r path; do
    [ -d "$path" ] && continue
    echo "$path"
  done | sort >/tmp/got-files
  manifest_paths | sort >/tmp/want-files
  if ! cmp -s /tmp/got-files /tmp/want-files; then
    diff /tmp/want-files /tmp/got-files
    return 1
  fi
}

# The directory the package creates is root's, mode 0755.
check_doc_dir() {
  [ "$(stat -c '%a %U:%G' /usr/share/doc/wren)" = "755 root:root" ]
}

check_version() {
  [ "$(pkg_version)" = "$1" ]
}

check_desktop_entries() {
  desktop-file-validate /usr/share/applications/wren.desktop /etc/xdg/autostart/wren.desktop
}

check_autostart_keys() {
  f=/etc/xdg/autostart/wren.desktop
  grep -qx 'Type=Application' "$f" &&
    grep -qx 'Exec=/usr/bin/wren' "$f" &&
    grep -qx 'X-GNOME-Autostart-enabled=true' "$f" &&
    ! grep -q '^Hidden=' "$f"
}

check_texts() {
  grep -qx 'Comment=Shows the WrenXDR monitoring notice on this computer.' /usr/share/applications/wren.desktop &&
    grep -qx 'Name=Wren' /usr/share/applications/wren.desktop
}

check_print_and_check() {
  # No status file exists in the container, so the notice is not found: --print prints nothing and
  # exits 1, and --check prints the result and exits 1 (design 5.5: 1 is not found). The output of
  # --check is in the log.
  /usr/bin/wren --print >>"$LOG" 2>&1
  rc_print=$?
  /usr/bin/wren --check >>"$LOG" 2>&1
  rc_check=$?
  say "  wren --print exit $rc_print; wren --check exit $rc_check"
  [ "$rc_print" = 1 ] && [ "$rc_check" = 1 ]
}

check_no_network_socket() {
  strace -f -e trace=socket,connect -o /tmp/strace.txt /usr/bin/wren --check >/dev/null 2>&1
  ! grep -q 'AF_INET' /tmp/strace.txt
}

# The processes of the test: the watcher is the program /usr/bin/wren, the unrelated programs are
# not. They are background jobs of this shell, so their exit status can be read with wait.
start_watcher() {
  /usr/bin/wren >/dev/null 2>>"$LOG" &
  W=$!
}

# U1 is a copy of bash named wren, in another folder: its program is /opt/wren-test/wren. A copy of
# a multi-call tool (coreutils may be one) would not run under another name, so bash is used. U2 is
# bash whose argv[0] is /usr/bin/wren: its program is bash.
start_unrelated() {
  mkdir -p /opt/wren-test
  cp /bin/bash /opt/wren-test/wren
  /opt/wren-test/wren -c 'sleep 3000; true' &
  U1=$!
  bash -c 'exec -a /usr/bin/wren bash -c "sleep 3000; true"' &
  U2=$!
  sleep 1
}

check_unrelated_started() {
  [ "$(exe_of "$U1")" = /opt/wren-test/wren ] && pid_alive "$U1" && pid_alive "$U2" &&
    grep -a -q '^/usr/bin/wren' "/proc/$U2/cmdline"
}

exe_of() {
  readlink "/proc/$1/exe" 2>/dev/null
}

pid_alive() {
  [ -r "/proc/$1/stat" ] && [ "$(awk '{ print $3 }' "/proc/$1/stat")" != Z ]
}

# The pids of every process whose program is /usr/bin/wren (or the same file, replaced).
wren_program_pids() {
  for link in /proc/[0-9]*/exe; do
    program=$(readlink "$link" 2>/dev/null) || continue
    case "$program" in
      /usr/bin/wren | "/usr/bin/wren (deleted)") echo "${link#/proc/}" | sed 's|/exe$||' ;;
    esac
  done
}

# Waits up to 10 seconds for the pid to end, then prints its exit status (wait reaps it).
exit_status_of() {
  i=0
  while pid_alive "$1" && [ "$i" -lt 100 ]; do
    sleep 0.1
    i=$((i + 1))
  done
  if pid_alive "$1"; then
    echo "pid $1 still running after 10 seconds"
    return 1
  fi
  wait "$1"
  status=$?
  echo "pid $1 ended with status $status"
  [ "$status" = 0 ]
}

check_watcher_program() {
  [ "$(exe_of "$W")" = /usr/bin/wren ]
}

check_watcher_kept_running_after_upgrade() {
  pid_alive "$W" && [ "$(exe_of "$W")" = "/usr/bin/wren (deleted)" ]
}

check_unrelated_alive() {
  pid_alive "$U1" && pid_alive "$U2"
}

check_no_wren_program_left() {
  [ -z "$(wren_program_pids)" ]
}

kill_unrelated() {
  kill "$U1" "$U2" 2>/dev/null
  wait "$U1" "$U2" 2>/dev/null
  rm -rf /opt/wren-test
}

# The whole suite: install, upgrade, removal, reinstall, purge, each with the processes of the test.
run_suite() {
  V_OLD=$1
  V_NEW=$2
  OLD=$3
  NEW=$4

  say "== install $V_OLD"
  check "install $V_OLD" pkg_install "$OLD"
  check "installed version is $V_OLD" check_version "$V_OLD"
  check "every installed file has the manifest's owner and mode" check_manifest_modes
  check "the package holds exactly the manifest's files" check_no_extra_files
  check "the package's directory is root 0755" check_doc_dir
  check "desktop entries validate (desktop-file-validate)" check_desktop_entries
  check "autostart entry: Exec=/usr/bin/wren and the keys of design 5.1" check_autostart_keys
  check "desktop entry and autostart texts are the design's words" check_texts
  check "wren --print and --check run from the installed program" check_print_and_check
  check "no AF_INET socket in wren --check (strace)" check_no_network_socket

  start_unrelated
  check "the unrelated processes are running (a copy named wren, and argv[0] /usr/bin/wren)" check_unrelated_started
  start_watcher
  sleep 2
  check "the watcher runs /usr/bin/wren" check_watcher_program

  say "== upgrade $V_OLD to $V_NEW with a running watcher"
  check "upgrade to $V_NEW" pkg_upgrade "$NEW"
  check "installed version is $V_NEW" check_version "$V_NEW"
  check "the running watcher keeps running after the upgrade, on the old program" check_watcher_kept_running_after_upgrade
  check "the unrelated processes survive the upgrade" check_unrelated_alive
  check "every installed file has the manifest's owner and mode (after upgrade)" check_manifest_modes
  check "wren --print and --check run from the upgraded program" check_print_and_check

  say "== removal with a running watcher and unrelated processes"
  check "remove" pkg_remove
  check "the watcher got SIGTERM and ended with status 0" exit_status_of "$W"
  check "no process has the program /usr/bin/wren after removal" check_no_wren_program_left
  check "the unrelated process named wren, program elsewhere, survives removal" pid_alive "$U1"
  check "the process with argv0 /usr/bin/wren and another program survives removal" pid_alive "$U2"
  check "the package's files are gone after removal" check_manifest_absent
  check "the package is not installed after removal" check_not_installed

  say "== reinstall $V_NEW, then reinstall the same version with a running watcher"
  check "install $V_NEW" pkg_install "$NEW"
  check "installed version is $V_NEW" check_version "$V_NEW"
  start_watcher
  sleep 2
  W_REINSTALL=$W
  check "reinstall the same version" pkg_reinstall "$NEW"
  check "the watcher survives a reinstall (no removal, so no SIGTERM)" pid_alive "$W_REINSTALL"
  check "every installed file has the manifest's owner and mode (after reinstall)" check_manifest_modes

  say "== purge (deb) or the last removal (rpm), with a running watcher"
  W=$W_REINSTALL
  check "purge" pkg_purge
  check "the watcher got SIGTERM on purge and ended with status 0" exit_status_of "$W"
  check "the unrelated processes survive the purge" check_unrelated_alive
  check "the package's files are gone after purge" check_manifest_absent
  check "no process has the program /usr/bin/wren after purge" check_no_wren_program_left

  kill_unrelated
}

# A watcher that runs as an ordinary user (the real trays run as the signed-in user, not as root).
start_user_watcher() {
  setpriv --reuid=65534 --regid=65534 --clear-groups env HOME=/nonexistent /usr/bin/wren >/dev/null 2>>"$LOG" &
  WU=$!
}

check_pid_alive() { pid_alive "$1"; }

# Runs the installed pre-removal script with every argument that is not a real removal: the watchers
# (one as root, one as an ordinary user) must live, and the script must exit 0 (design 7.3).
script_does_nothing_with() {
  # shellcheck disable=SC2086
  sh /tmp/prerm.sh $1 >>"$LOG" 2>&1 || return 1
  pid_alive "$W" && pid_alive "$WU"
}

# The script's arguments on every path of dpkg (deb-prerm: upgrade, failed-upgrade, deconfigure,
# the abort cases never reach prerm) and of rpm (1 on an upgrade): none of them may stop a tray.
run_script_matrix() {
  NEW=$1
  say "== the pre-removal script with every argument that is not a real removal"
  check "install $NEW" pkg_install "$NEW"
  check "the installed script is the same code as the source" check_script_is_source
  start_watcher
  start_user_watcher
  sleep 2
  check "both watchers run /usr/bin/wren" check_two_watchers
  for args in $UPGRADE_ARGS; do
    # an argument list is written with commas inside UPGRADE_ARGS: "upgrade,0.0.2"
    list=$(echo "$args" | tr ',' ' ')
    check "script with '$list' stops nothing and exits 0" script_does_nothing_with "$list"
  done
  check "script with no argument stops nothing and exits 0" script_does_nothing_with ""
  check "remove (real removal): both watchers get SIGTERM, root's and the user's" pkg_remove
  check "the root watcher ended with status 0" exit_status_of "$W"
  check "the user's watcher ended with status 0" exit_status_of "$WU"
  check "no process has the program /usr/bin/wren" check_no_wren_program_left
}

check_two_watchers() {
  [ "$(exe_of "$W")" = /usr/bin/wren ] && [ "$(exe_of "$WU")" = /usr/bin/wren ]
}

# The installed script and the source script are the same code (the rpm copy has no shebang line).
check_script_is_source() {
  pkg_prerm_script
  if head -n 1 /tmp/prerm.sh | grep -q '^#!'; then
    cmp /tmp/prerm.sh /src/packaging/linux/payload/pre-removal.sh
  else
    # rpm keeps the script without its last newline
    sed '1d' /src/packaging/linux/payload/pre-removal.sh >/tmp/prerm.want
    { cat /tmp/prerm.sh; echo; } >/tmp/prerm.got
    cmp /tmp/prerm.got /tmp/prerm.want
  fi
}

# What an administrator's change to the autostart entry means at the next upgrade (design 5.1, V19;
# the design is silent): the entry is not a configuration file of the package, so an upgrade puts
# the packaged file back, an edited one and a deleted one alike.
run_tamper_suite() {
  OLD=$1
  NEW=$2
  say "== an edited and a deleted autostart entry, then an upgrade"
  check "install" pkg_install "$OLD"
  echo 'Hidden=true' >>/etc/xdg/autostart/wren.desktop
  check "upgrade puts the packaged autostart entry back over an edited one" pkg_upgrade "$NEW"
  check "the entry equals the packaged one (edit gone)" cmp /etc/xdg/autostart/wren.desktop /src/packaging/linux/payload/autostart-wren.desktop
  rm -f /etc/xdg/autostart/wren.desktop
  check "reinstall puts the packaged autostart entry back after a deletion" pkg_reinstall "$NEW"
  check "the entry equals the packaged one (deletion undone)" cmp /etc/xdg/autostart/wren.desktop /src/packaging/linux/payload/autostart-wren.desktop
  check "remove" pkg_remove
  check "no file of the package is left after the removal" check_manifest_absent
  check "the package left no autostart entry behind" test ! -e /etc/xdg/autostart/wren.desktop
}

# A process in another mount namespace (a container or a sandbox on the same computer) whose own
# /usr/bin/wren is another file. Seen from here its program reads "/usr/bin/wren" all the same, but
# it is not the installed program: a removal must not signal it (design 7.3: "every process whose
# program is /usr/bin/wren"). The other file is a copy of bash, so it runs under any name. Making a
# mount namespace needs the right run-tests.sh gives the container (SYS_ADMIN).
start_other_namespace() {
  mkdir -p /opt/wren-test
  cp /bin/bash /opt/wren-test/other
  unshare -m sh -c 'mount --bind /opt/wren-test/other /usr/bin/wren && exec /usr/bin/wren -c "sleep 3000; true"' 2>>"$LOG" &
  NS=$!
  sleep 1
}

check_other_namespace_started() {
  [ "$(exe_of "$NS")" = /usr/bin/wren ] && pid_alive "$NS" &&
    [ "$(readlink "/proc/$NS/ns/mnt")" != "$(readlink /proc/self/ns/mnt)" ]
}

run_namespace_suite() {
  NEW=$1
  say "== removal with a process of another mount namespace whose /usr/bin/wren is another file"
  check "install $NEW" pkg_install "$NEW"
  start_other_namespace
  check "the other namespace's process reads as /usr/bin/wren from here, in another mount namespace" check_other_namespace_started
  start_watcher
  sleep 2
  check "the watcher runs /usr/bin/wren" check_watcher_program
  check "remove" pkg_remove
  check "the watcher got SIGTERM and ended with status 0" exit_status_of "$W"
  check "the other namespace's process survives the removal" pid_alive "$NS"
  kill "$NS" 2>/dev/null
  wait "$NS" 2>/dev/null
  rm -rf /opt/wren-test
}
