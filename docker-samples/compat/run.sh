#!/usr/bin/env bash
# Builds and runs ergo-aeron's compat-smoke in Docker, one image per case, and prints a table.
#
#   run.sh [--list] [case...]      no case runs all of them
#
# A case is <distro>-<mode>, for example alpine-vendored. Needs Bash 4 or later, `timeout`, and
# Docker with BuildKit, the Aeron submodule checked out, and network access for the base images,
# rustup and CMake.
# Logs go to $COMPAT_LOG_DIR (default: a new directory under /tmp).
# COMPAT_RUN_TIMEOUT sets the seconds a container may run before it is killed (default 180).
# Set COMPAT_KEEP_IMAGES=1 to keep the images (default: each image this run built is removed after
# its run; the build cache stays). Images and containers carry a name unique to the run.
# Exit status: 0 when every case passed, 1 when one failed or the run was interrupted, 2 when a
# prerequisite is missing.
set -u
set -o pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
root=$(cd "$here/../.." && pwd)

# distro, base image, package family
distros="rocky8 rockylinux:8 dnf
ubuntu22 ubuntu:22.04 apt
debian12 debian:12 apt
ubuntu24 ubuntu:24.04 apt
alpine alpine:3.25 apk"
modes="vendored libdir"

# prints the base image and package family of distro $1
distro_args() {
    local distro args
    while read -r distro args; do
        [ "$distro" != "$1" ] || { echo "$args" && return; }
    done <<<"$distros"
    return 1
}

all_cases() {
    local distro mode
    while read -r distro _; do
        for mode in $modes; do
            echo "$distro-$mode"
        done
    done <<<"$distros"
}

if [ "${1:-}" = "--list" ]; then
    all_cases
    exit 0
fi

if [ -z "${BASH_VERSINFO:-}" ] || [ "${BASH_VERSINFO[0]}" -lt 4 ]; then
    echo "Bash 4 or later is required (this is ${BASH_VERSION:-not Bash}); on macOS: brew install bash" >&2
    exit 2
fi
if command -v timeout >/dev/null 2>&1; then
    timeout_cmd="timeout"
elif command -v gtimeout >/dev/null 2>&1; then
    timeout_cmd="gtimeout"
else
    echo "'timeout' is required (GNU coreutils; on macOS: brew install coreutils)" >&2
    exit 2
fi
if ! command -v docker >/dev/null 2>&1; then
    echo "docker is required" >&2
    exit 2
fi
if ! docker info >/dev/null 2>&1; then
    echo "the Docker daemon is not reachable ('docker info' failed)" >&2
    exit 2
fi
if [ ! -f "$root/ergo-aeron-src/aeron/CMakeLists.txt" ]; then
    echo "Aeron sources missing: run 'git submodule update --init --recursive' in $root" >&2
    exit 2
fi

