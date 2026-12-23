#!/usr/bin/env bash
# On the disposable Linux node, after isolation and mount setup.
set -euo pipefail
trap 'echo "matrix build or measurement failed at line $LINENO: $BASH_COMMAND" >&2' ERR
lab=/srv/x86lab
bin=$lab/bin
res=$lab/results
cd "$lab/ergo-aeron"
here=$PWD/scripts/x86-lab
"$lab/harness/vm.sh" tune
python3 -B "$here/matrix.py" --isolation
export CARGO_BUILD_JOBS=4 ERGO_AERON_SYS_FROM_SOURCE=1 ERGO_AERON_SYS_C_MARCH=native
export CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=false CARGO_PROFILE_RELEASE_LTO=fat
version=$(rustc -vV | awk '/^LLVM version:/ {print $3}')
llvm=${version%%.*}
sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq wget lsb-release software-properties-common gnupg
curl -fsSL https://apt.llvm.org/llvm.sh -o "$lab/llvm.sh"
sudo bash "$lab/llvm.sh" "$llvm"
sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq "lld-$llvm" "llvm-$llvm"
export PATH=/usr/lib/llvm-$llvm/bin:$PATH
export CC=clang-$llvm CXX=clang++-$llvm
"$CC" --version | grep -F "clang version $version "
"ld.lld-$llvm" --version | grep -F "LLD $version "
[[ $(findmnt -n -o FSTYPE -T /dev/shm) == tmpfs ]]
[[ $(findmnt -n -o FSTYPE -T /mnt/huge2m) == hugetlbfs ]]
[[ $(stat -f -c %S /mnt/huge2m) == 2097152 ]]
[[ $(cat /sys/kernel/mm/hugepages/hugepages-2048kB/free_hugepages) -ge 512 ]]

cflags=(--target=x86_64-unknown-linux-gnu -std=gnu11 -Wall -Wextra -Werror -O3 -DNDEBUG
    -funroll-loops -march=native -mno-sgx -fexceptions -fno-omit-frame-pointer -fuse-ld=lld-"$llvm")
normal_flags="-Ctarget-cpu=native -Cforce-frame-pointers=yes -Clinker=$CC -Clink-arg=-fuse-ld=lld-$llvm"
export RUSTFLAGS=$normal_flags
# Raise both limits only in the final cross-language and C LTO links.
inline=-Wl,-mllvm,-inline-threshold=3000,-mllvm,-locally-hot-callsite-threshold=3000
{
    rustc -vV
    "$CC" --version
    "ld.lld-$llvm" --version
    cat ergo-aeron-src/aeron/version.txt
    findmnt -T /dev/shm
    findmnt -T /mnt/huge2m
    grep Huge /proc/meminfo
} >"$res/build.txt"
echo "LLVM $version, $CC, lld-$llvm, $(rustc --version)" >"$res/flags.txt"
for kind in normal cross; do
    export CARGO_TARGET_DIR=$lab/$kind
    release=$CARGO_TARGET_DIR/release
    if [[ $kind == normal ]]; then
        c=c rust=rust
        cargo build --release -p ergo-aeron-driver --features ergo-aeron/archive,ergo-aeron/test-loss --bin media_driver
        cp "$release/media_driver" "$bin/"
        cp Cargo.lock "$res/"
    else
        c=c-lto rust=cross
        export RUSTFLAGS="$RUSTFLAGS -Clinker-plugin-lto"
        cflags+=(-flto "-Wl,--lto-O3" "$inline" "-Wl,--opt-remarks-filename,$lab/$c-ipc.yaml,--opt-remarks-passes,inline")
    fi
    for program in ipc calls; do
        args=(--release --locked -p ergo-aeron --example "matrix_$program")
        if [[ $kind == cross ]]; then
            args+=(-- "-Clink-arg=-Wl,--lto-O3" "-Clink-arg=$inline"
                "-Clink-arg=-Wl,--opt-remarks-filename,$lab/$rust-$program.yaml,--opt-remarks-passes,inline")
        fi
        echo "$rust-$program (fat Rust LTO, release O3, debug assertions off) $RUSTFLAGS cargo rustc ${args[*]}" >>"$res/flags.txt"
        cargo rustc "${args[@]}"
        cp "$release/examples/matrix_$program" "$bin/$rust-$program"
    done
    archive=("$release"/build/ergo-aeron-sys-*/out/build/lib/libaeron_driver_static.a)
    [[ ${#archive[@]} == 1 ]]
    sha256sum "${archive[0]}" >>"$res/build.txt"
    flags=("$release"/build/ergo-aeron-sys-*/out/build/aeron-driver/src/main/c/CMakeFiles/aeron_driver_static.dir/flags.make)
    [[ ${#flags[@]} == 1 ]]
    grep '^C_FLAGS = .* -DNDEBUG' "${flags[0]}" >"$res/$kind-c-flags.txt"
    if grep -q -- 'threshold=' "$res/$kind-c-flags.txt"; then
        echo "unexpected inliner tuning in Aeron archive" >&2
        exit 1
    fi
    if [[ $kind == cross ]]; then
        grep -q -- '-flto --target=x86_64-unknown-linux-gnu' "$res/$kind-c-flags.txt"
    else
        normal_archive=${archive[0]}
        if grep -q -- '-flto' "$res/$kind-c-flags.txt"; then
            echo "unexpected LTO in native archive" >&2
            exit 1
        fi
    fi
    echo "$c-ipc $CC ${cflags[*]}" >>"$res/flags.txt"
    echo "$rust and $c archive $(cat "$res/$kind-c-flags.txt")" >>"$res/flags.txt"
    "$CC" "${cflags[@]}" -Iergo-aeron-src/aeron/aeron-client/src/main/c \
        "$here/cping_pong.c" "${archive[0]}" -lpthread -lm -ldl -latomic -o "$bin/$c-ipc"
done
sha256sum "$bin"/{media_driver,c*-ipc,rust-*,cross-*} >>"$res/build.txt"
python3 -B "$here/matrix.py" --inlines | tee "$res/inlining.txt"
taskset -c 0,1 python3 -B "$here/matrix.py"
cat "$res/table.md"
if [[ -f $lab/extra/run.sh ]]; then
    export RUSTFLAGS=$normal_flags
    bash "$lab/extra/run.sh" "$normal_archive"
fi
