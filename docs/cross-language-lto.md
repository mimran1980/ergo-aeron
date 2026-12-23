# CPU targets and cross-language link-time optimisation

> Read this page in the [book](https://mimran1980.github.io/ergo-aeron/docs/cross-language-lto.html).

You need this page when you build the program that you deploy. The default build is right for development.

## CPU target

Prebuilt libraries run on [any supported CPU](../BUILD.md#supported-targets). To compile Aeron for the CPU that you
deploy on, set `ERGO_AERON_SYS_C_MARCH` to a value such as `x86-64-v3`. This
[builds from source](../BUILD.md#building-from-source). Every host that runs the program must support that CPU. Use
`native` only if they are all like the build machine.

<a id="cross-language-lto-linux"></a>

## Production CI on Linux

Cross-language link-time optimisation (LTO) lets the compiler put Aeron's C functions inside your Rust code, which
removes the calls between them. [What each build gives you](../BUILD.md#what-each-build-gives-you) shows the effect
for each call. ergo-aeron supports it only on Linux. You need CMake 3.30 or later, a C++ compiler and `make`, with
Clang for C and lld for linking.

### 1. Install the tools

Clang, the LLVM tools and lld must have the same LLVM major version as rustc. `rustc -vV` prints it. Check it again
when you upgrade Rust. On Debian or Ubuntu with the [LLVM packages](https://apt.llvm.org/), for LLVM 22:

```bash
sudo apt install clang-22 llvm-22 lld-22
```

The build stops if Clang has another version. It does not check lld.

### 2. Turn on LTO in your program

Put this in the `Cargo.toml` at the root of your workspace:

```toml
[profile.release]
lto = "fat"
codegen-units = 1
```

### 3. Build

Choose the CPU once, with `-Ctarget-cpu`. Leave `ERGO_AERON_SYS_C_MARCH` unset, so that the C code follows Rust. The
build fails if the two differ. **Name the CPU, and do not use `native` here.** On a new CPU, Clang and rustc can disagree
about what it supports. The program still works, but LLVM then keeps the calls to Aeron. We saw this on a Neoverse V3.

```bash
set -eu
llvm=$(rustc -vV | awk -F'[ .]' '/^LLVM version:/ {print $3}')
cpu=x86-64-v3
export CC="clang-$llvm"
export RUSTFLAGS="-Clinker-plugin-lto -Clinker=$CC -Clink-arg=-fuse-ld=lld-$llvm -Ctarget-cpu=$cpu"
cargo build --release --locked
```

`-Clinker-plugin-lto` makes ergo-aeron build Aeron from source. Other C code in your build may also use `CC`. For
thin LTO, set `lto = "thin"` in the profile and `ERGO_AERON_SYS_C_LTO=thin` in the environment.

### 4. Check that it worked

Look at your busiest loop in the final program, before you strip it:

```bash
objdump -dC target/release/my-app
```

Inside the loop, look for calls to functions such as `aeron_exclusive_publication_offer`. LLVM has a size limit for
this, so `aeron_subscription_poll` stays a call even in a program with one polling loop.

### 5. Raise the size limit

To put `poll` inside your loop as well, raise LLVM's limit when you link. Add this to `RUSTFLAGS`:

```text
-Clink-arg=-Wl,-mllvm,-inline-threshold=3000,-mllvm,-locally-hot-callsite-threshold=3000
```

It makes the program larger. The code of our test program grew from 429 KB to 835 KB. Build again, look at the same
loop, and measure latency under the same load.

To see why LLVM kept a call, ask for its [remarks](https://llvm.org/docs/Remarks.html) with
`-Clink-arg=-Wl,--opt-remarks-filename,remarks.yaml` and `-Clink-arg=-Wl,--opt-remarks-passes,inline`.
