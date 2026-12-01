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
| `WrenStartTask` (after `WrenRegisterTask`) | install and upgrade | `WrenStopTraysRollback` stops what it started |
| `WrenStopTraysRemove` (before `RemoveFiles`) | uninstall | none |
| `WrenRemoveTask` (after `RemoveFiles`) | uninstall | `WrenRollbackRemoveTask` registers the task again |

Each rollback action stands before the deferred action it undoes in the sequence, so it is recorded
when that action fails half way. The install folder is a private property (`WrenInstallFolder`), so a
command line cannot move it. The shortcut belongs to the program's component and writes no
registry value. The stop of the trays is not undone on a failed uninstall (a reading: they come
back at the next sign-in or with the task).

All are skipped when `REINSTALL` is set (a repair). Each deferred action gets its program path
from an immediate action of the same name.

## Tests

`test/run-tests.ps1` runs on the hosted runner only. It installs A, checks the files, the
shortcut, the task and its settings, makes a throwaway standard account for the attempts that must
fail, upgrades A to B with a tray started beforehand, tries a downgrade, repairs as administrator
and as the standard account, reads the MSI tables and uninstalls.

## Parameters with no default (owner's values)

`build.ps1` takes these with no default: `-Version` (the version policy), `-Manufacturer` (the
legal publisher name, shown in Add or remove programs), and the paths. The workflow passes test
values only.
