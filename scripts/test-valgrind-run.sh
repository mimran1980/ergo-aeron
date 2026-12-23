#!/usr/bin/env bash
# Regression test for valgrind-run.sh: a failing test binary, Valgrind errors and a missing
# ERROR SUMMARY must each fail the run, and a clean run must pass. It fakes cargo, timeout and
# valgrind, so it needs only bash and jq.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/bin"
for tool in java javac; do
  cat > "$work/bin/$tool" <<'EOF'
#!/bin/bash
[[ $0 != */${MISSING_TOOL:-none} ]]
EOF
  chmod +x "$work/bin/$tool"
done

# Simulate Cargo's executable inventory.
cat >"$work/bin/cargo" <<EOF
#!/usr/bin/env bash
for name in \${FAKE_TARGETS:-ergo_aeron ergo_aeron_sys smoke}; do
  printf '{"reason":"compiler-artifact","profile":{"test":true},"executable":"$work/%s-0123"}\n' "\$name"
done
EOF

# The test binary exits with the code the case asks for.
cat >"$work/fake_test-0123" <<'EOF'
#!/usr/bin/env bash
exit "${FAKE_TEST_EXIT:-0}"
EOF

# timeout --kill-after=N DURATION command...
cat >"$work/bin/timeout" <<'EOF'
#!/usr/bin/env bash
shift 2
exec "$@"
EOF

# Like valgrind with --error-exitcode=1: exit 1 when it reports errors, else the program's code.
# FAKE_VG_ERRORS is the count printed in the summary (as Valgrind prints it, with thousands
# separators); FAKE_VG_NO_SUMMARY=1 prints none.
cat >"$work/bin/valgrind" <<'EOF'
#!/usr/bin/env bash
for arg in "$@"; do
  case "$arg" in
    -*) ;;
    *) bin=$arg; break ;;
  esac
done
status=0
"$bin" || status=$?
errors=${FAKE_VG_ERRORS:-0}
if [[ "${FAKE_VG_NO_SUMMARY:-0}" != 1 ]]; then
  echo "==1== ERROR SUMMARY: $errors errors from 1 contexts (suppressed: 4 from 2)"
fi
if [[ " $* " == *" --error-exitcode=1 "* && ${errors//,/} != 0 ]]; then exit 1; fi
exit "$status"
EOF
chmod +x "$work/bin/cargo" "$work/fake_test-0123" "$work/bin/timeout" "$work/bin/valgrind"
for name in ergo_aeron ergo_aeron_sys smoke; do ln -s fake_test-0123 "$work/$name-0123"; done

failures=0
# expect <pass|fail> <name> [VAR=value ...]
expect() {
  local want=$1 name=$2 status=0
  shift 2
  env PATH="$work/bin:$PATH" CARGO="$work/bin/cargo" VALGRIND_SUPP=/dev/null "$@" \
    bash "$here/valgrind-run.sh" >"$work/out.log" 2>&1 || status=$?
  if [[ "$want" == pass && "$status" -ne 0 ]] || [[ "$want" == fail && "$status" -eq 0 ]]; then
    echo "FAIL: $name: wanted $want, exit status $status" >&2
    sed 's/^/    /' "$work/out.log" >&2
    failures=$((failures + 1))
  else
    echo "ok: $name"
  fi
}

expect pass "clean run"
expect fail "missing Java" MISSING_TOOL=java
expect fail "missing Java compiler" MISSING_TOOL=javac
expect fail "only generators" FAKE_TARGETS=ergo_aeron_regen
expect fail "missing native library" FAKE_TARGETS="ergo_aeron_sys smoke"
expect fail "missing smoke tests" FAKE_TARGETS="ergo_aeron ergo_aeron_sys"
expect fail "test binary exits 101, Valgrind clean" FAKE_TEST_EXIT=101
expect fail "Valgrind reports errors" FAKE_VG_ERRORS=3
expect fail "Valgrind reports errors above 999" FAKE_VG_ERRORS=1,024
expect fail "no ERROR SUMMARY" FAKE_VG_NO_SUMMARY=1
expect pass "generate suppressions" VALGRIND_GEN_SUPPRESSIONS=1 FAKE_VG_ERRORS=3
expect fail "failed test while generating suppressions" VALGRIND_GEN_SUPPRESSIONS=1 FAKE_TEST_EXIT=101
expect fail "missing summary while generating suppressions" VALGRIND_GEN_SUPPRESSIONS=1 FAKE_VG_NO_SUMMARY=1

if bash "$here/test-timings.sh" /dev/null; then
  echo "FAIL: accepted an empty timing log" >&2
  exit 1
fi
printf '    Running tests/foo\ntest result: ok. 1 passed; finished in 1.25s\n' > "$work/timing"
bash "$here/test-timings.sh" "$work/timing" | grep -F "1.25 | \`Running tests/foo\`"
[[ "$failures" -eq 0 ]] || exit 1
echo "valgrind-run.sh: all cases passed"
