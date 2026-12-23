#!/usr/bin/env bash
# Instrument Rust, its standard library, and the Aeron C libraries together.
set -euo pipefail
export ERGO_AERON_SYS_FROM_SOURCE=1

export CC="${CC:-clang}"
export CXX="${CXX:-clang++}"
export RUSTC_BOOTSTRAP=1
export RUSTFLAGS="${RUSTFLAGS:-} -Zsanitizer=thread"
export ERGO_AERON_SYS_SANITIZE=thread
suppression_file="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/tsan.supp"
# abort_on_error=0: Apple platforms default to abort(), which would hide the exit code checked below
export TSAN_OPTIONS="${TSAN_OPTIONS:+${TSAN_OPTIONS}:}halt_on_error=1:exitcode=66:abort_on_error=0:suppressions=${suppression_file}"
export CARGO_INCREMENTAL=0
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-1}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target/tsan}"
export AERON_DIR="${AERON_DIR:-${TMPDIR:-/tmp}/ergo-aeron-tsan}"
target="$(rustc -vV | sed -n 's/^host: //p')"

tsan=(cargo test -Zbuild-std --target "$target")

# Compile contracts for Send, Sync and Clone. The driver lifecycle runs separately.
"${tsan[@]}" -p ergo-aeron --test media_driver_thread_safety --no-run
bash scripts/require-tests.sh "${tsan[@]}" -p ergo-aeron --lib extensions -- --skip panicking_extension_aborts --test-threads=1
bash scripts/require-tests.sh "${tsan[@]}" -p ergo-aeron --lib an_embedded_driver_stopped_right_after_launch_joins_cleanly -- --test-threads=1
"${tsan[@]}" -p ergo-aeron-sys-links-test --tests -- --test-threads=1
for name in driver_extensions client_thread_safety edge_cases archive_thread_safety lifecycle \
            callback_ownership recording_position soundness_regression; do
    "${tsan[@]}" -p ergo-aeron --test "$name" -- --test-threads=1
done

# A passing suite means little if its native code was not instrumented, or if a
# suppression hid callback races. Require a report for each deliberate defect.
negative_log="$(mktemp)"
trap 'rm -f "$negative_log"' EXIT
for control in native_race_is_detected rust_callback_race_is_detected; do
    if cargo test -Zbuild-std --target "$target" -p ergo-aeron \
        --test tsan_detection -- --ignored --exact "$control" > "$negative_log" 2>&1; then
        cat "$negative_log"
        echo "TSan did not reject $control" >&2
        exit 1
    fi
    case "$control" in
        native_race_is_detected) frame=aeron_driver_context_set_dir_delete_on_shutdown ;;
        rust_callback_race_is_detected) frame=tsan_rust_callback_write ;;
    esac
    if ! grep -q 'WARNING: ThreadSanitizer: data race' "$negative_log" \
        || ! grep -q "$frame" "$negative_log" \
        || ! grep -q 'exit status: 66' "$negative_log"; then
        cat "$negative_log"
        echo "TSan negative control failed without its expected race report: $control" >&2
        exit 1
    fi
    echo "TSan detected the deliberate race: $control"
done
