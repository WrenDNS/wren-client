<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
# macOS package of the wren program

Design sections 5.1, 5.3, 7.2, 8.3 and 12 step 9. The package installs `Wren.app` in `/Applications`
and a launch agent for every user, for macOS 13 and later, on arm64 and x86_64. `build.sh` makes
an **unsigned** package, which is **not a release** (design 8.1). Signing, notarisation and the keychain
entitlement are build step 11 and belong to the owner: `sign.sh` (see "Signing") does the first two. Nothing
in this folder holds a key, a certificate, a Team ID or any other credential; they are given at run time.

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
- Four-field `CFBundleVersion` (`X.Y.Z.N`, e.g. `0.1.0.1`) was verified accepted by Apple's notary
  service on macOS 27.2.1 (`notarytool 1.1.4`, `statusCode 0`, both `arm64` and `x86_64` cdhashes
  in the ticket). No three-field fallback is needed.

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

`test/sign-tests.sh --pkg <unsigned package> --version <V> --programs <dir>` (a Mac, no root) runs a copy of
`sign.sh` against stubs; see "Ad-hoc mode". The `scripts` mode also checks `sign.sh` and `lib-pkg.sh` (syntax,
the greps of the signing call and the notary key, and the refusals with exit 64).
The `content` mode takes `--signature none|adhoc|developer-id`, `--team-id <T>` and `--pkg-unsigned <file>`.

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
- The package from `build.sh` is unsigned, and so is the program in it. Nothing here claims an install or
  Gatekeeper result for an unsigned package or an ad-hoc one.

## Signing (build step 11)

`sign.sh` is the attended signing step. It runs on a Mac, run by the owner at the Mac, with the Developer
ID identities on a hardware token (PIV smart card; the keys cannot be exported). It never runs a
compiler, a build script or anything from the build account's tree: it reads only the artefact (the
unsigned package of `build.sh`) and the hash lists. `build.sh` and `sign.sh` build the package through
the same code, `lib-pkg.sh`, so the signed package is built exactly as the unsigned one.

```sh
packaging/macos/sign.sh adhoc        --pkg F --version V [--ci-sums F]
packaging/macos/sign.sh developer-id --pkg F --version V --ci-sums F [--plan-only]
packaging/macos/sign.sh notarize     --pkg F --version V [--submission-id UUID]
packaging/macos/sign.sh verify       --pkg F --version V [--ci-sums F] (--adhoc | --developer-id)
```

### What is signed, and why one `codesign` call

1. `Wren.app`, with one `codesign` call: `--sign <identity> --timestamp --options runtime --identifier
   com.wrendns.wren`. No `--deep`, no `--force`, no entitlements, no `--keychain`. The bundle signature is
   the signature of its main program `Contents/MacOS/wren`, so it is one signature per architecture (two for
   the universal program). Signing the program on its own first would cost more touches and be overwritten.
   There is no other Mach-O file and no nested code.
2. The product package, with `productsign --sign <identity> --timestamp`. The component package inside is
   not signed on its own.

Sealed by the bundle signature, not signed on their own: `Info.plist`, `Resources/Wren.icns`,
`Resources/LICENSE`, `Resources/uninstall`. Covered by the package signature only: `preinstall`,
`postinstall` and the launch agent file.

The hardened runtime (`--options runtime`) is set with no entitlements: notarisation needs it and a secure
timestamp, the program is native code with no JIT and links only system libraries (content check C11), and
`get-task-allow` would be refused. The keychain access group entitlement (`<TEAM_ID>.com.wrendns.wren`) is
not part of this step: it probably needs a provisioning profile in the bundle, which changes the file list.

