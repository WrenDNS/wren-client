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

Each rollback action stands before the deferred action it undoes in the sequence, so it is recorded
when that action fails half way. The install folder is a private property (`WrenInstallFolder`), so a
command line cannot move it. The shortcut belongs to the program's component and writes no
registry value. The stop of the trays is not undone on a failed uninstall (a reading: they come
back at the next sign-in or with the task).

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

The install-side actions need `NOT Installed` as well as `NOT REINSTALL`, so a repair and a
maintenance run of the same product (`msiexec /i` with no property) run none of them. An existing
folder `\Wren` is used only when its owner is an administrator or SYSTEM and its descriptor is the
one the package gives; otherwise the install fails. Each deferred action gets its program path
from an immediate action of the same name.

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
passes when every tray ended after the stop event. With a standard user signed in this proves the
gentle stop of that user's tray. With nobody signed in, the tray start check is skipped. With no
tray before the upgrade (nobody signed in, or the start check failed), the tray stop and gentle
stop checks are skipped. The summary lists the skipped checks.

### Checks by hand

The test does not log on as a standard user, so it does not prove what a person sees. Check
each of these once on a real computer (Windows 11, with an administrator and a standard user);
the test covers the stop of item 4 inside the upgrade (the old release's uninstall) when a
standard user is signed in during the run:

1. Sign in as the standard user: the tray starts from the `\Wren\Tray` task.
2. As the standard user, try to delete or change a file in `C:\Program Files\Wren`: it is refused.
3. As the standard user, start a repair of Wren (Apps and features, or `msiexec /fa`): it asks for
   an administrator, and the installed files and the task stay as they are.
4. Sign in as the standard user, then uninstall as an administrator: the uninstall stops that
   user's tray.

## Parameters with no default (owner's values)

`build.ps1` takes these with no default: `-Version` (the version policy), `-Manufacturer` (the
legal publisher name, shown in Add or remove programs), and the paths. The workflow passes test
values only.
