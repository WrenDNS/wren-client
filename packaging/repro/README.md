<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
# Reproducible builds of the wren programs

Design sections 8.3 and 8.4 and 12 step 10. Two builds of the same source, on two machines
with different folder names, must give the same program bytes. This folder holds the scripts
that make that true and the scripts that check it.

Nothing here signs, publishes or releases anything. A program built here is **unsigned** and is
not a release.

## Files

| File | What it does |
|---|---|
| `build-programs.sh` | The only way a release program is built. Writes the programs, `SHA256SUMS` and `build-info.txt`. |
| `scan-paths.sh` | Fails when a built file holds a path of the build machine. |
| `lib.sh` | Shared helpers: `hash_of` and `sums_write`. |
| `toolchain-windows.ps1` | Prints the Visual Studio, linker and Windows SDK versions for `build-info.txt`. |
| `make-sbom.sh` | Writes the CycloneDX SBOM files (design 8.4). |
| `compare.sh` | Compares two build folders and explains a difference. |
| `rebuild-verify.sh` | Independent offline rebuild from an owner-signed release tag, verified against a pinned OpenPGP (40-hex) or SSH (`SHA256:...`) key fingerprint and CI's `SHA256SUMS` (design 8.3 and 8.6). |
| `test/run-tests.sh` | Runs every `test/test-*.sh`. |

## The sets

`build-programs.sh <set> <out-dir>` knows four sets.

| Set | Targets | Files in `<out-dir>` |
|---|---|---|
| `linux-x86_64` | `x86_64-unknown-linux-gnu` | `wren` |
| `windows-x86_64` | `x86_64-pc-windows-msvc` | `wren.exe`, `wren_msi_ca.dll` |
| `macos-universal` | `aarch64-apple-darwin`, `x86_64-apple-darwin` | `wren`, `thin/aarch64/wren`, `thin/x86_64/wren` |
| `windows-gnu-test` | `x86_64-pc-windows-gnu` | `wren.exe` |

`windows-gnu-test` is a local test for a Windows machine that has no Visual Studio. It is never
a release.

Every set also writes `SHA256SUMS` (two spaces between hash and name, sorted, the same text on
every system) and `build-info.txt` (the tools and settings of the run).

**The package set is the reference.** Cargo unifies the features of all packages in one run, so
`wren` built together with `wren-msi-ca` can differ from `wren` built alone. Only the program
that the script builds with its own package set counts. A program built by hand with another
`cargo build` command is not comparable.

## What the script does

