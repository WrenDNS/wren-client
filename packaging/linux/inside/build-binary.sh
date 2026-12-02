#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Runs inside the pinned Rust image (see packaging/linux/images.env), started by
# packaging/linux/build.sh. It builds the wren program through the shared script
# packaging/repro/build-programs.sh and draws the icons. The image's glibc (2.36) is older than the
# current Ubuntu LTS (2.39), so the program runs on it (the tests of packaging/linux/test prove
# that on each system).
#
# Environment: SOURCE_DATE_EPOCH, WREN_IMAGE (the image, for the build record), CARGO_HOME and
# CARGO_TARGET_DIR (set by build.sh). Do not set RUSTFLAGS: the shared script refuses it.
# Mounts: /wren-src (the repository, read only), the target folder, /out (the output).
#
# The shared script remaps the source, cargo home, rustup home and target paths out of the
# program, scans it for paths of the build machine and writes /out/wren, SHA256SUMS and
# build-info.txt (design 8.3). The source is at /wren-src, not /src.

set -eu

cd /wren-src

sh /wren-src/packaging/repro/build-programs.sh linux-x86_64 /out

rustc --edition 2024 -O -o /tmp/make-icons /wren-src/packaging/linux/tools/make-icons.rs
/tmp/make-icons /out
echo "built /out/wren and the icons"
