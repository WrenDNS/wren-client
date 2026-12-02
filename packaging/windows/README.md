<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
# Windows MSI of the wren program

Design sections 7.1, 8.4 and 12 step 9. A per-machine MSI, **unsigned**: signing is step 11 and
belongs to the owner. Nothing here reads, creates or asks for a key or a certificate.

## Build tool

WiX Toolset 3.14 (`candle.exe` and `light.exe`), from the release archive
`wix314-binaries.zip`, pinned by its SHA-256 in `.github/workflows/windows-msi.yml`.

- Licence: Microsoft Reciprocal License (MS-RL), an OSI-approved licence. No fee, no installed
  service, no account. The archive's `LICENSE.TXT` says so.
- The newer WiX releases have other terms (the WiX project's maintenance-fee terms for its later
  major versions); they are not used here. The choice is a matter for the lead and the owner
  (design section 15, V26).

## C runtime

`wren.exe` and `wren_msi_ca.dll` link the C runtime statically: a clean Windows install has no
`VCRUNTIME140.dll`. `.cargo/config.toml` sets `-C target-feature=+crt-static` for every
`windows-msvc` target, so every MSVC build of the workspace gets it. A `RUSTFLAGS` value in the
environment replaces that setting, so the workflows set none for a Windows build. The MSI workflow
reads the import and delay-load tables of both files with `check-imports.ps1` and fails when one
names a DLL of the Visual C++ redistributable (`vcruntime*`, `msvcp*`, `msvcr*`, `concrt*`,
`vcomp*`). The Universal C runtime is part of Windows 10 and later and is not refused.

## Contents

| Path | Source |
|---|---|
| `C:\Program Files\Wren\wren.exe` | the release program |
| `C:\Program Files\Wren\LICENSE` | the repository licence |
| Start menu `Wren.lnk` (all users), application ID `Wren.Client` | the installer's shortcut table |
| Scheduled task `\Wren\Tray` | a custom action, `wren_msi_ca.dll` (`crates/wren-msi-ca`) |
| Uninstall entry | the installer's product data |

Identifiers fixed by design section 6: the upgrade code `76f2e93a-9198-4ef6-8d6d-3fef78d0d4db`
(in `wix/Product.wxs`), the product ID generated per build (`*`), the program path, the task
folder and name, the application ID.

## Custom actions

The DLL starts no program, opens no console and shows no window. It reads and writes nothing a
standard user can write. Its only named object is the session stop event, opened without
following a link and checked for its owner (`crates/wren-msi-ca/src/trays.rs`).

