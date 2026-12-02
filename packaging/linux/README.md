# Linux packages of the wren program

Design sections 7.3, 8.3 and 12 step 9. The packages are a deb for Ubuntu and an rpm for Fedora.
They are **unsigned**: signing is step 11 and belongs to the owner. Nothing here reads, creates or
asks for a key.

## Contents

Both packages install exactly these files (`test/expected-files.txt`), all owned by root:

| Path | Mode |
|---|---|
| `/usr/bin/wren` | 0755 |
| `/usr/share/applications/wren.desktop` | 0644 |
| `/etc/xdg/autostart/wren.desktop` | 0644 |
| `/usr/share/icons/hicolor/<N>x<N>/apps/wren.png`, N = 16, 22, 24, 32, 48, 64, 128, 256 | 0644 |
| `/usr/share/doc/wren/copyright` (the repository licence) | 0644 |

There is no service, no setuid file and no network use. The only script is the pre-removal step
(`payload/pre-removal.sh`): on a real removal it sends SIGTERM to every process whose program,
read from `/proc/<pid>/exe`, is `/usr/bin/wren`. An upgrade runs nothing. The signal goes only to
processes in the script's own mount namespace: a process in a container or a sandbox has a
`/usr/bin/wren` of its own, which reads the same from outside and may be any file.

## Build

```sh
WREN_PKG_MAINTAINER='<the Maintainer value the owner gives>' packaging/linux/build.sh <version>
```

- `<version>` and `WREN_PKG_MAINTAINER` have no default. The version policy and the maintainer
  value are the owner's.
- The maintainer value is one line with no control character and no percent sign: it goes into the
  deb control file and the rpm spec, where a new line is a field and a percent sign starts a macro.
  The build refuses any other value.
- The output is `dist/linux/<version>/wren_<version>_amd64.unsigned.deb`,
  `dist/linux/<version>/wren-<version>-1.x86_64.unsigned.rpm` and `SHA256SUMS`. `dist/` is not in git.
- Each step runs in a container from an image that `images.env` pins by digest: `rust:1.99.0-slim-bookworm`
  (the program, glibc 2.36, older than the current Ubuntu LTS's 2.39, so it runs there),
  `ubuntu:24.04` (deb), `fedora:45` (rpm). The build and the tests refuse (exit 64) any image
  value that does not end in `@sha256:` and 64 hex digits. To update a digest, run
  `docker buildx imagetools inspect <tag> --format '{{.Manifest.Digest}}'` and commit the new
  value by hand. The deb and rpm tools come from the distributions' current repositories at build
  time, so the digest does not pin them. The build logs their versions.
- The program is built by `packaging/repro/build-programs.sh linux-x86_64`, the script every
  system uses (design 8.3). The repository is mounted read only at `/wren-src`. The script remaps
  the source, cargo home, rustup home and target paths out of the program. The release
  profile in Cargo.toml strips it. The script scans the program for paths of the build machine
  and writes `work/wren`, `work/SHA256SUMS` and `work/build-info.txt`.
- Each package is scanned for paths of the build machine before the build ends: the deb is
  unpacked with `dpkg-deb -R`, the rpm with `rpm2archive`, and the rpm header fields are checked
  too. A hit fails the build. `build.sh` gives the containers the list of paths (the checkout, the
  output folder and the home folder) as a temporary file.
- `<output>/<version>/SHA256SUMS` lists the hashes of the two packages.
- `SOURCE_DATE_EPOCH` is the commit time of HEAD. Set `WREN_PKG_SKIP_BUILD=1` to reuse the program
  in `dist/linux/work`.

### Settings for the reproducibility test

- `WREN_PKG_TARGET_VOLUME` (default `wren-pkg-target`): the Docker volume of cargo's target folder.
- `WREN_PKG_INNER_TARGET` (default `/wren-target`): where that volume is mounted in the container.
- `WREN_PKG_INNER_CARGO_HOME` (default `/usr/local/cargo`): `CARGO_HOME` in the container. The
  registry volume is mounted at `<it>/registry`.

A second build with other values must give the same program, deb and rpm. An inner path must be
absolute, hold no quote, equals sign or space, and differ from `/wren-src`; the build refuses any
other value. Pick names that are not a prefix of another path: `/src` would match the remapped
`/cargo/registry/src/...`. The CI workflow `reproducible.yml` runs two such builds and compares
them with `packaging/repro/compare.sh linux-x86_64`.

## Test

```sh
WREN_PKG_MAINTAINER='<value>' packaging/linux/test/run-tests.sh
```

It builds two versions, builds the lower one a second time from the same program and compares
the bytes (the packaging repeats; the compile is compared by `reproducible.yml`), then runs
`test/in-ubuntu.sh` and `test/in-fedora.sh` in the containers. The reports are in
`dist/linux/reports/`. The tests use `apt-get`, `dnf` and `rpm` with the packages as local files;
the rpm tests pass `--nogpgcheck` because the packages are unsigned.

## Readings and limits

- The program needs `libgcc_s.so.1` as well as libc (Rust links it for unwinding), so the deb
  depends on `libgcc-s1` and the rpm gets the matching requirement from its ELF data.
- Both packages depend on or require `hicolor-icon-theme`, which owns the icon directories.
- The deb `Depends` line names the oldest glibc the program uses (from its `GLIBC_` symbols).
- The packages carry no `postinst` and no icon cache update; GTK finds the PNG files through the
  hicolor theme's index.
- `/etc/xdg/autostart/wren.desktop` is not a conffile. A conffile survives a removal, which would
  leave an autostart entry for a program that is gone.
- On an image with `tsflags=nodocs` (the Fedora container image has it), rpm leaves out
  `/usr/share/doc/wren/copyright`, because rpm treats files under `/usr/share/doc` as documentation.
  The rpm tests install docs as a desktop does. Whether the licence should move to
  `%license` (`/usr/share/licenses/wren/`) is a decision for the lead.
- Lintian and rpmlint messages that remain are listed in the report of a run (`dist/linux/reports`).

The tests also run the pre-removal script with every argument that is not a real removal (dpkg's
`upgrade`, `failed-upgrade`, `deconfigure`; rpm's `1`) with one tray started by root and one by an
ordinary user, and check that an upgrade puts back an autostart entry that an administrator edited
or deleted. The containers get `--cap-add=SYS_PTRACE`: the script reads `/proc/<pid>/exe` of other
users' processes, which root on a real computer may do and root in a default container may not.

One test starts a process in a mount namespace of its own, where `/usr/bin/wren` is another file,
and checks that a removal does not signal it. For that the containers also get
`--cap-add=SYS_ADMIN` and `--security-opt apparmor=unconfined`. Another test checks that the build
refuses a maintainer value with a new line or a percent sign.

The rpm marks `/usr/share/doc/wren/copyright` as `%license`, so a system that installs with
`tsflags=nodocs` (the Fedora container image does) still gets the file at the path of design 7.3.