cases=("$@")
[ ${#cases[@]} -gt 0 ] || mapfile -t cases < <(all_cases)
[ ${#cases[@]} -gt 0 ] || { echo "no compatibility cases" >&2; exit 1; }

log_dir=${COMPAT_LOG_DIR:-$(mktemp -d /tmp/ergo-aeron-compat.XXXXXX)}
mkdir -p "$log_dir"
echo "logs: $log_dir"
run_timeout=${COMPAT_RUN_TIMEOUT:-180}
run_id="$$-$(date +%s)"

# What this run has made and not yet removed: the cleanup trap removes exactly these.
image=""
container=""
cleanup() {
    [ -z "$container" ] || docker rm -f "$container" >/dev/null 2>&1
    container=""
    if [ -n "$image" ] && [ "${COMPAT_KEEP_IMAGES:-0}" != 1 ]; then
        docker image rm "$image" >/dev/null 2>&1
    fi
    image=""
}
trap cleanup EXIT
trap 'echo "interrupted" >&2; exit 130' INT
trap 'echo "terminated" >&2; exit 143' TERM

# Runs the image in a named container for at most $run_timeout seconds; the container is removed
# afterwards, and killed first when it overran. $1 image, $2 container name; the rest is the command.
run_container() {
    local img=$1 name=$2 status
    shift 2
    container=$name
    # create first, so the container exists before the timeout starts and `rm -f` always finds it
    docker create --name "$name" --shm-size=1g "$@" "$img" >/dev/null || return 1
    "$timeout_cmd" -k 10 "$run_timeout" docker start -a "$name"
    status=$?
    docker rm -f "$name" >/dev/null 2>&1
    container=""
    return "$status"
}

# the libc of an image: `getconf` knows glibc's version, musl's `ldd` prints its own
libc_of() {
    local out name=ergo-aeron-compat-libc-$run_id
    # runs in a subshell, so the trap cannot see the name: the 60 s limit and the rm below cover it
    out=$("$timeout_cmd" -k 10 60 docker run --rm --name "$name" --entrypoint sh "$1" -c \
        'getconf GNU_LIBC_VERSION 2>/dev/null || ldd 2>&1 | sed -n "s/^Version \(.*\)/musl \1/p"') || out=""
    docker rm -f "$name" >/dev/null 2>&1
    echo "${out%%$'\n'*}"
}

rows=()
failed=0
for name in "${cases[@]}"; do
    distro=${name%-*}
    mode=${name##*-}
    if ! args=$(distro_args "$distro") || [[ " $modes " != *" $mode "* ]]; then
        echo "unknown case: $name (see --list)" >&2
        rows+=("$name|?|?|FAIL: unknown case|0")
        failed=1
        continue
    fi
    read -r base family <<<"$args"
    tag=ergo-aeron-compat:$run_id-$name
    expected="source (ERGO_AERON_SYS_FROM_SOURCE)"
    [ "$mode" = libdir ] && expected="lib-dir /aeron-libs"
    echo "== $name: docker build ($base, $mode)"
    start=$SECONDS
    result=PASS
    libc='?'
    if ! docker build -f "$here/Dockerfile" --build-arg "BASE=$base" --build-arg "FAMILY=$family" \
        --build-arg "MODE=$mode" -t "$tag" "$root" >"$log_dir/$name.build.log" 2>&1; then
        result="FAIL: build"
        tail -n 15 "$log_dir/$name.build.log" >&2
    else
        image=$tag
        libc=$(libc_of "$image")
        if ! run_container "$image" "ergo-aeron-compat-$run_id-$name" >"$log_dir/$name.run.log" 2>&1; then
            result="FAIL: run (timeout ${run_timeout}s or non-zero exit)"
            tail -n 15 "$log_dir/$name.run.log" >&2
        elif ! grep -qxF "build=$expected" "$log_dir/$name.run.log"; then
            result="FAIL: built as $(grep -m1 '^build=' "$log_dir/$name.run.log" || echo '?')"
        elif ! grep -q '^ok: 1000 messages' "$log_dir/$name.run.log"; then
            result="FAIL: no ok line"
        fi
        cleanup
    fi
    [ "$result" = PASS ] || failed=1
    rows+=("$name|${libc:-?}|$mode|$result|$((SECONDS - start))")
done

# plain-text table, each column as wide as its widest cell
print_table() {
    local header="case|glibc/musl|build mode|result|seconds"
    local -a widths=(0 0 0 0 0) cells
    local row i
    for row in "$header" "${rows[@]}"; do
        IFS='|' read -r -a cells <<<"$row"
        for i in 0 1 2 3 4; do
            [ "${#cells[i]}" -le "${widths[i]}" ] || widths[i]=${#cells[i]}
        done
    done
    for row in "$header" "${rows[@]}"; do
        IFS='|' read -r -a cells <<<"$row"
        printf '%-*s  %-*s  %-*s  %-*s  %s\n' "${widths[0]}" "${cells[0]}" "${widths[1]}" "${cells[1]}" \
            "${widths[2]}" "${cells[2]}" "${widths[3]}" "${cells[3]}" "${cells[4]}"
    done
}
print_table || failed=1
exit "$failed"
