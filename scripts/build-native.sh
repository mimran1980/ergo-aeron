#!/usr/bin/env bash
# Run by build-prebuilt.sh in the target's native environment. Leaves the static libraries in
# STAGE/lib and the driver programs, linked against those libraries, in STAGE/bin.
set -euo pipefail
target=$1
stage=$2
mkdir -p "$stage/lib" "$stage/bin"
# Published libraries use the baseline flags, whatever the caller's shell sets.
prefix=$(tr '[:lower:]-' '[:upper:]_' <<<"$target")
for name in C_MARCH SANITIZE C_LTO C_DEBUG LIB_DIR SOURCE_DIR NO_VENDOR; do
    unset "ERGO_AERON_SYS_$name" "${prefix}_ERGO_AERON_SYS_$name"
done
export ERGO_AERON_SYS_FROM_SOURCE=1 ERGO_AERON_SYS_STAGE_DIR="$stage/lib"
export CARGO_TARGET_DIR="$stage/target" RUSTFLAGS=""
repo=$PWD exe=""
if [[ $target == *-windows-msvc ]]; then
    repo=$(cygpath -m "$PWD") exe=.exe
    # MSVC refuses paths over 260 characters, and Aeron's object files are deep in the build folder.
    CARGO_TARGET_DIR=$(cygpath -m "${RUNNER_TEMP:-$stage}")/t
fi
cargo test -p ergo-aeron-sys --features archive,media-driver --target "$target" --test smoke

# The glibc symbol versions a GNU binary needs must not exceed 2.17, whatever a newer host links.
check_glibc_floor() {
    readelf --version-info "$1" | awk '
        /Name: GLIBC_[0-9]/ {
            split($0, fields, "GLIBC_")
            split(fields[2], version, /[. ]/)
            seen = 1
            if (version[1] != 2 || version[2] > 17) { print; newer = 1 }
        }
        END { exit (!seen || newer) }'
}

# The programs link the staged libraries, so they carry the aeronmd object those libraries ship.
(
    export ERGO_AERON_SYS_LIB_DIR="$stage/lib" ERGO_AERON_SYS_SOURCE_DIR="$repo/ergo-aeron-src/aeron"
    cargo build --release -p ergo-aeron-driver --target "$target"
)
for program in aeronmd media_driver aeron-stat; do
    cp "$CARGO_TARGET_DIR/$target/release/$program$exe" "$stage/bin/"
done

case $target in
    *-linux-gnu)
        # The floor applies to the smoke binary linked here, before a newer host links the archives.
        smoke=$(find "$stage/target/$target/debug/deps" -type f -name 'smoke-*' -perm -100)
        check_glibc_floor "$smoke"
        for program in "$stage"/bin/*; do check_glibc_floor "$program"; done
        ldd "$smoke" > "$stage/dependencies"
        if grep libatomic "$stage/dependencies"; then exit 1; fi
        for program in "$stage"/bin/*; do
            if ldd "$program" | grep libatomic; then exit 1; fi
        done
        ;;
    *-apple-darwin)
        for file in "$stage"/lib/*.a "$stage"/bin/*; do
            otool -l "$file" | awk '
                $1 == "minos" { seen = 1; if ($2 != "11.0" && $2 != "11.0.0") { print; wrong = 1 } }
                END { exit (!seen || wrong) }'
        done
        ;;
esac
# Each program must run on the machine that built it.
"$stage/bin/aeronmd$exe" -v
"$stage/bin/media_driver$exe" -v
"$stage/bin/aeron-stat$exe" --help
