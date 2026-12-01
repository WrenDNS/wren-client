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

The install-side actions need `NOT Installed` as well as `NOT REINSTALL`, so a repair and a
maintenance run of the same product (`msiexec /i` with no property) run none of them. An existing
folder `\Wren` is used only when its owner is an administrator or SYSTEM and its descriptor is the
one the package gives; otherwise the install fails. Each deferred action gets its program path
from an immediate action of the same name.

## Tests

`test/run-tests.ps1` runs on the hosted runner only, in the foreground of its workflow step, as the
administrator the runner is. It never logs on as another account. It installs A and checks the
files, the shortcut and the task; it reads the security descriptors of the installed files, the
registry key, the shortcut, the task and its folder and fails on any write, change, delete or
take-ownership right given to an identity other than Administrators, SYSTEM, TrustedInstaller or
CREATOR OWNER (matched by well-known SID, so it works on any language), and on an owner that is not
one of those. It starts a tray from the task, upgrades A to B,
tries a downgrade, repairs as administrator, reads the MSI tables and uninstalls. Each msiexec call
has a time limit and its own `/l*v` log; the last 60 lines of a failing log are printed. The job
has a time limit of 25 minutes.

### Checks by hand

The runner test does not log on as a standard user, so it does not prove what a person sees. Check
each of these once on a real computer (Windows 11, with an administrator and a standard user):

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
