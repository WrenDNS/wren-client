<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
# macOS package of the wren program

Design sections 5.1, 5.3, 7.2, 8.3 and 12 step 9. The package installs `Wren.app` in `/Applications`
and a launch agent for every user, for macOS 13 and later, on arm64 and x86_64. It is **unsigned**
and **not a release** (design 8.1): signing, notarisation and the keychain entitlement are build step
11 and belong to the owner. Nothing here reads, creates or asks for a key, a certificate or a Team ID.

The bundle identifier and the launch agent label are `com.wrendns.wren`. The package identifier is
`com.wrendns.wren.pkg`.

## Contents

All entries are owned by `root:wheel`. `test/expected-files.txt` is the list that the build and the
content test compare with.

| Path | Mode |
|---|---|
| `/Applications/Wren.app/Contents/Info.plist` | 0644 |
| `/Applications/Wren.app/Contents/MacOS/wren` (universal program, arm64 and x86_64) | 0755 |
| `/Applications/Wren.app/Contents/Resources/Wren.icns` | 0644 |
| `/Applications/Wren.app/Contents/Resources/LICENSE` (the repository licence) | 0644 |
| `/Applications/Wren.app/Contents/Resources/uninstall` (the uninstall script) | 0755 |
| `/Library/LaunchAgents/com.wrendns.wren.plist` | 0644 |

The launch agent starts `/Applications/Wren.app/Contents/MacOS/wren --tray` in each signed-in GUI
session (`LimitLoadToSessionType` Aqua) and restarts it after it ends (`KeepAlive`). The payload
templates are in `payload/`: `Info.plist` (the version is filled in by the build) and
`com.wrendns.wren.plist`.

There is no LaunchDaemon and no setuid file, and the package's scripts use no network. The only
programs that run as root are the three root scripts below.

## Install scripts

The scripts are built from `scripts/lib.sh` (the shared prologue) and one body each. Each is one
self-contained file that uses only absolute tool paths and reads nothing from the caller's
environment, home folder or temporary folder.

**`preinstall`** (before the files are written; `scripts/preinstall.sh`)

1. Exit 1 unless the effective user is root and the target volume is `/`.
2. Exit 1, with nothing written, when `/Applications/Wren.app` is a link or a bundle with another
   identifier. The message asks for the app to be removed first.
3. Stop the agent in every session that has a GUI or runs the program (`launchctl bootout`), so
   `KeepAlive` does not start it again.
4. Stop the trays that were started by hand (from Finder, `open` or a terminal): `SIGTERM`, up to 10 s,
   then `SIGKILL`, up to 5 s. A survivor is logged. The step never fails the install.
5. Exit 0.

**`postinstall`** (after the files are written; `scripts/postinstall.sh`)

1. Exit 1 unless the effective user is root and the target volume is `/`.
2. Check the installed tree. Every node of `Wren.app` is a folder or a regular file owned by root,
   with no link, no write for group or others, no set-id or sticky bit and no access-list entry. The
   program and the launch agent file are regular files. `/Library/LaunchAgents`, `/Library` and `/`
   are root-owned folders with the same limits. The launch agent must be a valid property list with
   the label, the program and `--tray`. On a failure the launch agent file is removed (so nothing loads
   it at the next sign-in), the log says so, and the script exits 1.
3. For each user with a GUI session: stop the agent in that session, then `launchctl bootstrap` the
   launch agent. A failed bootstrap is logged and the loop goes on. A user who switched Wren off in
   Login Items keeps that choice.
4. Exit 0, also when a bootstrap failed.