1. It goes to the repository root and refuses to run (exit 64, with the offender's name) when:
   - the set is unknown, or `<out-dir>` exists and is not empty;
   - an environment variable could change the bytes: `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`,
     `RUSTC`, `RUSTUP_TOOLCHAIN`, `RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER`, `RUSTC_BOOTSTRAP`,
     `CARGO_PROFILE_*`, `CARGO_UNSTABLE_*`, `CARGO_BUILD_*` (except `CARGO_BUILD_JOBS`) and
     `CARGO_TARGET_<triple>_(RUSTFLAGS|LINKER|RUNNER|AR)`;
   - a cargo config file exists in the cargo home, or in any parent folder of the checkout.
     Cargo merges every config file it finds. Only `.cargo/config.toml` in the repository may
     exist;
   - the checkout, cargo home, rustup home or target folder path holds `'` or `=`.
2. It writes a flags file to a temporary folder (never into the tree) and passes it to
   `cargo build --release --locked --target <triple> --config <file>`.
3. It copies the programs to `<out-dir>`, scans them for build-machine paths, writes
   `SHA256SUMS` and then `build-info.txt`.

No option skips a check or the path scan. There must never be one.

The flags file holds:

- `--remap-path-prefix` for the rustup home, the cargo home, the checkout and the target folder,
  each in both path spellings. The shortest path comes first and the longest last, because the
  last matching remap wins. A cargo home inside the checkout then maps correctly. Remaps are
  case-sensitive. A path left behind by a case mismatch fails the scan, loudly.
- `/Brepro` for Windows MSVC links, so the linker writes no time stamp.
- `-Wl,-S` for Apple targets. Apple's linker otherwise makes the program's UUID depend on the
  length of the target folder's path.

`SOURCE_DATE_EPOCH` is the time of the last commit unless you set it. `CARGO_INCREMENTAL` is 0.
The macOS set also sets `MACOSX_DEPLOYMENT_TARGET=13.0` and `ZERO_AR_DATE=1`.
`.cargo/config.toml` keeps the `crt-static` setting for MSVC; cargo merges the two.

To see the flags without building, run `build-programs.sh --print-config <set>`. It runs the
refusals, prints the flags file, then `# needles` and the list of paths the scan looks for. It
builds nothing and writes nothing to an out-dir.

## Local commands

Use placeholders for your own folders. The two clones must be at paths of different length,
and the target folders must differ in length too.

```sh
# Run the tests of these scripts.
sh packaging/repro/test/run-tests.sh

# Two builds of the local test set, with target folders of different length.
# Keep the same CARGO_HOME for both builds: GNU ld orders the imports by the import-library
# path, which lies in the cargo home.
CARGO_TARGET_DIR=<target-a> sh <clone-a>/packaging/repro/build-programs.sh windows-gnu-test <out-a>
CARGO_TARGET_DIR=<target-b-longer> sh <clone-b>/packaging/repro/build-programs.sh windows-gnu-test <out-b>
cmp <out-a>/SHA256SUMS <out-b>/SHA256SUMS && echo equal

# Two Linux builds with two volumes and two sets of inner paths, then the compare.
WREN_PKG_MAINTAINER='Wren test build <noreply@example.invalid>' \nWREN_PKG_TARGET_VOLUME=<volume-a> WREN_PKG_OUT=<out-a> bash <clone-a>/packaging/linux/build.sh 0.0.0
WREN_PKG_MAINTAINER='Wren test build <noreply@example.invalid>' \nWREN_PKG_TARGET_VOLUME=<volume-b> WREN_PKG_OUT=<out-b> WREN_PKG_INNER_TARGET=/other-target \
  WREN_PKG_INNER_CARGO_HOME=/other-cargo bash <clone-b>/packaging/linux/build.sh 0.0.0
sh packaging/repro/compare.sh linux-x86_64 <out-a> <out-b>
```

On Windows, run the script from Git Bash. Put `$HOME/.cargo/bin` on `PATH` first. On a second
Mac, build in a folder you can delete, and build one set at a time.

`build-info.txt` and the script's log hold paths of your machine. Keep them out of commits,
issues and pull requests.

## What CI compares

The workflow `reproducible.yml` builds each set twice, on two runners whose target folder and
cargo home differ (on Windows and macOS the checkout path differs too). `compare.sh` then
checks, against a fixed list of expected files per set, that:

- no expected file is missing and no unexpected file exists;
- every `SHA256SUMS` line is well formed and matches the file;
- every file is byte-equal between the two builds (`build-info.txt` and `runner.txt` differ by
  design and are only shown);
- the remap lines of the two `build-info.txt` files differ, so variant b really changed a path.

The compare job scans the downloaded files again with a fresh checkout. The MSI is not compared
(its product code and summary times differ by design). The programs inside it are.

## Offline use and independent tag rebuild (build step 11)

A rebuild outside CI runs as the separate build account (no signing credentials in the environment,
no hardware token inserted). `rebuild-verify.sh` automates the flow for both SSH (FIDO2
`ed25519-sk`/`ecdsa-sk`) and OpenPGP signed release tags:

```sh
# SSH-signed tag (auto-detected from SHA256:... fingerprint, or pass --key-format ssh)
sh packaging/repro/rebuild-verify.sh \
  --repo <git-repo-url-or-local-mirror> \
  --tag v0.1.0 \
  --key-file <owner-tag-key.pub> \
  --fingerprint SHA256:<43-base64-chars> \
  --set windows-x86_64 \
  --ci-sums <ci-programs-SHA256SUMS.txt> \
  --out <throwaway-output-dir>

# OpenPGP-signed tag (auto-detected from 40-hex primary fingerprint, or pass --key-format openpgp)
sh packaging/repro/rebuild-verify.sh \
  --repo <git-repo-url-or-local-mirror> \
  --tag v0.1.0 \
  --key-file <owner-tag-key.asc> \
  --fingerprint <40-hex-primary-fingerprint> \
  --set windows-x86_64 \
  --ci-sums <ci-programs-SHA256SUMS.txt> \
  --out <throwaway-output-dir>
```

The script refuses to start if any signing or cloud credential variable is set, verifies the signed
annotated tag in an isolated temporary keyring (OpenPGP `GNUPGHOME` or SSH `allowed_signers`)
against the exact pinned fingerprint, fetches locked dependencies (`cargo fetch --locked`, or skips
fetch with `--skip-fetch` when `CARGO_HOME` is pre-populated), builds offline
(`CARGO_NET_OFFLINE=true`) via `build-programs.sh`, and writes outputs to `--out` only if every
program hash equals CI's `--ci-sums` byte for byte. Use `--plan-only` to verify the tag signature
and CI hashes without fetching or building.

Install the target and the components named in `rust-toolchain.toml` (`rustfmt` and `clippy`)
before going offline so `rustup` does not try to fetch them.

## If the Windows MSVC bytes differ

The first CI run decides. Read the `cmp` offsets that `compare.sh` prints, then take the first
fallback that fits. Each one is a reviewed commit.

1. The debug directory differs: use the commented line in the flags file,
   `-C link-arg=/Brepro -C link-arg=/DEBUG:NONE`. Then update design 8.3 and V32.
2. The cargo home still changes the bytes: add `--cfg windows_raw_dylib`, so the import library
   path leaves the link.
3. Both fail: fix the target folder and the cargo home to the same absolute paths in CI and in
   step 11 (for example `C:\wren\t` and `C:\wren\cargo`). Variant b then differs only in the
   checkout path. This needs the owner's decision.

Do not write a tool that rewrites the program file to hide a difference.

## What is left for step 11

- The owner-signed tag.
- The rebuild outside CI, as a separate account, in a throwaway folder or virtual machine,
  compared with CI's `SHA256SUMS` before anyone signs.
- Signing, notarisation, `SHA256SUMS` of the signed files, and any publishing.
- A reproducible MSI, ARM64 and aarch64 builds, the macOS package.
- Pinning on the rebuild machines: the image digests, the Visual Studio toolset and Windows SDK
  from CI's `build-info.txt`, the Xcode version and its SDK, and any fixed paths from
  fallback 3.
