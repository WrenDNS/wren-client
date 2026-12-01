#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Runs inside the pinned Rust image (rust:1.99.0-slim-bookworm), started by packaging/linux/build.sh.
# It builds the wren program in release mode and draws its icons. The image's glibc (2.36) is older
# than the current Ubuntu LTS (2.39), so the program runs on it (the tests of packaging/linux/test
# prove that on each system).
#
# Mounts: /src (the repository, read only), /target (cargo's folder), /out (the output).

set -eu

cd /src

# Paths of the build machine are cut from the program (design 8.3): the source, the cargo home and
# the toolchain.
export CARGO_TARGET_DIR=/target
export RUSTFLAGS="--remap-path-prefix=/src=/wren-src --remap-path-prefix=/usr/local/cargo=/cargo --remap-path-prefix=/usr/local/rustup=/rustup"

cargo build -p wren --release --locked
install -m 0755 /target/release/wren /out/wren
# strip = "symbols" (design 8.3): the packages ship the stripped program.
strip --strip-all /out/wren

# A program that still names a build-machine path fails the build (design 8.3).
if grep -a -q -e '/usr/local/cargo' -e '/usr/local/rustup' -e '/wren-src' /out/wren; then
  echo "the program holds a path of the build machine" >&2
  exit 1
fi

rustc --edition 2024 -O -o /tmp/make-icons /src/packaging/linux/tools/make-icons.rs
/tmp/make-icons /out
echo "built /out/wren and the icons"
