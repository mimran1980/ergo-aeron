#!/usr/bin/env bash
# Build and run a fresh default consumer on x86_64 Linux with no C build tools on PATH, against the
# staged Binary crate for TARGET (x86_64-unknown-linux-gnu, the default, or x86_64-unknown-linux-musl).
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
target=${1:-x86_64-unknown-linux-gnu}
case $target in
    x86_64-unknown-linux-gnu | x86_64-unknown-linux-musl) ;;
    *) echo "usage: scripts/test-prebuilt.sh [x86_64-unknown-linux-gnu|x86_64-unknown-linux-musl]" >&2; exit 1 ;;
esac
manifest=docker-samples/compat/compat-smoke/Cargo.toml
unset ERGO_AERON_SYS_FROM_SOURCE
rustup target add "$target"
mkdir -p target
work=$(mktemp -d "$PWD/target/consumer.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/bin"
for tool in cargo rustc; do
    ln -s "$(rustup which "$tool")" "$work/bin/$tool"
done
# Rust links through the system cc, so it gets cc by absolute path for linking only, plus ld. The
# host's build scripts link too, and `--target` keeps RUSTFLAGS off them, so each triple gets it
# from its own variable. CC, CXX and CMAKE point at false, so any attempt to compile C fails the build.
linker=$(command -v cc)
ln -s "$(command -v ld)" "$work/bin/ld"
cargo fetch --manifest-path "$manifest" --target "$target"
(
    export PATH="$work/bin" CARGO_TARGET_DIR="$work/build"
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=$linker CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=$linker
    export CC=/bin/false CXX=/bin/false CMAKE=/bin/false
    for tool in cmake cc gcc clang make; do
        if command -v "$tool"; then exit 1; fi
    done
    cargo run --offline --manifest-path "$manifest" --target "$target"
) | tee "$work/result"
grep -Fx "build=prebuilt $target" "$work/result"
grep -F 'ok: 1000 messages' "$work/result"
binary=$work/build/$target/debug/compat-smoke
if [[ $target == *-musl ]]; then
    # A musl binary carries its libc: it must have no dynamic loader.
    readelf -l "$binary" >"$work/headers"
    if grep -F INTERP "$work/headers"; then exit 1; fi
else
    ldd "$binary" >"$work/dependencies"
    if grep libatomic "$work/dependencies"; then exit 1; fi
fi