| Action | When | Rollback |
|---|---|---|
| (none; an older release's own uninstall stops its trays in `RemoveExistingProducts`) | upgrade | none |
| `WrenRegisterTask` (after `InstallFiles`) | install and upgrade | `WrenRollbackRegisterTask` removes the task on a fresh install |
| `WrenStartTask` (after `WrenRegisterTask`) | install and upgrade | not fatal: a failed start is logged and the install goes on; `WrenStopTraysRollback` stops the trays if a later step fails |
| `WrenStopTraysRemove` (before `RemoveFiles`) | uninstall | none |
| `WrenRemoveTask` (after `RemoveFiles`) | uninstall | `WrenRollbackRemoveTask` registers the task again |
| `WrenStopTraysRepair` (before `InstallFiles`) | repair | `WrenRepairStartRollback` starts the trays again |
| `WrenRegisterTaskRepair` (after `InstallFiles`) | repair | `WrenRepairRegisterRollback` registers the task again |
| `WrenStartTaskRepair` (after `WrenRegisterTaskRepair`) | repair | not fatal, as on an install; `WrenRepairStopRollback` stops the trays if a later step fails |
| `WrenNoRestartWithoutAdministrator` (immediate, sets `REBOOT=ReallySuppress`, before `CostInitialize`) | any run by a user who is not an administrator | none |
| `WrenRefuseRepairWithoutAdministrator` (immediate error, before `CostInitialize`) | repair by a user who is not an administrator: the run ends with 1603 | none |

Each rollback action stands before the deferred action it undoes in the sequence, so it is recorded
when that action fails half way. The shortcut belongs to the program's component and writes no
registry value. The stop of the trays is not undone on a failed uninstall (a reading: they come
back at the next sign-in or with the task).

Each deferred and rollback action gets the program path from an immediate action of the same name,
which sets it to `[ProgramFiles64Folder]Wren\wren.exe`. `ProgramFiles64Folder` is a folder the
installer sets from Windows: a private property, which a command line cannot set, and the values the
installer takes from Windows come before those of a command line or a transform. The install
folder `WrenInstallFolder` is private as well. So no caller of a repair (or any other run) can point
the stop, the task or the start at another program.

### Repair

A repair (`msiexec /f...`, or the repair of Programs and Features: `REINSTALL` given, the product
installed, nothing removed) stops the trays with the same step as the uninstall and starts them
again after the files, so that it replaces `wren.exe` without a restart. The stop runs as SYSTEM
after `InstallInitialize` (a deferred action must) and after `RemoveExistingProducts` (which does
nothing on a repair; nothing may stand between `InstallInitialize` and it), right before
`InstallFiles`. When a tray cannot be stopped, the repair fails and rolls back; it never replaces
the program under a running tray.

The repair registers the task again, since a repair is meant to put back what is broken and the
task is the one part of the product only a custom action can put back. The folder rule of the
install applies: a folder `\Wren` that is not the package's fails the repair. By then the repair
has already stopped the trays, and they do not come back: the start (also the start of the
rollback) runs no task from a folder that is not the package's, and there is no package task to
start them at the next sign-in either. An administrator must remove that folder and repair again.
The task is deleted and made again, so its rollback registers it again rather than removing it.

A failed repair rolls back in the reverse order: the trays the repair started are stopped, the task
is registered again, the installer puts the old files back, and the trays are started again.

A repair asks for an administrator (owner decision of 2026-12-01). On a computer with the current
Windows updates, a standard user who starts a repair of a per-machine package gets the
administrator prompt; that is a behaviour of Windows, not of the package, and a policy of the
computer can switch it off. So the package checks it itself: `WrenRefuseRepairWithoutAdministrator`
ends a repair by a user for whom `AdminUser` is not set with error 1603, before the costing and
so before any action that runs as SYSTEM. The package sets `MSIUSEREALADMINDETECTION=1`, so that
`AdminUser` comes from the user's real rights; without it the installer sets `AdminUser` for every
user of a per-machine package. `AdminUser` is a private property, which no command line sets. Not
yet shown on a test machine: that `AdminUser` is unset in a standard user's repair that runs
without the prompt, and set in an administrator's (check by hand 3).

### Restarts and the Restart Manager

The package sets `REBOOT=ReallySuppress`, so no run of it restarts the computer or asks for a
restart. msiexec does not turn `/norestart` into that property on a repair: a silent repair on a
test machine, with a tray holding `wren.exe`, ended with 1641 and restarted the machine. A run
that still has to replace a file in use now ends with 3010 and the file is replaced at the next
restart. For a person who starts a repair from Settings or Programs and Features: no restart
prompt appears and the computer is not restarted; in the rare case that a file stayed in use, the
repair takes effect at their next restart. An administrator who wants a restart can still pass
`REBOOT=Force`. For any other user `WrenNoRestartWithoutAdministrator` sets `REBOOT` back to
`ReallySuppress` after the command line, on every kind of run, so such a user cannot make this
package restart the computer.

3010 means "not yet applied": the old `wren.exe` stays on disk, and the task starts it in every
session, until the computer restarts. A deployment must treat 3010 so. A standard user can cause
it on purpose, by holding `C:\Program Files\Wren\wren.exe` open (users may read it) or by starting
it again right after the stop. A run with the normal window then shows no restart prompt, only
success. Whether a run with a window should show the installer's restart prompt in that case
(`REBOOT=ReallySuppress` only for a silent run) is open for the owner; so is whether the stop should
disable `\Wren\Tray` until the start, so that the logon trigger cannot bring a tray back in between.

The package sets `MSIRESTARTMANAGERCONTROL=Disable`. Its own step stops the trays with the stop
event; in the same test run the Restart Manager reported the trays as shut down, but they still
held `wren.exe` when the files were copied, and in a silent run it would shut down any program
that holds a file of the package. With it off, the in-use check of `InstallValidate` (which comes
before any deferred action, so it still sees the trays) only writes the trays to the log in a
silent run.

The stop of the trays first switches on the debug privilege in the token of its process (it runs
as SYSTEM, which holds it; when that fails it goes on without it). The installer can run later
actions in the same process, so the privilege is put back as it was when the stop ends, also when
it fails. The image path of another process is only compared with the program's path, in its long
and its short (8.3) form; it is never looked up on disk, so a network path a user started a program
from makes the action connect nowhere. An image path that is too long to read, or that is not
valid UTF-16, is not the program. A process that has ended, or ends while
it is looked at (it is gone at open, or its exit code is no longer `STILL_ACTIVE`), is no tray: a
tray that is ending after the stop event can still be in the process list for a moment. Only a
live process named `wren.exe` that cannot be opened, or whose image cannot be read, fails the
action; each case fails at its own source line with the Win32 error code, and a log line names
the process. The outcome goes to the MSI log as `stop: N tray(s) ended after the stop event,
process ids ...` and, when the fallback was needed, `stop: M tray(s) ended by the fallback,
process ids ...`.

A limit: these lines say what one look at the process list found. Nothing keeps a person from
starting `wren.exe` again by hand right after the stop. Such a tray holds the old file, so the
installer replaces it only at the next restart (or the uninstall fails when a tray is found in each
of the five fallback rounds).

Each kind of run has its own actions, by their condition: the install-side actions need
`NOT REMOVE AND NOT REINSTALL AND NOT Installed` (first install and upgrade), the repair actions
`REINSTALL AND Installed AND NOT REMOVE`, the uninstall actions `REMOVE="ALL" AND NOT REINSTALL`.
A maintenance run of the same product (`msiexec /i` with no property) and a refused downgrade run
none of them. The two actions for a user who is not an administrator need `NOT AdminUser` (and the
refusal the repair condition as well); they run nothing as SYSTEM. An existing folder `\Wren` is used only when its owner is an administrator or SYSTEM
and its descriptor is the one the package gives; otherwise the install or the repair fails.

## Tests

`test/run-tests.ps1` runs only on a throwaway elevated Windows machine: the hosted runner (when the
workflow is started by hand with `install_tests` on) or a test VM, never a person's computer. It
runs as an administrator and never logs on as another account. Its files go under `RUNNER_TEMP`,
or under `TEMP` when that is not set. It installs A and checks the
files, the shortcut and the task; it reads the security descriptors of the installed files, the
registry key, the shortcut, the task and its folder and fails on any write, change, delete or
take-ownership right given to an identity other than Administrators, SYSTEM, TrustedInstaller or
CREATOR OWNER (matched by well-known SID, so it works on any language), and on an owner that is not
one of those. It upgrades A to B,
tries a downgrade, repairs as administrator, reads the MSI tables and uninstalls. Each msiexec call
has a time limit and its own `/l*v` log; the last 60 lines of a failing log are printed. The job
has a time limit of 25 minutes. The summary lists the failed checks, the skipped checks and the
notes.

The log of each run must show exactly the Wren actions of its kind, each one exactly once: the
install actions on the install, those and the old release's uninstall actions on the upgrade, none
on the maintenance run and the downgrade attempt, the repair actions on the repair, the uninstall
actions on the uninstall. The log must also show a standard action as run (`InstallInitialize`,
or `FindRelatedProducts` for the downgrade attempt, which is refused before it), so a missing or
empty log fails. The tables must hold each Wren action with exactly the condition of its kind of run,
its type (deferred or rollback, as SYSTEM), its entry point and the fixed program path of its
setter; each rollback before the action it undoes, each setter before its action, the repair's
stop between `RemoveExistingProducts` and `InstallFiles`, and the two actions for a user who is not
an administrator before `InstallInitialize`. The Property table must hold `REBOOT=ReallySuppress`,
`MSIRESTARTMANAGERCONTROL=Disable` and `MSIUSEREALADMINDETECTION=1`. The test runs as an
administrator, so it shows that an administrator's repair is not refused, not that another user's
is.

Before the repair the test gives the installed `wren.exe` an old last-write time. The repair is
`msiexec /fa` with no `REBOOT` on the command line, as a repair from Settings: it relies on the
package's own value. It must end with 0 (3010 fails), its log must have no restart line and one
`register: done` line (one `start: done` line too when a user is signed in), the program must match
the build's hash and no longer have the old time (so the repair copied it), and the task must be
there and protected. Should the package's value not work, the throwaway machine restarts during
the repair and the run ends without a summary.

One exception on the shortcut: Windows 11 gives the accounts made during its first setup an
inherited DELETE and DELETE_CHILD right on the all-users Start Menu Programs folder; the MSI does not
set it. Such a standard user can delete the all-users shortcut, which takes away the toasts'
application ID until a repair puts the shortcut back, but cannot change it. It cannot put another
shortcut in its place only while it has no right to add a file to the folder, so the test then
reads the folder's rules and fails when a non-administrator may add a file there or change its
rules. The test reports an inherited, delete-only rule for one account (an account SID, not a
group such as Users or Everyone) as a NOTE line; any other write right on the shortcut, one that is
not inherited, or one for a group, fails.

The tray checks need a user signed in on the machine. When one is (an `explorer.exe` outside
session 0, or `quser` lists a session), the test waits for the task's tray, records each tray's
session, owner SID and whether the owner is a member of Administrators, and after the upgrade reads
the stop lines of the MSI log: it fails when a tray of a standard user needed the fallback and
passes when every tray ended after the stop event. The repair is checked the same way: the trays
that ran before it must be gone and must have ended after the stop event, and a new tray must run
afterwards in each session that had one. With a standard user signed in this proves the gentle
stop of that user's tray and its start again after the repair. With nobody signed in, the tray
start check and the start after the repair are skipped. With no tray before the upgrade or the
repair (nobody signed in, or the start check failed), its tray stop and gentle stop checks are
skipped. The summary lists the skipped checks.

### Checks by hand

The test does not log on as a standard user, so it does not prove what a person sees. Check
each of these once on a real computer (Windows 11, with an administrator and a standard user);
the test covers the stop of item 4 inside the upgrade (the old release's uninstall) when a
standard user is signed in during the run:

1. Sign in as the standard user: the tray starts from the `\Wren\Tray` task.
2. As the standard user, try to delete or change a file in `C:\Program Files\Wren`: it is refused.
3. As the standard user, start a repair of Wren (Programs and Features, or `msiexec /fa` with
   `/l*v`): it asks for an administrator; refuse the prompt, and the installed files, the task and
   the running tray stay as they are. Then, only on a throwaway test machine, switch the repair
   prompt off by policy (for example `DisableLUAInRepair=1`) and run
   `msiexec /fa {product code} /qn REBOOT=Force /l*v` as the standard user: it must end with 1603
   and the log must show `WrenRefuseRepairWithoutAdministrator` as run, no `WrenStopTraysRepair`,
   no restart, and the property `AdminUser` unset. Keep both logs.
4. Sign in as the standard user, then uninstall as an administrator: the uninstall stops that
   user's tray.
5. Sign in as the standard user, then repair as an administrator from Programs and Features (with
   its normal window, not silent): the tray goes away and comes back, no restart prompt appears,
   and the computer does not restart. Note whether any window about files in use appears before
   the progress: with the Restart Manager off and no dialog of its own, the package relies on the
   installer's built-in window for that case.

## Parameters with no default (owner's values)

`build.ps1` takes these with no default: `-Version` (the version policy), `-Manufacturer` (the
legal publisher name, shown in Add or remove programs), and the paths. The workflow passes test
values only.