The check does not look at `/Applications` itself. Stock `/Applications` is `root:admin 0775`, so only
administrators can add or rename apps there (see the readings below for the package's own setting).

**`uninstall`** (`Wren.app/Contents/Resources/uninstall`; run it with `sudo`, see the last section)

Arguments: none, or `--dry-run`. Any other argument exits 64.

- `--dry-run` needs no root and changes nothing. It prints one action per line: `bootout gui/<uid>/com.wrendns.wren`
  for each session, `stop <pid>` for each tray, `remove /Library/LaunchAgents/com.wrendns.wren.plist`,
  `remove /Applications/Wren.app` and `forget com.wrendns.wren.pkg`.
- Without root (and not `--dry-run`) it logs `run this with sudo` and exits 77, changing nothing.
- With root, in this order: remove the launch agent file; stop the agent in every session; stop the
  trays (a survivor is logged and the run goes on); remove the app (only the link, if the app is a
  link); forget the receipt `com.wrendns.wren.pkg`. A second run exits 0.

It keeps the per-user folders (`~/Library/Application Support/Wren`, `~/Library/Logs/Wren`), the Login
Items record, a user's `launchctl disable` setting and the notification permissions.

### Exit codes

| Script | 0 | 1 | 64 | 77 |
|---|---|---|---|---|
| preinstall | done (a surviving tray is logged) | not root, another target volume, a link or a foreign app at the app path | | |
| postinstall | done (a failed bootstrap is logged) | not root, another target volume, or the tree or plist check failed (launch agent removed) | | |
| uninstall | done; a second run too | | an unknown argument | not root (no change) |

The root scripts write their log lines to standard output. Those lines are expected in the installer
log, `/var/log/install.log`; that is not yet checked on a test machine.

## Build

```sh
packaging/macos/build.sh <version>
```

Run on a Mac (the script refuses any other system). The program is built by
`packaging/repro/build-programs.sh macos-universal`, the same script every system uses (design 8.3); it
needs the Rust targets `aarch64-apple-darwin` and `x86_64-apple-darwin`.

- `<version>` has no default. See the version rule below.
- Environment:
  - `WREN_PKG_OUT`: the output folder. Default `dist/macos` in the checkout (git-ignored). It must be
    empty or missing.
  - `WREN_PKG_PROGRAMS`: a folder that `build-programs.sh macos-universal` wrote. When it is unset, the
    script builds the program into `<output>/programs` first.
  - `SOURCE_DATE_EPOCH`: the time of every file in the package. Default: the commit time of `HEAD`
    (the checkout must be a git checkout of its own).
- The script refuses with exit 64 when: the version is bad (checked first); the system is not Darwin;
  the output folder is not empty; the program does not match its line in `SHA256SUMS`; the program is
  not exactly arm64 and x86_64; a slice has a minimum system other than 13.0; the staged tree differs
  from `test/expected-files.txt`. It exits 1 when a path of the build machine (the checkout, the output
  folder, the work folder or the home folder) is in the staged files or in the expanded package; the
  package is then removed.
- Outputs in `dist/macos/` (or `WREN_PKG_OUT`):
  - `wren-<version>.unsigned.pkg`, the package;
  - `SHA256SUMS`, the hash of the package;
  - `programs-SHA256SUMS.txt`, the hashes of the program;
  - `programs/`, the program build (its `build-info.txt` holds paths of the build machine and is not
    for sharing).
- The last line of the output is `UNSIGNED: not a release (design 8.1); signing is step 11`.

## Version rule

`<version>` is `X.Y.Z` or `X.Y.Z.N`: plain numbers, no leading zero, at most nine digits each. The
build script takes the version as its argument and reads no file. The CI workflow (`macos-pkg.yml`) reads
`X.Y.Z` from `cargo metadata` and appends the run number as the fourth field (`X.Y.Z.$GITHUB_RUN_NUMBER`).

- `CFBundleShortVersionString` is `X.Y.Z`. `CFBundleVersion` and the package version are the whole string.
- The bundle is not version-checked (`BundleIsVersionChecked` false): an earlier package installs over a
  newer one (design 7.4). This is a rollback, by design.
- Accepted by the build: `0.1.0`, `0.1.0.7`, `0.0.0.0`. Refused with exit 64 and `wren-pkg: bad version`:
  `01.1.0`, `1.2.3.4.5`, `1.0`, `1234567890.0.0`, and an empty version.
- Notarisation may not accept a fourth field in `CFBundleVersion`. Step 11 checks it; the fallback is
  `CFBundleVersion` of `X.Y.Z`.

## Test

`test/run-tests.sh` has three modes. Each check prints `PASS`, `FAIL`, `SKIP` or `NOTE`, then a
summary line. Exit codes: 0 all passed, 1 a check failed, 64 usage, 77 a guard refused.

```sh
packaging/macos/test/run-tests.sh scripts
packaging/macos/test/run-tests.sh content --pkg <file> --version <X.Y.Z[.N]> --programs <dir> \
  [--pkg-same <file>] [--pkg-next <file> --version-next <X.Y.Z[.N]>]
sudo env WREN_TEST_MACHINE=yes sh packaging/macos/test/run-tests.sh install --i-am-on-a-test-machine \
  --pkg-a <file> --pkg-a1 <file> --pkg-b <file> --version-a <V> --version-a1 <V> --version-b <V> \
  --programs <dir> [--no-gui-ok] [--with-status-file] [--std-user]
```

- **`scripts`**: no root. Runs in CI on the ubuntu checks job. It checks the syntax of every shell file
  (`sh -n`, `dash -n`, `shellcheck -s sh`, which must be installed), the greps of the root scripts and of
  `build.sh`, the version rule (`build.sh` with bad versions, exit 64), and the rules of the workflow file.
- **`content`**: no root, and it writes only in its own work folder. It runs on a Mac: in CI on the
  macOS job, and by hand on a Mac. It opens the package and checks it: the signature state, the expanded
  layout, `PackageInfo`, the `Bom` against `expected-files.txt`, the scripts, the plists, the program hash,
  the architectures and the minimum system, the uninstall (`--dry-run`), the icon, and the root scripts
  run against stubs of `launchctl`, `ps`, `lsof`, `kill` and `pkgutil` in the work folder. `--pkg-same`
  compares a second build of the same version (`Bom` and `Payload` equal); `--pkg-next` compares an
  upgrade (the same identifier and file list). The package file bytes are never compared.
  It refuses (exit 77) when `/Applications/Wren.app`, the launch agent file or the receipt
  `com.wrendns.wren.pkg` exists.
- **`install`**: root, on a disposable macOS test machine only. It really installs, upgrades (A to A1, A1
  to A, A to B, B to A), stops and restarts the agent, runs the uninstall, and checks each result. Steps
  that need a signed-in user are skipped when `--no-gui-ok` lets the run go on with none. `--std-user` creates a
  standard test user and removes it. `--with-status-file` writes a notice into the agent's status folder
  and checks the presence file of each signed-in user. The run copies the packages and the program into
  a root-only work folder and deletes only what it made.

Guards: `install` exits 77 with no change unless every one of these holds, checked before anything is
written. The cleanup runs only after them.
1. `--i-am-on-a-test-machine` and `WREN_TEST_MACHINE=yes`.
2. A Mac, and root.
3. `/etc/wren-test-machine` is a root-owned regular file, made by hand by the owner of the test machine.
4. None of these exists: `/Applications/Wren.app`, the launch agent file, the receipt, the agent's status folder.
5. With `--std-user`, the user `wrentest` does not exist.
6. A signed-in user, unless `--no-gui-ok`.
7. Each package has its `SHA256SUMS` next to it, and the programs folder has `wren` and `SHA256SUMS`.

The install mode never runs on a hosted CI runner and never on a Mac that a person uses. The test
machine is the only place it runs.

## Readings and limits

- The `.pkg` file bytes are not reproducible (the archive's times differ). The program, the `Bom` and the
  `Payload` are; the content test compares those.
- A postinstall failure leaves the files in place and removes the launch agent file.
- A failed load in a session does not fail the install. A user who signs in later gets the agent at sign-in.
- A user who signs in between preinstall and postinstall is handled by postinstall (stop, then bootstrap).
- A process that survives `SIGKILL` is logged. It does not fail the install or the uninstall. A removed
  program cannot start again, and a running process keeps its old file until it ends.
- Trays are found by their real program file (`lsof`), not by their name or argument zero, which anyone
  can set.
- A foreign `/Applications/Wren.app` (another bundle identifier, or a link) makes the install refuse.
- Each user's own actions affect only that user and leave the presence file stale or missing, which the
  agent reports: switching Wren off in Login Items, `launchctl bootout` or `launchctl disable` in their own
  session, and a launch agent with the same label in `~/Library/LaunchAgents`. The agent does not stop
  them.
- The uninstall leaves the per-user folders, the Login Items record, a user's `launchctl disable`
  setting (it survives a reinstall) and the notification permissions. Never run `launchctl enable` for
  the agent: it is the owner's choice to leave the agent off.
- Whether the package keeps the owner and mode of `/Applications` is the result of gate E0, a check on a
  disposable test machine that is not yet run. The build's setting is `APPLICATIONS_KEEP_PERMISSIONS` in
  `build.sh` (0 now). If E0 shows a change, the fallback sets `overwrite-permissions="false"` in the
  component, and `test/expected-files.txt` and the content test change with it. Until then the `Bom` records
  `./Applications` as `root:wheel 0755`.
- The package is unsigned, and so is the program in it. Nothing here claims an install or Gatekeeper result
  for an unsigned package.

## Not done until signing (build step 11)

- Signing of the program and the bundle, inside out, with the hardened runtime, a timestamp and the
  identifier `com.wrendns.wren`; no `--deep`; the entitlements file with the keychain access group
  (`<Team ID>.com.wrendns.wren`, which needs the owner's Team ID).
- Signing of the package with the Developer ID installer identity, notarisation, stapling, and the checks
  `spctl --assess --type install` and `pkgutil --check-signature`.
- The designated requirement of the signed bundle, and the content test's `--signed` option (the
  comparison with the thin slices after `codesign --remove-signature`). Neither exists yet.
- The file name `.unsigned` is replaced by the signed name. The content test (C01) fails when the name lacks
  `.unsigned` and the package has no signature.
- The four-field `CFBundleVersion` under notarisation (the fallback is `X.Y.Z`).
- `build.sh` has a comment block headed `STEP 11 (not here)` with the same list.

## Uninstall

```sh
sudo /Applications/Wren.app/Contents/Resources/uninstall
```

Never `sudo -E`: the environment of the caller is not kept. Use `--dry-run` first to see the actions.
