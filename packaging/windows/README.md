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
builds the files with `packaging/repro/build-programs.sh`, which also reads the import and
delay-load tables with `check-imports.ps1` and fails when one names a DLL of the Visual C++
redistributable (`vcruntime*`, `msvcp*`, `msvcr*`, `concrt*`, `vcomp*`). The Universal C runtime is
part of Windows 10 and later and is not refused.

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
| `WrenDisableTaskRemove` (before `WrenStopTraysRemove`) | uninstall | `WrenRemoveEnableRollback` enables the task again |
| `WrenStopTraysRemove` (before `RemoveFiles`) | uninstall | none |
| `WrenRemoveTask` (after `RemoveFiles`) | uninstall | `WrenRollbackRemoveTask` registers the task again |
| `WrenCheckTaskFolderRepair` (first Wren action of the repair, before every rollback the repair records) | repair | none: it changes nothing; a folder `\Wren` that is not the package's fails the repair here |
| `WrenDisableTaskRepair` (before `WrenStopTraysRepair`) | repair | `WrenRepairEnableRollback` enables the task again |
| `WrenStopTraysRepair` (before `InstallFiles`) | repair | `WrenRepairStartRollback` starts the trays again |
| `WrenRegisterTaskRepair` (after `InstallFiles`) | repair | `WrenRepairRegisterRollback` registers the task again |
| `WrenStartTaskRepair` (after `WrenRegisterTaskRepair`) | repair | not fatal, as on an install; `WrenRepairStopRollback` stops the trays if a later step fails |
| `WrenSuppressRestart` (immediate, sets `REBOOT=ReallySuppress`, before `CostInitialize`; also in the UI sequence) | every run that may not show the restart prompt (see "Restarts") | none |
| `WrenAllowRestartPrompt` (immediate, clears the package's default `REBOOT`, before `CostInitialize`; also in the UI sequence) | a run with the full window by an administrator (see "Restarts") | none |
| `WrenRefuseRepairWithoutAdministrator` (immediate error, before `CostInitialize`) | repair by a user who is not an administrator (`REINSTALL AND Installed AND NOT AdminUser`, also when `REMOVE` is given): the run ends with 1603 | none |
| `WrenRefuseReinstallWithRemove` (immediate error, before `CostInitialize`) | a run that gives both `REINSTALL` and `REMOVE`, by any user: the run ends with 1603 (see "Restarts and the Restart Manager", the paragraph on the kinds of run) | none |

Each rollback action stands before the deferred action it undoes in the sequence, so it is recorded
when that action fails half way. The shortcut belongs to the program's component and writes no
registry value. The stop of the trays is not undone on a failed uninstall (a reading: they come
back at the next sign-in or with the task, which the rollback enables again).

### The task is disabled between the stop and the start

Owner decision of 2026-12-02. A repair and an uninstall disable `\Wren\Tray` (`WrenDisableTask`)
before they stop the trays, so that a person who signs in between the stop and the end of the run
gets no tray that holds the old `wren.exe`. A repair makes the task again after the files
(`WrenRegisterTaskRepair` deletes and registers it), and a registered task is enabled, so the task
is enabled before the start. An uninstall removes it. The disable checks the folder `\Wren` as
the other actions do: a missing task or folder is no error (nothing can start a tray then), and a
folder that is not the package's is left as it is, as the removal leaves it, so that such a folder
cannot block an uninstall.

A failed run that is rolled back leaves the task enabled. The rollback of the disable
(`WrenEnableTask`) enables it again; it stands before the disable, so it is recorded as soon as the
disable runs. On a failed repair the rollbacks run in the reverse order, so the task is enabled
before the trays are started again (a disabled task does not run). A rollback that registers the
task again (`WrenRollbackRemoveTask`, `WrenRepairRegisterRollback`) also gives an enabled task.

Only a rollback enables the task again, so the disable and its rollback have `AND NOT
RollbackDisabled` in their condition: when rollback is off (the `DisableRollback` policy, for which
the installer sets `RollbackDisabled`), the task is not disabled, and the run is as it was before
this decision (a sign-in during the run may start a tray that holds the old file). A limit stays:
a run that is cut short (the installer process ended, the power lost) runs no rollback, and leaves
the task disabled and the trays stopped until an administrator repairs the package.

Known limits: in these cases "the task is there and enabled" does not follow from the above.

1. A failed repair of an install whose task was already missing: the rollback of the disable finds
   no task, and the rollback that registers the task is recorded only after `InstallFiles`, so a
   repair that fails before that leaves the task missing, as it was.
2. A task an administrator disabled on purpose is enabled again by the rollback of a failed repair
   or a failed uninstall, and by any repair that succeeds (it registers the task again).
3. A failed uninstall leaves the task enabled but the trays stopped: the stop is not undone, and
   the trays come back at the next sign-in.

An upgrade runs the old release's uninstall, from the old package. A release built before this
change has no disable, and nothing in the new package can add one to it: in such an upgrade the
task stays enabled between the old release's stop of the trays and its removal of the task.

The limit stays: nothing keeps a person from starting `wren.exe` by hand right after the stop (see
"Restarts and the Restart Manager").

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
install applies: a folder `\Wren` that is not the package's fails the repair. Owner decision of
2026-12-02: the repair checks the folder first (`WrenCheckTaskFolderRepair`, entry point
`WrenCheckTaskFolder`, deferred, as SYSTEM, its result checked). It stands before every other Wren
action of the repair and before every rollback the repair records, so a repair that fails here has
disabled no task, stopped no tray and starts nothing on its rollback: it ends with 1603 and the
trays run on. A folder that is not there is fine, the registration makes it. An administrator must
remove a folder that is not the package's and repair again. The task is deleted and made again, so
its rollback registers it again rather than removing it.

A failed repair rolls back in the reverse order: the trays the repair started are stopped, the task
is registered again, the installer puts the old files back, the task is enabled again, and the
trays are started again.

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

Owner decisions of 2026-12-02: the package never restarts a computer by itself, in any UI level,
and a user who is not an administrator can never make it restart. A run that could not replace a
file in use ends with 3010 and the file is replaced at the next restart. Only a run with the full
window may show the installer's own restart prompt ("restart now or later"), and the computer
restarts only when the person answers yes. A `REBOOT` from the command line, `REBOOT=Force` too, is
set back to `ReallySuppress` in every run without the full window, for every user, administrators
included. That holds for the installer service in every run. msiexec keeps its own copy of the
command line's `REBOOT`, and the package can set it back only where msiexec runs the package's UI
sequence, with the reduced and the full window: with no window and the basic window (`/qn`,
`/quiet`, `/qb`, `/passive`) msiexec keeps a `REBOOT=Force` (or `/forcerestart`, which is
`REBOOT=Force`) as given. At those levels the decision holds only if the service is the process
that decides about the restart. That is an assumption, not documented; check by hand 6 runs those
cases.

| UI level (`UILevel`) | How it is started | Restart prompt | Why |
|---|---|---|---|
| 2, none | `/qn`, `/quiet` | never, ends with 3010 | silent runs stay silent |
| 3, basic | `/qb`, `/passive`, and every repair with no `/q` (`msiexec /f`, shown on a test machine) | never, ends with 3010 | `/passive` is `/qb!-` with `REBOOTPROMPT=S`, which makes any restart automatic, and the level alone cannot tell `/qb` from it |
| 4, reduced | `/qr` | never, ends with 3010 | only the full window is allowed |
| 5, full | `msiexec /i` with no `/q` (shown on a test machine), a double-click on the MSI | yes, when an administrator who is not SYSTEM runs it and `REBOOTPROMPT` is not set | the decision |

How it is made. The Property table sets `REBOOT=ReallySuppressByPackage`. Windows Installer reads
only the first character of `REBOOT`, `R`, which is `ReallySuppress`, so this is the safe default of
every run; the full text tells it apart from a `REBOOT` given on a command line. Two immediate
actions run before `CostInitialize`, in the execute sequence (the installer service) and in the UI
sequence (msiexec, which runs it with the reduced and the full window only). "May prompt" below
means `UILevel = 5 AND AdminUser AND UserSID AND UserSID <> "S-1-5-18" AND NOT REBOOTPROMPT`: the
full window, an administrator who is not SYSTEM, no `REBOOTPROMPT`. `UserSID AND` comes first so
that a `UserSID` that is not set (the `UserSID` page names only Windows 2000, XP and Vista)
suppresses, as every other unknown here does.

- `WrenSuppressRestart` sets `REBOOT=ReallySuppress` when the run may not prompt. In the service its
  condition is `NOT (may prompt)`. It comes after the command line, so a `REBOOT=Force` given to a
  run without the full window, or by a user who is not an administrator, is set back as well, and
  such a run only ever returns 3010. In msiexec its condition is `NOT (may prompt) AND REBOOT <>
  "ReallySuppressByPackage"`: there it leaves the package's default alone. That value already
  suppresses in msiexec (its first character is `R`), and a `REBOOT` that msiexec sets is passed to
  the service (`REBOOT` is on the list of restricted public properties, which are passed to the
  service): a plain `ReallySuppress` from msiexec could not be told from a command line's, so the
  service could never clear it, and a double-click by an administrator whose msiexec has no
  `AdminUser` would never get the prompt.
- `WrenAllowRestartPrompt` clears `REBOOT` when it is still the package's default, on a run that may
  prompt: `may prompt AND REBOOT = "ReallySuppressByPackage"`, the same in both processes. An empty
  value removes a property; the action's value is `[WrenNoValue]`, a private property that is never
  set. A `REBOOT` from an administrator's command line stays: `/norestart`
  (`REBOOT=ReallySuppress`) keeps a full-window run without a prompt, and `REBOOT=Force` asks even
  when no restart is needed.

Which process decides about the restart prompt, msiexec or the service, is not documented. So each
process loosens `REBOOT` only for an administrator. For a user who is not one, the service keeps a
value that starts with `R`, whatever the command line says; msiexec does so with the reduced and
the full window, but with no window and the basic window it runs no sequence of the package and
keeps the command line's `REBOOT` (see above). msiexec runs without elevation, and `AdminUser`
may not be set there even for an administrator; msiexec then keeps the package's default, and the
service decides from its own `AdminUser`. If msiexec is the one that decides and has no
`AdminUser`, a double-click by an administrator shows no prompt; that is the safe side, and check
by hand 6 shows which case holds. `MSIUSEREALADMINDETECTION` is a public property, so the msiexec
side is defence only; the service side is the one a user who is not an administrator cannot change.

SYSTEM (`UserSID` S-1-5-18) is left out because a run as SYSTEM, for example from a deployment tool
or a scheduled task without `/q`, has the full window but nobody to answer the prompt. The same
holds for an administrator account that a deployment tool runs with the full window and nobody
present: such a run waits on the prompt. Deployment tools must give `/q`.

msiexec does not turn `/norestart` into `REBOOT` on a repair (`/f`), and a silent repair on a test
machine with a tray holding `wren.exe` once ended with 1641 and restarted the machine, when the
package had no `REBOOT` of its own; the default and `WrenSuppressRestart` cover that case now.

Shown on a test machine on 2026-12-02 (Windows 11, an elevated administrator signed in on the
console, a file of the package held open by another program):

- `msiexec /i` of a newer version with no `/q` runs with `UILevel` 5 in msiexec and in the service,
  `WrenAllowRestartPrompt` runs in both, and the installer's built-in window asks "You must restart
  your system for the configuration changes made to Wren to take effect", with Yes and No. The
  computer does not restart while the window waits.
- `msiexec /fa` with no `/q` runs with `UILevel` 3. Windows Installer gives a repair the basic
  window, so a repair shows no prompt and ends with 3010. The owner accepted this on 2026-12-02: a
  repair stays quiet.
- With no window, `/fa /qn REBOOT=Force` and `/fa /qn /forcerestart` end with 3010 and no restart;
  the service sets `REBOOT` back and it is the service that decides. `UserSID` is set.
- A run started from a remote shell with no desktop gets `UILevel` 2 whatever `/q` option it has.

Not yet shown on a test machine (checks by hand 5 to 8): that a plain double-click
gets `UILevel` 5 at all (the package has no dialogs of its own, and the documentation does not say
what level such a package gets; if it is 3, the decision of 2026-12-02 is not delivered and the
lead must be told), that the full window then shows the prompt (the installer's built-in message),
that a repair or an uninstall from Settings runs with the basic window and so shows no prompt, and
that `AdminUser` is set in the service for an administrator whose msiexec runs without elevation.
Should it not be set there, the full window shows no prompt either, which is the safe side.

3010 means "not yet applied": the old `wren.exe` stays on disk, and after the run the task starts
it in every session, until the computer restarts. A deployment must treat it so. With the task
disabled between the stop and the start (see above), a sign-in during the run no longer starts the
old file. A standard user can still cause a 3010 on purpose, by holding
`C:\Program Files\Wren\wren.exe` open (users may read it) or by starting it by hand right after
the stop.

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
`REINSTALL AND Installed AND NOT REMOVE`, the uninstall actions `REMOVE="ALL" AND NOT REINSTALL`; the disable of the
task and its rollback add `AND NOT RollbackDisabled` (see above). No row can hold on two kinds: the
install and the repair need `NOT REMOVE` and the uninstall `REMOVE="ALL"`, and the install and the
uninstall need `NOT REINSTALL` and the repair `REINSTALL`.

A run that gives both `REINSTALL` and `REMOVE` is refused, for every user, before the costing
(`WrenRefuseReinstallWithRemove`, condition `REINSTALL AND REMOVE`): it ends with 1603 and changes
nothing. The reason: the `REMOVE` page says the installer evaluates `REMOVE` before `REINSTALL`, and
that a later one of these properties resets what an earlier one set. `REINSTALL=ALL` covers every
installed feature, so such a run may reinstall the product while the property `REMOVE` still reads
`ALL`. Which way the installer goes is not shown, and neither set of actions is right for both:
the uninstall rows would remove the task and stop every tray of a product that stays installed,
and with no Wren action at all the files would be removed under running trays. Both properties are
public and a standard user may give them, so the refusal of a repair by a user who is not an
administrator has no `NOT REMOVE` either (`REINSTALL AND Installed AND NOT AdminUser`; a real
uninstall has no `REINSTALL`). An administrator runs a repair or an uninstall on its own.

A maintenance run of the same product (`msiexec /i` with no property) and a refused downgrade run
none of them. The restart actions run on every kind of run, by the UI level (see above). None of
the four immediate actions runs anything as SYSTEM.
An existing folder `\Wren` is used only when its owner is an administrator or SYSTEM and its
descriptor is the one the package gives; otherwise the install or the repair fails (the repair at
its first Wren action, see "Repair").

## Tests

`test/run-tests.ps1` runs only on a throwaway elevated Windows machine: the hosted runner (when the
workflow is started by hand with `install_tests` on) or a test VM, never a person's computer. It
runs as an administrator and never logs on as another account. Its files go under `RUNNER_TEMP`,
or under `TEMP` when that is not set. It installs A and checks the
files, the shortcut and the task; it reads the security descriptors of the installed files, the
registry key, the shortcut, the task and its folder and fails on any write, change, delete or
take-ownership right given to an identity other than Administrators, SYSTEM, TrustedInstaller or
CREATOR OWNER (matched by well-known SID, so it works on any language), and on an owner that is not
one of those. It installs A1 over A (a second build of the same three numbers, see "Two builds of
the same Cargo version"), then A over A1 (a lower fourth number), upgrades A to B,
tries a downgrade, tries a run with both `REINSTALL` and `REMOVE`, repairs as administrator, tries
a repair with a task folder that is not the
package's, repairs with the trays held, makes a further repair
fail, reads the MSI tables and uninstalls. Each msiexec call
has a time limit and its own `/l*v` log; the last 60 lines of a failing log are printed. The job
has a time limit of 25 minutes. The summary lists the failed checks, the skipped checks and the
notes.

The log of each run must show exactly the Wren actions of its kind, each one exactly once: the
install actions on the install, those and the old release's uninstall actions on the upgrade, on
A1 over A and on A over A1, none on the maintenance run and the downgrade attempt, only
`WrenRefuseReinstallWithRemove` on the run with both `REINSTALL` and `REMOVE`, the repair actions
on the repair, the uninstall actions on the uninstall. Every run of the test is silent, so
`WrenSuppressRestart` runs once in each execute sequence as well (twice on the upgrade and on the
two same-version runs, once more in the old release's uninstall; at most once on the downgrade
attempt, whose refusal WiX places) and `WrenAllowRestartPrompt` never runs. The log must also show
a standard action as run (`InstallInitialize`, or `FindRelatedProducts` for the downgrade attempt
and the run with both, which are refused before it), so a missing or
empty log fails. The tables must hold each Wren action with exactly the condition of its kind of run,
its type (deferred or rollback, as SYSTEM), its entry point and the fixed program path of its
setter; each rollback before the action it undoes, each setter before its action, the repair's
stop between `RemoveExistingProducts` and `InstallFiles`, the disable before the stop (and the
repair's enable rollback after its start rollback), the repair's check of the task folder after
`RemoveExistingProducts` and before every other repair action, the restart actions and the two
refusals, in that order, before `CostInitialize`, and in the UI sequence only the two restart actions, before
`CostInitialize` (`WrenSuppressRestart` there with `AND REBOOT <> "ReallySuppressByPackage"`). The
Upgrade table must have one row that removes products, and it must include its highest version
(`msidbUpgradeAttributesVersionMaxInclusive`, 0x200), which is B's version.
The Property table must hold `REBOOT=ReallySuppressByPackage`, `MSIRESTARTMANAGERCONTROL=Disable` and
`MSIUSEREALADMINDETECTION=1`. The test runs as an administrator, so it shows that an
administrator's repair is not refused, not that another user's is.

The task must be enabled after the install, A1 over A, A over A1, the upgrade, the refused run with
both `REINSTALL` and `REMOVE`, the repair, the refused repair and the failed repair. The logs of
the two same-version runs and of the upgrade (the old release's uninstall), the repair, the failed
repair and the uninstall must have one `disable: task disabled` line, before the first `stop:`
line.

A1 over A, then A over A1 (owner decision of 2026-12-02: builds of one three-number version replace
each other in either order). Each must end with 0 and leave one uninstall entry, with the version
of the build just installed, the task there and enabled, and the program of the build. With a user
signed in, the trays of the old build must be gone (stopped by its uninstall inside the run, after
the stop event) and a new tray must run in each session that had one. The first run alone would
also pass if the installer compared the fourth number (A1 is then simply higher); the second shows
that it does not: were the fourth number compared, A would be refused as a downgrade. The trays of
A are the ones the upgrade to B then stops. The downgrade test (B, then A) stays: a higher
three-number version is still refused.

The run with both `REINSTALL` and `REMOVE` (`msiexec /i {B} REINSTALL=ALL REMOVE=ALL`) must end
with 1603 and show `WrenRefuseReinstallWithRemove` as run and no other Wren action but
`WrenSuppressRestart`; the product must stay B, with one uninstall entry, the task there and
enabled, and with a user signed in the trays must be the same processes as before.

The repair with a task folder that is not the package's (owner decision of 2026-12-02): the test
adds one entry to the list of `\Wren` (Everyone may read), so the package no longer counts the
folder as its own, and runs `msiexec /fa`. The run must end with 1603, its log must have one
`check: the task folder is not the package's` line and no `disable:`, `stop:`, `start:`,
`enable:` or `register:` line, the task must still be enabled, the program unchanged, and with a
user signed in the trays must be the same processes as before. The package's own list is put back
afterwards (in a `finally`), and the test checks it. The "Doing action" lines of the log do not show
this, since the installer writes them for every deferred action when it builds the script.

The log line alone does not show that the task was disabled, and the registration after the files
enables it anyway. So, with a user signed in, the test repairs once more with every tray suspended:
the trays cannot answer the stop event, and the stop waits its 10 seconds before the fallback ends
them. The trays stay suspended until msiexec has ended, and are resumed in a `finally`: the stop
event is a manual-reset event and stays set during that wait, so a tray resumed earlier would end
by itself after it. The test reads the task while msiexec runs and must see `Settings/Enabled`
false; the run must end with 0, the held trays must be ended by the fallback, and the task must be
enabled after it. With no tray running, this check is skipped.

Before the repair the test gives the installed `wren.exe` an old last-write time. The repair is
`msiexec /fa` with no `REBOOT` on the command line, as a repair from Settings: it relies on the
package's own value. It must end with 0 (3010 fails), its log must have no restart line and one
`register: done` line (one `start: done` line too when a user is signed in), the program must match
the build's hash and no longer have the old time (so the repair copied it), and the task must be
there, enabled and protected. Should the package's value not work, the throwaway machine restarts
during the repair and the run ends without a summary.

Then a further repair is made to fail: the test denies SYSTEM (the installer service) the right to
write or delete the installed `LICENSE` with `icacls`, runs `msiexec /fa`, and removes the rule
again. The run must end with 1603 (anything else fails the check, since the part then proves
nothing), its log must show the disable before the stop and one `enable: task enabled` line after
the disable (the rollback), the task must be enabled, the program unchanged, and with a user signed
in a tray must run again. That InstallFiles fails on that rule, and not later or not at all, is
the test's expectation; the first run on the test VM shows it.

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
   and the log must show `WrenSuppressRestart` and `WrenRefuseRepairWithoutAdministrator` as run, no
   `WrenStopTraysRepair`, no restart, and the property `AdminUser` unset. `REBOOT=Force` is given
   to show that it has no effect; note in the log whether it reached the run at all. Keep both
   logs.
4. Sign in as the standard user, then uninstall as an administrator: the uninstall stops that
   user's tray.
5. Sign in as the standard user, then repair as an administrator from Programs and Features (with
   its normal window, not silent): the tray goes away and comes back, and the computer does not
   restart. Note the UI level the log shows (`UILevel`) and whether a restart prompt appears (with
   the basic window none should). Note whether any window about files in use appears before the
   progress: with the Restart Manager off and no dialog of its own, the package relies on the
   installer's built-in window for that case.
6. The restart prompt of a run with the full window (owner decision of 2026-12-02), only on a
   throwaway test machine. First read `UILevel` from the `/l*v` log of a plain double-click on the
   MSI (set logging by policy for that, `Logging=voicewarmupx`) and of `msiexec /i` with no `/q`:
   it must be 5. If it is 3, stop here and tell the lead: the decision is then not delivered, and
   the level alone cannot tell `/qb` from a double-click. Sign in as the standard user, so a tray
   runs. As an administrator, open
   a command prompt that is not elevated, and run `msiexec /fa {product code} /l*v repair.log`
   (no `/q`: the full window; it asks for elevation). While it runs, start `wren.exe` by hand in the
   standard user's session right after the stop, so a file stays in use. Expected: the installer's
   prompt to restart now or later; answer no, the run ends with 3010 and the computer does not
   restart. Repeat with an elevated command prompt. Then repeat with `/qb`, `/passive`, `/qr`,
   `/qn` and `/norestart`: no prompt and no restart, 3010 each time. Keep the logs; each must show
   `WrenSuppressRestart` or `WrenAllowRestartPrompt` as run, and the property `REBOOT` at the end;
   note whether the restart line is written by msiexec (`(c)`) or by the service (`(s)`), and
   record `AdminUser`, `UserSID` and `REBOOT` from both property dumps, the `(c)` one and the `(s)`
   one. In the full-window runs by the administrator, msiexec must not show `WrenSuppressRestart`
   as run (it leaves the package's default alone), and the service must show
   `WrenAllowRestartPrompt` as run when its `AdminUser` is set.
   A failed decision, not a test accident: the level is 5 but the computer restarts (by itself,
   with no prompt, or before anyone answered). Then the decision of 2026-12-02 on the full-window
   prompt (D1) fails: stop, keep the logs and tell the lead; `WrenAllowRestartPrompt` must then go,
   and every run keeps `ReallySuppress`. Until this check has passed, "never restarts by itself"
   is shown only for the levels 2 to 4, for SYSTEM, for `REBOOTPROMPT` and for users without
   `AdminUser`.
   Then `REBOOT=Force` at the levels where msiexec runs no sequence of the package (owner decision
   of 2026-12-02: the package never restarts a computer). As an administrator, with a file in use
   as above, run `msiexec /fa {product code} /qn REBOOT=Force /l*v`, the same with `/qb` instead of
   `/qn`, and `msiexec /fa {product code} /qn /forcerestart /l*v`. Expected each time: no restart,
   3010; the `(s)` property dump shows `REBOOT` `ReallySuppress`. msiexec keeps `Force` in its own
   copy at these levels, and the package cannot change that. A restart in any of these runs is a
   failed decision E2, not a test accident: stop, keep the logs and tell the lead.
   No automatic proof exists: the test runs silent, and a prompt needs a person.
7. A user who is not an administrator, in a full-window run (owner decision of 2026-12-02), only
   on a throwaway test machine. As the standard user (one without the right "Shut down the
   system", if the policy allows that), run `msiexec /x {product code} /l*v` with the full window,
   give an administrator's name and password at the elevation prompt, and keep a file in use as in
   check 6. Repeat with `REBOOT=Force` on the command line. Expected each time: no prompt, no
   restart, 3010; the log shows no `WrenAllowRestartPrompt`, `WrenSuppressRestart` as run in the
   service, and in msiexec only on the run with `REBOOT=Force` (msiexec leaves the package's
   default alone). Note whether `(c)` or `(s)` writes the restart line.
8. A full-window run as SYSTEM, only on a throwaway test machine: start
   `msiexec /fa {product code} /l*v` with no `/q` from a scheduled task that runs as SYSTEM, with a
   file in use as in check 6. Expected: the log shows `WrenSuppressRestart` as run, the run ends
   with 3010, and the computer does not restart. Should the run hang instead, end it and tell the
   lead.
9. A run with both `REINSTALL` and `REMOVE=ALL` by a standard user, only on a throwaway test
   machine (the test covers the administrator's run). Switch the repair prompt off by policy as in
   check 3, sign in as the standard user so that a tray runs, and run
   `msiexec /i {product code} REINSTALL=ALL REMOVE=ALL /qn /l*v both.log` as that user. Expected:
   1603, the log shows `WrenRefuseRepairWithoutAdministrator` as run (it stands first) and no
   `disable:`, `stop:` or `register:` line. Should Windows refuse the run itself first (for example
   1625, with no Wren action in the log), note that; it passes as well. In both cases the product
   stays installed (one
   uninstall entry, `C:\Program Files\Wren` there), the task there and enabled, and the tray the
   same process. Record whether the product stayed installed. Anything else: keep the log and tell
   the lead.

## Parameters with no default

`build.ps1` takes these with no default: `-Version`, `-Manufacturer` and the paths.

- `-Manufacturer` is `Wren` (owner decision of 2026-12-02), shown as the publisher in Add or
  remove programs. The workflow passes it.
- `-Version` is three numbers, or four. Owner decision of 2026-12-02: the package of a commit takes
  major.minor.patch from the Cargo workspace version (`[workspace.package] version` in the root
  `Cargo.toml`, read with `cargo metadata`; every workspace member must have that version, three
  plain numbers) and the workflow's run number as the fourth number. The ranges are
  255.255.65535.65535; `build.ps1` refuses anything else. Windows Installer shows the fourth number
  but ignores it when it compares versions, so two builds of one Cargo version are the same version
  to it; they replace each other (see below).
- The workflow builds four packages into the artifact `wren-test-msi`: `wren-<version>.msi` of the
  commit, and the test packages `wren-0.1.0.msi` (A), `wren-0.1.0.1.msi` (A1, a second build of A's
  three numbers) and `wren-0.2.0.msi` (B), whose versions are test values for the upgrade tests
  only. Do not install a test package on a computer that will get the real package: B's 0.2.0 is
  higher than the Cargo version and would refuse it as a downgrade.
- Known limit: a re-run of a workflow run ("Re-run jobs") keeps the run number, so it gives a
  second package with the same four numbers (and a new product code). The two replace each other
  like any two builds of one version (see below), so this is accepted; tell the packages apart by
  the run and attempt they came from, not by the version. No test installs the package of the
  commit itself: the install tests use the test packages only.

### Two builds of the same Cargo version

Owner decision of 2026-12-02: builds of the same three-number version replace each other, in
either order. The package has a new product code on every build (`Product Id="*"`), and
`MajorUpgrade` sets `AllowSameVersionUpgrades="yes"`: WiX then marks the highest version of the
upgrade row as included (`msidbUpgradeAttributesVersionMaxInclusive`). Windows Installer compares
only the first three numbers (Upgrade table: "the installer ignores the fourth field"), so
installing `0.0.0.58` over an installed `0.0.0.57` finds `0.0.0.57` as a product to remove, and
so does installing `0.0.0.57` over an installed `0.0.0.58`: a lower fourth number replaces a
higher one as well (the WiX documentation says so: 1.0.0.1 "upgrades" 1.0.0.2998). The run is an
upgrade like any other: the old build's own uninstall, inside `RemoveExistingProducts`, disables
the task, stops the trays and removes the task; then the new build registers the task, enabled,
and starts it. One entry stays in Add or remove programs, with the new build's version. A run that
fails rolls back as an upgrade does: the new build's rollback removes its task, then the old
build's rollback registers its task again and enables it, so the first build stays installed with
its task (the trays it stopped come back at the next sign-in). A higher three-number version that
is installed is still refused as a downgrade. The upgrade search uses the table of the package
that is being installed, so a build made before this change, run over a newer build of the same
three numbers, does not remove it and becomes a second product, as before.

`light` reports ICE61 as a warning for every package ("This product should remove only older
versions of itself"), because the row that removes products includes the package's own version.
That is the intended behaviour. `build.ps1` runs `light` without `-wx` and checks only its exit
code, so the warning does not fail the build; it stays visible in the build log.

## Signing (build step 11)

`sign.ps1` signs the Windows release artefacts using **Microsoft Artifact Signing** (`signtool.exe`
with `Azure.CodeSigning.Dlib.dll`, a freshly generated `metadata.json`, and RFC 3161 timestamping;
design sections 8.1, 8.2, 8.3, 8.6 and 12 step 11). It runs on the Windows signing host only and
never runs `cargo`, `rustc` or any build script: it reads only the unsigned build artefacts
(`wren.exe`, `wren_msi_ca.dll` and their `SHA256SUMS`), CI's independent program hash list
(`programs-SHA256SUMS.txt`), and this checkout's `build.ps1`, `wix/Product.wxs` and `LICENSE`.

```powershell
packaging\windows\sign.ps1 -Mode sign -Version V -Manufacturer Wren `
  -ProgramsDir <build-out> -CiSums <ci-programs-SHA256SUMS.txt> -WixBin <wix314> [-PlanOnly] [-Prompt]

packaging\windows\sign.ps1 -Mode verify -Msi <wren-V.msi> -Version V [-Manufacturer Wren] `
  [-ProgramsDir <build-out>] [-CiSums <ci-programs-SHA256SUMS.txt>]
```

### What is signed and verified

Every Windows release makes **exactly three** Artifact Signing calls (matched against the
`SignTransactions` diagnostic log after each release):

1. `wren.exe` — signed with `/fd SHA256 /tr http://timestamp.acs.microsoft.com /td SHA256 /dlib ... /dmdf ...`.
2. `wren_msi_ca.dll` — signed with the same flags.
3. `wren-<Version>.msi` — assembled from the signed `wren.exe`, signed `wren_msi_ca.dll` and
   `LICENSE` via `build.ps1`, then signed with the same flags and `/d "Wren"`.

After each PE is signed, `sign.ps1` verifies:
- `signtool.exe verify /pa /v` (default Authenticode policy, SHA-256 file hash, verified timestamp,
  and 0 errors) and `Get-AuthenticodeSignature` (`Valid`, publisher matching
  `WREN_WIN_SIGN_PUBLISHER`, timestamp certificate present).
- **PE signature-only structural proof (`Test-PeSignatureOnly` in `lib-sign.ps1`):** compares the
  signed PE32+ file against the unsigned CI-verified input byte for byte and proves that only the
  4-byte `CheckSum`, the 8-byte `IMAGE_DIRECTORY_ENTRY_SECURITY` entry, under 8 zero alignment
  bytes, and valid `WIN_CERTIFICATE` (`0x0200` / `0x0002` PKCS#7) entries ending at EOF changed.

After the MSI is signed, `sign.ps1` verifies its Authenticode signature, reads `ProductVersion`,
`Manufacturer` and `UpgradeCode` from the MSI `Property` table directly through `msi.dll`, extracts
the embedded `WrenMsiCa` binary and `wren.cab` (`WrenExe`), and checks that both embedded files
match the signed SHA-256 hashes byte for byte.

### Runtime environment variables

All service values are supplied at run time; none has a default in this repository. Placeholders:
`<REGION>`, `<ACCOUNT>`, `<PROFILE>`, `<PUBLISHER>`.

```powershell
$env:WREN_WIN_SIGN_ENDPOINT      = 'https://<REGION>.codesigning.azure.net'
$env:WREN_WIN_SIGN_ACCOUNT       = '<ACCOUNT>'
$env:WREN_WIN_SIGN_PROFILE       = '<PROFILE>'
$env:WREN_WIN_SIGN_PUBLISHER     = '<PUBLISHER>'
# Single allowed Azure.Identity provider (default: EnvironmentCredential). Every other
# DefaultAzureCredential provider is placed in ExcludeCredentials in the temporary metadata.json.
$env:WREN_WIN_SIGN_CREDENTIAL    = 'EnvironmentCredential'
# Optional overrides:
# $env:WREN_WIN_SIGN_TIMESTAMP_URL = 'http://timestamp.acs.microsoft.com'
# $env:WREN_WIN_SIGN_TOOL          = 'C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\signtool.exe'
# $env:WREN_WIN_SIGN_DLIB          = "$env:LOCALAPPDATA\Microsoft\MicrosoftArtifactSigningClientTools\Azure.CodeSigning.Dlib.dll"
# $env:WREN_WIN_SIGN_OUT           = '<empty output folder>'
```

`-PlanOnly` checks checkout ACLs, copies and verifies both binaries against the build and CI lists,
checks imports and unsigned PE structure, rehearses MSI assembly in a temporary folder, prints the
3-signature summary, and exits `0` without calling `signtool.exe` or creating the output folder.

### Signing tests

`test/sign-tests.ps1` checks PowerShell AST syntax, static security invariants, `metadata.json`
`ExcludeCredentials` isolation, ACL checks, adversarial PE32+ tamper detection (`Test-PeSignatureOnly`),
argument/environment refusals, and — when given `-ProgramsDir` and `-WixBin` (as in the `Windows MSI`
workflow) — an end-to-end stubbed run covering `-PlanOnly`, the 3-call signing flow, real MSI
assembly and embedded payload extraction, `verify` mode, and tamper refusal during signing. Nothing
in CI uses any signing identity, credential, or network signing service.
