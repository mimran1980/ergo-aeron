#!/usr/bin/env bash
# Run the test binaries under Memcheck. Wrapping Cargo would check the build instead.
set -euo pipefail
java -version
javac -version
export ERGO_AERON_SYS_FROM_SOURCE=1 ERGO_AERON_VALGRIND=1
export RUSTFLAGS="-C target-cpu=x86-64"
unset CARGO_BUILD_TARGET CARGO_ENCODED_RUSTFLAGS
CARGO=$(command -v "${CARGO:-cargo}")
export CARGO

# A busy agent can starve the thread it waits for under Valgrind.
for agent in CONDUCTOR SENDER RECEIVER SHAREDNETWORK SHARED; do
  export "AERON_${agent}_IDLE_STRATEGY=yield"
done
options=(--tool=memcheck --fair-sched=yes --track-origins=yes --leak-check=full
         --show-leak-kinds=all --num-callers=30 --gen-suppressions=all)
generate=${VALGRIND_GEN_SUPPRESSIONS:-0}
if [[ $generate == 1 ]]; then
  options+=(--track-fds=yes)
else
  # The Rust runtime keeps some allocations reachable until exit.
  options+=(--error-exitcode=1 "--errors-for-leak-kinds=definite,possible" -s
            --suppressions="${VALGRIND_SUPP:-/work/valgrind.supp}")
fi

binaries=$(
  "$CARGO" test --workspace --features ergo-aeron/internals --no-run --message-format=json |
    jq -r 'select(.reason == "compiler-artifact" and .profile.test == true and .executable != null) | .executable'
)
[[ -n $binaries ]] || { echo "No test binaries found" >&2; exit 1; }

log=$(mktemp)
trap 'rm -f "$log"' EXIT
failed=0
client=0
sys=0
smoke=0
timings=()
while IFS= read -r bin; do
  name=${bin##*/}
  case "$name" in
    # The generator tests compare text and call no Aeron C code.
    ergo_aeron_code_gen-*|ergo_aeron_regen-*) continue ;;
    ergo_aeron-*) client=1 ;;
    ergo_aeron_sys-*) sys=1 ;;
    smoke-*) smoke=1 ;;
  esac
  echo "=== Valgrind: $name"
  start=$SECONDS
  status=0
  timeout --kill-after=60 "${VALGRIND_BIN_TIMEOUT:-25m}" valgrind "${options[@]}" \
    "$bin" --test-threads=1 --nocapture </dev/null 2>&1 | tee "$log" || status=$?
  timings+=("$((SECONDS - start)) $name")
  if (( status == 124 || status == 137 )); then
    echo "FAIL: $name timed out after ${VALGRIND_BIN_TIMEOUT:-25m}" >&2
    failed=1
  elif (( status != 0 )); then
    echo "FAIL: $name exited with status $status" >&2
    failed=1
  fi
  # Even a zero exit needs a complete report. Only generation expects unsuppressed errors.
  if ! awk -v generate="$generate" '
    /ERROR SUMMARY: [0-9,]+ errors/ {
      seen = 1
      if (generate != 1 && !/ERROR SUMMARY: 0 errors/) bad = 1
    }
    END { exit (!seen || bad) }
  ' "$log"; then
    echo "FAIL: $name has errors or no Valgrind summary" >&2
    failed=1
  fi
done <<< "$binaries"

echo "Ran ${#timings[@]} binaries under Valgrind"
if (( !client || !sys || !smoke )); then
  echo "Expected ergo_aeron, ergo_aeron_sys and smoke under Valgrind" >&2
  exit 1
fi
echo "=== Seconds per test binary under Valgrind ==="
printf '%s\n' "${timings[@]}" | sort -rn
exit "$failed"
