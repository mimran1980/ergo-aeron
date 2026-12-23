#!/bin/sh
# Builds compat-smoke in release mode with the pinned toolchain and installs it in /usr/local/bin.
set -eu
RUSTUP_TOOLCHAIN=$(cat /etc/rust-channel)
export RUSTUP_TOOLCHAIN
CARGO_TARGET_DIR=/target cargo build --release --manifest-path /work/docker-samples/compat/compat-smoke/Cargo.toml
cp /target/release/compat-smoke /usr/local/bin/compat-smoke
