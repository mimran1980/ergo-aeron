#!/usr/bin/env bash
# What a crashed Linux test run leaves behind, for CI to upload as an artifact (Aeron's own CI does the same).
#   crash-logs.sh enable            send core dumps to /var/coredump; run early in the job. Best effort and
#                                   Linux only: it warns and returns 0, never failing a job that is green
#   crash-logs.sh collect <outdir>  gather the cores (compressed, each with a gdb backtrace), the media
#                                   driver and archive state (CnC, loss report, catalog) and JVM crash logs
# Each test step must also run `ulimit -c unlimited` on Linux: a step's limit does not carry to the next step.
# CRASH_LOGS_CORE_DIR and CRASH_LOGS_SEARCH (directories, space separated) move the two places collect
# looks, for scripts/test-crash-logs.sh.
set -euo pipefail

core_dir=${CRASH_LOGS_CORE_DIR:-/var/coredump}

# Best effort: a runner that cannot collect cores must still run the tests, so every failure here is a warning.
enable() {
    if [ "$(uname -s)" != Linux ]; then
        echo "core dumps are collected on Linux only"
        return 0
    fi
    # Ubuntu's apport owns the core pattern and would swallow the dumps. Some images lack it.
    sudo systemctl disable --now apport.service || echo "no apport.service to disable"
    # The kernel writes a core as the crashing process's user, so the runner owns the directory.
    sudo mkdir -p "$core_dir" && sudo chown "$(id -u):$(id -g)" "$core_dir" &&
        sudo sysctl -w kernel.core_pattern="$core_dir/core_%e.%p" ||
        echo "::warning::could not set up core dumps; a crash will leave no core file"
}

# Prints a backtrace of every thread in core $1, or says why there is none.
backtrace() {
    command -v gdb >/dev/null || sudo apt-get install -y gdb >/dev/null || { echo "gdb is not available"; return; }
    # gdb finds the executable from the core's file mappings; the test binary is still in target/
    gdb --batch -ex 'thread apply all bt' --core "$1" 2>&1 || echo "gdb could not read the core"
}

collect() {
    local out=$1 core list name
    mkdir -p "$out"
    shopt -s nullglob
    for core in "$core_dir"/core_*; do
        echo "core dump: $core"
        # A Rust test thread is named like client::tests, and the upload refuses a colon
        name=$(basename "$core")
        name=${name//:/_}
        backtrace "$core" > "$out/$name.backtrace.txt"
        gzip -1 -c "$core" > "$out/$name.gz"
    done
    # Media driver directories: /dev/shm/aeron-<user> by default, target/aeron/... in the archive tests, and
    # ergo-aeron-* in the temp directory, where the other tests put theirs.
    # The term buffers stay out: the CnC file holds the driver's error log and counters, which say what failed.
    local -a roots
    if [ -n "${CRASH_LOGS_SEARCH:-}" ]; then
        read -ra roots <<< "$CRASH_LOGS_SEARCH"
    else
        roots=(/dev/shm "$PWD" "${TMPDIR:-/tmp}"/ergo-aeron-*)
    fi
    list=$(mktemp)
    # find exits non-zero on a directory it cannot read (another user's /dev/shm entry), but still lists the rest
    find "${roots[@]}" -type f \( -name cnc.dat -o -name loss-report.dat \
        -o -name archive-mark.dat -o -name '*.catalog' -o -name 'hs_err_pid*.log' \) -print0 > "$list" || true
    if [ -s "$list" ]; then
        tar -cf - --null -T "$list" | tar -xf - -C "$out"
    fi
    rm -f "$list"
    ls -lR "$out"
}

case "${1:-}" in
    enable) enable ;;
    collect) collect "${2:?usage: crash-logs.sh collect <outdir>}" ;;
    *) echo "usage: crash-logs.sh enable | collect <outdir>" >&2; exit 2 ;;
esac