The package is built again from the signed files and compared with the unsigned input: the scripts are
equal, `PackageInfo` differs only in its `<payload>` size line and (when signing a package built on
another macOS version) the `<pkg-info>` `generator-version="InstallCmds-..."` attribute, `Distribution`
differs only in the `installKBytes` lines, and every payload file is equal except `MacOS/wren` and the
new `_CodeSignature` (`test/expected-files-signed.txt` lists the two entries that signing adds). The signed program must equal the unsigned program slice by slice in everything but
the signature: the header differs only in the two load command counts (the signature command is new, or
the linker's own signature command is replaced), every raw byte of every other load command is equal
except the two `__LINKEDIT` sizes (which are verified by value: `filesize` reaches the end of the file
and `vmsize` is page-aligned), the signature lies inside `__LINKEDIT` after every segment and table,
and every byte up to the signature is equal (with under 16 bytes of zero alignment padding at most).
The check reads the raw Mach-O bytes directly with `od` and `awk` (`slice_signature_only` in
`lib-pkg.sh`); it does not use `codesign --remove-signature` or `otool` text output.

### What to expect at the token

| Step | Tool | PIN prompts | Touches |
|---|---|---|---|
| 1 | `codesign` of `Wren.app` | 1 | 2 (measured on universal `x86_64` + `arm64`: one touch per architecture) |
| 2 | `productsign` | 2 | 2 |

The summary before step 1 states these counts, the SHA-256 of the input, of the program and of each sealed
or covered file. A PIN prompt or a blink beyond the counts: do not answer, press Ctrl-C. The hash of the new
package is shown before step 2.

### Once per signing Mac

- The `Developer ID Certification Authority` intermediate (G2) in a keychain. Download `DeveloperIDG2CA.cer`
  from Apple's certificate authority page, check
  `openssl x509 -inform DER -in DeveloperIDG2CA.cer -noout -fingerprint -sha256` against `G2_SHA256` at the
  top of `sign.sh`, then `security add-certificates DeveloperIDG2CA.cer`. The script never adds it.
- Gatekeeper on (`spctl --status` says `assessments enabled`). The script never changes it.
- The Command Line Tools with `notarytool` and `stapler`; a network.

### Owner's run

Set these in the signing account's shell; none has a default, and none is written to a file of this
repository. Placeholders here: `<NAME>`, `<TEAM_ID>`, `<KEY_ID>`, `<ISSUER_ID>`.

```sh
export WREN_SIGN_APP_IDENTITY='Developer ID Application: <NAME> (<TEAM_ID>)'
export WREN_SIGN_INSTALLER_IDENTITY='Developer ID Installer: <NAME> (<TEAM_ID>)'
export WREN_SIGN_TEAM_ID='<TEAM_ID>'
export WREN_NOTARY_KEY='/Volumes/<DRIVE>/AuthKey_<KEY_ID>.p8'
export WREN_NOTARY_KEY_ID='<KEY_ID>'
export WREN_NOTARY_ISSUER='<ISSUER_ID>'
# Recommended: the SHA-256 of each public certificate (from the public certificate files), so that a
# keychain identity with the same name cannot be used by mistake.
export WREN_SIGN_APP_CERT_SHA256='<64 hex digits>'
export WREN_SIGN_INSTALLER_CERT_SHA256='<64 hex digits>'
```

1. Build account, token not plugged in: `build.sh` from the signed release tag. Fetch CI's
   `programs-SHA256SUMS.txt` for the same commit. `build.sh` is not yet the offline, throwaway rebuild of
   design 8.3 (`cargo fetch --locked`, then `--offline` with no network). Until it is, the comparison of the
   rebuild with CI is the only part of 8.3 that is checked.
2. Signing account, in the Mac's own Terminal (not over SSH; `ssh -t` for `--plan-only` only): the signing
   account uses its own checkout of the release tag, never the build account's tree. Run
   `<signing checkout>/packaging/macos/sign.sh developer-id --pkg <build account's output>/wren-V.unsigned.pkg
   --version V --ci-sums <CI list> --plan-only` and read the summary. The script refuses when its checkout or
   its helper files are not owned by the current user or are writable by group or others, when `--pkg` lies
   under its checkout, when `--ci-sums` is a file of the package folder, and when the program differs from
   CI's list or from the build's own `programs-SHA256SUMS.txt`.
3. Plug in ONE token (both tokens carry the same names, so two make the name ambiguous) and the key drive.
   Run the same command without `--plan-only`. Check the hashes; type `yes`; PIN once; touch twice. At the
   second summary type `yes`; PIN twice; touch twice. Remove the token when told.
4. Wait for notarisation (minutes), stapling and the checks. Eject the key drive.
5. Publish `SHA256SUMS` and `unsigned-SHA256SUMS.txt` with the release (design 8.3).

`--plan-only` runs every local check and an ad-hoc rehearsal of the whole path (which finds structural
errors before any PIN or touch), prints the summary and exits 0. It makes no notary call and uses no token.

### Environment

| Variable | Used by | Meaning |
|---|---|---|
| `WREN_SIGN_OUT` | adhoc, developer-id | Output folder; empty or missing. Default `dist/macos-signed` in the checkout. `notarize` writes into the folder of `--pkg`. |
| `WREN_SIGN_APP_IDENTITY`, `WREN_SIGN_INSTALLER_IDENTITY` | developer-id | The exact identity names (the default), each ending in `(<TEAM_ID>)`; or 40 hex digits (a SHA-1: not proved). |
| `WREN_SIGN_TEAM_ID` | developer-id, notarize, verify | Ten capitals or digits; checked against the signatures. |
| `WREN_SIGN_APP_CERT_SHA256`, `WREN_SIGN_INSTALLER_CERT_SHA256` | optional | 64 hex digits; the certificate used must have this SHA-256. |
| `WREN_NOTARY_KEY` | developer-id, notarize | Path of the `.p8`. Never opened, copied, hashed or printed; used only as `--key`. Must not lie under the checkout or the output folder. |
| `WREN_NOTARY_KEY_ID`, `WREN_NOTARY_ISSUER` | developer-id, notarize | Key ID (ten or more capitals or digits), issuer ID (a UUID). Printed as "set". |
| `WREN_NOTARY_TIMEOUT` | developer-id, notarize | Default `2h`. |

Identities are not looked up with `security find-identity` (it lists no token identities); `codesign` and
`productsign` find them themselves.

### Outputs

In `WREN_SIGN_OUT`: `wren-<version>.pkg` (signed, notarised, stapled; ad-hoc: `.adhoc.pkg`), `SHA256SUMS`
(of that file), `unsigned-SHA256SUMS.txt`, `programs-SHA256SUMS.txt` (the CI list), `signed-programs-SHA256SUMS.txt`
(the signed universal program), `sign-record.txt` and `notary-submission.json`, `notary-info.json`,
`notary-log.json`. `sign-record.txt` and the `notary-*.json` files name the identities and the submission:
keep them, do not publish them. Nothing is written to the output folder before the package is signed.
The last line is `SIGNED AND NOTARISED: wren-<version>.pkg` or `AD-HOC: not a release (design 8.1)`.

### Exit codes and errors

0 done; 1 a tool or check failed after signing started; 2 the answer was not `yes`; 64 usage, bad input or a
failed precondition (nothing was signed). Each failure prints the tool's own text and one plain line:

| Seen | Meaning |
|---|---|
| `no identity found` | One token plugged in? The name exact (the subject of the token's public certificate)? A SHA-1 is not proved; use the name. |
| `ambiguous` | Plug in only one token. |
| `errSecInternalComponent` with `unable to build chain to self-signed root` | The G2 intermediate is missing from the keychains. |
| `errSecInternalComponent` alone | Most often a touch was not given in time (smart-card error 6982), or the PIN prompt was cancelled. Run the same command again. |
| `errSecInteractionNotAllowed` | The PIN dialog could not be shown; use Terminal at the Mac, not SSH. |
| `errSecUserCanceled`, `errSecAuthFailed` | PIN cancelled or wrong; after several wrong PINs the token locks. |
| `CSSMERR_TP_CERT_EXPIRED` | The certificate has expired. |
| timestamp service not available | No network to Apple. |
| status `Invalid` or `Rejected` | The whole `notary-log.json` is printed (its issues are in it); the package is kept as `.not-notarised.pkg`. |
| stapling fails | The ticket may not be published yet; wait, then `notarize --submission-id`. |

### Recovery

- A missed touch: run the same command again. The input is never changed and nothing was written to the
  output folder.
- A notary timeout, a lost network, or a status `In Progress`: `sign.sh notarize --pkg <out>/wren-V.not-notarised.pkg --version V --submission-id <ID>`
  (the failure message prints this line). It needs no token, and it works with the default output folder
  inside the checkout (only the input of `developer-id` may not lie there). It checks the package signature (Installer identity, timestamp, team, pinned
  certificate), checks that the log's hash is this file's, and staples only after `Accepted`.

### Ad-hoc mode (CI and tests)

`sign.sh adhoc` is the same path with the identity `-`: no token, no notarisation, no package signature.
The result is `wren-<version>.adhoc.pkg`, and it is **not a release**. CI uses it to run the content tests
on a signed package (`run-tests.sh content --signature adhoc --pkg-unsigned ...`). `test/sign-tests.sh`
runs `sign.sh` against stubs of the signing and notary tools, with fake identities and an empty fake key
file, to test the summary, the call order, the options of each call and the failure cases.

## Not done yet (build step 11)

- Every file of the input except the program and `Wren.icns` is rebuilt from the signing checkout and must be
  byte-equal; the Distribution file comes from the checkout's template. The icon needs `rustc` to rebuild, so
  its hash is only shown in summary 1: CI should record it and `sign.sh` compare it (design 8.3).
- Done now: `sign.sh` signs the app and the package, notarises, staples and checks; the content test has
  `--signature` and `--pkg-unsigned`; `test/sign-tests.sh` runs it against stubs; CI signs ad-hoc; and
  the first live Developer ID hardware-token + Apple notarisation run passed on macOS 27.2.1
  (`notarytool 1.1.4`): universal `codesign` took 1 PIN / 2 touches, `productsign` took 2 PINs / 2
  touches, four-field `CFBundleVersion` (`0.1.0.1`) was accepted (`statusCode 0`), `pkgutil --check-signature`
  printed `Notarization: trusted by the Apple notary service`, `spctl --assess` accepted both the `.pkg`
  and extracted `Wren.app` (`source=Notarized Developer ID`), and `run-tests.sh content --signature developer-id`
  passed 253/253 checks.
- The keychain access group entitlement (`<TEAM_ID>.com.wrendns.wren`) and the provisioning profile it
  probably needs (design 6) are not in the bundle yet; the file list and the signing call change with them.
- The release-tag check (a run only from a tag signed by the owner's tag key), the separation of the build,
  signing and notarisation accounts, and the notary key held in memory instead of a file (design 8.3, 8.6).

## Uninstall

```sh
sudo /Applications/Wren.app/Contents/Resources/uninstall
```

Never `sudo -E`: the environment of the caller is not kept. Use `--dry-run` first to see the actions.
