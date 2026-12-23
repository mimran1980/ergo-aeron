#!/usr/bin/env bash
set -euo pipefail
export CC="${CC:-clang}" CXX="${CXX:-clang++}"
export ERGO_AERON_SYS_SANITIZE=address
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target/asan}"
export UBSAN_OPTIONS="${UBSAN_OPTIONS:+$UBSAN_OPTIONS:}halt_on_error=1:print_stacktrace=1:suppressions=$PWD/scripts/ubsan.supp"
target=$(rustc -vV | sed -n 's/^host: //p')
case "$target" in
    *-apple-darwin)
        runtime="$("$CC" -print-resource-dir)/lib/darwin"
        link="-Clink-arg=$runtime/libclang_rt.asan_osx_dynamic.dylib -Clink-arg=-Wl,-rpath,$runtime"
        ;;
    *)
        link="-Clinker=$CC -Clink-arg=-fsanitize=address"
        if [[ $target == x86_64-* ]]; then link="-Ctarget-cpu=x86-64 $link"; fi
        ;;
esac
export RUSTFLAGS="${RUSTFLAGS:-} $link" RUSTDOCFLAGS="${RUSTDOCFLAGS:-} $link"
test_cmd=(cargo test -p ergo-aeron --features internals --target "$target")
if [[ $target != x86_64-unknown-linux-gnu ]]; then
    ASAN_OPTIONS="detect_leaks=0:${ASAN_OPTIONS:-}" "${test_cmd[@]}" -- --nocapture
    exit
fi

# Cargo includes explicit targets and tests/<name>/main.rs as well as tests/*.rs.
inventory=$(cargo metadata --no-deps --format-version 1 | jq -er '
    [.packages[] | select(.name == "ergo-aeron") | .targets[] | select(.kind == ["test"]) | .name]
    | if length > 0 and length == (unique | length) then .[] else error("empty or duplicate integration targets") end')
leaks=()
other=()
while read -r name; do
    case "$name" in
        edge_cases|client_thread_safety|client_value_apis|sys_bindings) leaks+=(--test "$name") ;;
        *) other+=(--test "$name") ;;
    esac
done <<< "$inventory"
[[ ${#leaks[@]} == 8 && ${#other[@]} -gt 0 ]] || { echo "incomplete ASan inventory" >&2; exit 1; }

export LSAN_OPTIONS="suppressions=$PWD/scripts/lsan.supp:print_suppressions=1"
export ASAN_OPTIONS="symbolize=1:detect_leaks=1"
bash scripts/require-tests.sh "${test_cmd[@]}" --lib -- --nocapture --skip archive:: --skip media_driver::
"${test_cmd[@]}" "${leaks[@]}" -- --nocapture
export ASAN_OPTIONS="symbolize=1:detect_leaks=0"
bash scripts/require-tests.sh "${test_cmd[@]}" --lib -- --nocapture archive:: media_driver::
"${test_cmd[@]}" "${other[@]}" -- --nocapture
"${test_cmd[@]}" --doc -- --nocapture
