#!/usr/bin/env bash
# Test for crash-logs.sh. collect: a core dump comes out compressed with a backtrace, the driver and
# archive state files come out (also from ergo-aeron-* in the temp directory), and the term buffers beside
# them do not. enable: whatever fails, it warns and returns 0. It fakes gdb, sudo, uname, systemctl and
# sysctl, so it needs only bash and tar.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

mkdir -p "$work/bin" "$work/cores" "$work/shm/aeron-ci" "$work/tree/ergo-aeron/target/aeron/7/archive" "$work/tree/ergo-aeron/target/debug"
printf '#!/usr/bin/env bash\necho "backtrace of $*"\n' > "$work/bin/gdb"
chmod +x "$work/bin/gdb"
printf 'core bytes' > "$work/cores/core_edge_cases.4242"
printf 'core bytes' > "$work/cores/core_client::tests::.77"
printf 'cnc' > "$work/shm/aeron-ci/cnc.dat"
printf 'term buffer' > "$work/shm/aeron-ci/dat0.bin"
printf 'catalog' > "$work/tree/ergo-aeron/target/aeron/7/archive/archive.catalog"
printf 'mark' > "$work/tree/ergo-aeron/target/aeron/7/archive/archive-mark.dat"
printf 'loss' > "$work/tree/ergo-aeron/target/aeron/7/loss-report.dat"
printf 'jvm' > "$work/tree/ergo-aeron/hs_err_pid99.log"
printf 'not wanted' > "$work/tree/ergo-aeron/target/debug/libx.rlib"
# The temp directory of the tests: a driver directory of theirs is named ergo-aeron-*, other names are not theirs
mkdir -p "$work/tmp/ergo-aeron-lifecycle-1-2" "$work/tmp/unrelated" "$work/cwd"
printf 'cnc' > "$work/tmp/ergo-aeron-lifecycle-1-2/cnc.dat"
printf 'loss' > "$work/tmp/unrelated/loss-report.dat"

env PATH="$work/bin:$PATH" CRASH_LOGS_CORE_DIR="$work/cores" CRASH_LOGS_SEARCH="$work/shm $work/tree" \
    bash "$here/crash-logs.sh" collect "$work/out" > "$work/collect.log"

failures=0
# present <relative name pattern>: exactly one file under out matches
present() {
  local found
  found=$(find "$work/out" -type f -name "$1" | wc -l)
  [ "$found" -eq 1 ] || { echo "FAIL: expected one $1 in the output, found $found"; failures=$((failures + 1)); }
}
absent() {
  local found
  found=$(find "$work/out" -type f -name "$1" | wc -l)
  [ "$found" -eq 0 ] || { echo "FAIL: $1 must not be collected"; failures=$((failures + 1)); }
}
for name in cnc.dat archive.catalog archive-mark.dat loss-report.dat 'hs_err_pid99.log' \
    core_edge_cases.4242.gz core_edge_cases.4242.backtrace.txt \
    core_client__tests__.77.gz core_client__tests__.77.backtrace.txt; do
  present "$name"
done
absent dat0.bin
absent libx.rlib

[ "$(gzip -dc "$work/out/core_edge_cases.4242.gz")" = "core bytes" ] || { echo "FAIL: the core does not round-trip"; failures=$((failures + 1)); }
grep -q "backtrace of --batch .*--core $work/cores/core_edge_cases.4242" "$work/out/core_edge_cases.4242.backtrace.txt" ||
  { echo "FAIL: gdb was not asked for the core's backtrace"; failures=$((failures + 1)); }

# Nothing to collect is not an error: the upload step runs after every failure, crash or not.
env PATH="$work/bin:$PATH" CRASH_LOGS_CORE_DIR="$work/none" CRASH_LOGS_SEARCH="$work/none" \
    bash "$here/crash-logs.sh" collect "$work/empty" > /dev/null || { echo "FAIL: an empty collect failed"; failures=$((failures + 1)); }

# Without CRASH_LOGS_SEARCH collect also looks in ergo-aeron-* of the temp directory, and nowhere else in it.
(cd "$work/cwd" && env PATH="$work/bin:$PATH" TMPDIR="$work/tmp" CRASH_LOGS_CORE_DIR="$work/none" \
    bash "$here/crash-logs.sh" collect "$work/out-tmp" > /dev/null 2>&1) || { echo "FAIL: collect with the default search failed"; failures=$((failures + 1)); }
[ "$(find "$work/out-tmp" -type f -path '*/ergo-aeron-lifecycle-1-2/cnc.dat' | wc -l)" -eq 1 ] ||
  { echo "FAIL: the driver state under ergo-aeron-* in the temp directory was not collected"; failures=$((failures + 1)); }
[ "$(find "$work/out-tmp" -type f -path '*/unrelated/*' | wc -l)" -eq 0 ] ||
  { echo "FAIL: a file outside ergo-aeron-* in the temp directory was collected"; failures=$((failures + 1)); }

# enable is best effort. The fakes log what sudo ran; FAKE_SUDO_FAIL and FAKE_SYSCTL_FAIL make them fail.
mkdir "$work/fake"
cat > "$work/fake/uname" <<'EOF'
#!/usr/bin/env bash
echo "${FAKE_UNAME:-Linux}"
EOF
cat > "$work/fake/sudo" <<'EOF'
#!/usr/bin/env bash
[ -z "${FAKE_SUDO_FAIL:-}" ] || exit 1
echo "$*" >> "$FAKE_SUDO_LOG"
exec "$@"
EOF
printf '#!/usr/bin/env bash\nexit 1\n' > "$work/fake/systemctl"
cat > "$work/fake/sysctl" <<'EOF'
#!/usr/bin/env bash
[ -z "${FAKE_SYSCTL_FAIL:-}" ]
EOF
chmod +x "$work/fake"/*
runs=0
# enable_with <VAR=value>...: runs enable on fresh paths (core_dir, sudo_log, enable_log) and fails the test on a non-zero exit
enable_with() {
  runs=$((runs + 1))
  core_dir=$work/coredir$runs sudo_log=$work/sudo$runs.log enable_log=$work/enable$runs.log
  env PATH="$work/fake:$PATH" CRASH_LOGS_CORE_DIR="$core_dir" FAKE_SUDO_LOG="$sudo_log" "$@" \
      bash "$here/crash-logs.sh" enable > "$enable_log" 2>&1 || { echo "FAIL: enable exited non-zero ($*)"; failures=$((failures + 1)); }
}

enable_with
{ [ -d "$core_dir" ] && [ -O "$core_dir" ] && [ -z "$(find "$core_dir" -maxdepth 0 -perm -o+w)" ]; } ||
  { echo "FAIL: the core directory is not the runner's alone"; failures=$((failures + 1)); }
if grep -q '^::warning::' "$enable_log"; then echo "FAIL: enable warned although everything worked"; failures=$((failures + 1)); fi
enable_with FAKE_SYSCTL_FAIL=1
grep -q '^::warning::' "$enable_log" || { echo "FAIL: no warning when sysctl failed"; failures=$((failures + 1)); }
enable_with FAKE_SUDO_FAIL=1
grep -q '^::warning::' "$enable_log" || { echo "FAIL: no warning when sudo failed"; failures=$((failures + 1)); }
enable_with FAKE_UNAME=Darwin
[ ! -e "$sudo_log" ] || { echo "FAIL: enable ran sudo off Linux"; failures=$((failures + 1)); }

[ "$failures" -eq 0 ] || exit 1
echo "crash-logs.sh: ok"
