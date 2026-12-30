# Building ergo-aeron

## Crate layout

```mermaid
flowchart TD
    app["Your application"] --> api["ergo-aeron"]
    api --> sys["ergo-aeron-sys"]
    sys -->|default| bins["ergo-aeron-sys-&lt;target&gt;"]
    sys -->|source build| src["ergo-aeron-src"]
```

`ergo-aeron` is the Rust API. `ergo-aeron-sys` holds the raw bindings and links Aeron's static
libraries. By default it takes them from the Binary crate for your target, which holds the
client, archive client and driver libraries with their headers, and links only the ones your
features need. `ergo-aeron-src` holds Aeron's C source. Cargo always fetches it, so CI can
switch to a source build through the environment alone.

With the `media-driver` feature, the driver library also holds Aeron's `aeronmd.c`, compiled
with `main` renamed to `aeronmd_main`. The prebuilt libraries include it, and a source build adds
it through `ergo-aeron-sys/build/aeronmd.cmake`. `ergo-aeron-driver` runs it as the
[`aeronmd` program](docs/media-driver.md#the-aeronmd-and-media_driver-programs).

Enable `test-loss` for [targeted packet loss](docs/media-driver.md#test-packet-loss).
It needs a C compiler even with prebuilt libraries. Only this feature compiles
the two loss generators from `ergo-aeron-src`.

## Supported targets

These targets have checked-in bindings and a Binary crate of prebuilt libraries.

| Platform | Target |
| --- | --- |
| Apple silicon | `aarch64-apple-darwin` |
| Linux ARM64, glibc | `aarch64-unknown-linux-gnu` |
| Linux x86-64, glibc | `x86_64-unknown-linux-gnu` |
| Linux x86-64, musl | `x86_64-unknown-linux-musl` |
| Windows x86-64 | `x86_64-pc-windows-msvc` |

The GNU/Linux libraries are built against glibc 2.17. The glibc of the system that links your
executable sets its floor, so link on the oldest system you deploy to. The macOS deployment
target is 11.0. On musl, keep the last client handle alive until its callbacks have returned: dropping
it inside its own callback can hang the client's thread.

On Windows:

- Link with Visual Studio 2022 or later, or its Build Tools. Rust needs one of them for this target anyway.
- Do not set `-Ctarget-feature=+crt-static`. The build refuses it, because Aeron's C code uses the C runtime as a DLL.
  A computer without Visual Studio needs Microsoft's
  [Visual C++ Redistributable](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist).
- Letters such as `é` work in a path if the code page of the computer has them. Any other path is refused with an error,
  and so is every path that is not ASCII with a Japanese, Chinese or Korean code page. Use an ASCII path then. If the
  default directory is refused, because it holds your user name, set `AERON_DIR` to an ASCII path. Name a
  directory that holds nothing else, because [each start of the driver deletes what is
  there](docs/media-driver.md#the-driver-directory).
- Aeron cannot pin threads to CPUs there. Run the servers of a low-latency system on Linux.

## Local development

On these targets you need only Rust and its usual platform linker. The default build links the
prebuilt libraries, so Aeron needs no CMake or C compiler. The libraries are ordinary crates, and no
build script downloads anything. So a build also works offline, behind a proxy or a registry mirror
and with `cargo vendor`, and `Cargo.lock` holds a checksum of each library's crate.

To try it in a new application:

```bash
cargo new hello-aeron
cd hello-aeron
cargo add ergo-aeron
echo 'fn main() { println!("{}", ergo_aeron::BUILD); }' > src/main.rs
cargo run
```

On x86-64 GNU/Linux this prints `prebuilt x86_64-unknown-linux-gnu`. The first client, driver
or archive context also logs the mode once at `info` level. Cargo hides the build script's own
warnings for a registry dependency.

## Building from source

For production, compile the bundled Aeron source. This needs CMake 3.30 or later, C and C++
compilers, and `make` except on Windows: [install them](#install-the-build-tools) first. It needs no Java or Gradle, even with `archive`, because the bindings and
Archive codecs are checked in. Select it with the `vendored` feature:

```toml
[dependencies]
ergo-aeron = { version = "0.1", features = ["vendored"] }
```

To select it only in CI, leave the feature off and set `ERGO_AERON_SYS_FROM_SOURCE=1` there.
On Linux and macOS, set `ERGO_AERON_SYS_C_MARCH` to the oldest deployment CPU. On Linux, add
[cross-language LTO](docs/cross-language-lto.md#production-ci-on-linux) so that Rust and
Aeron's C code inline into each other. `-Clinker-plugin-lto` in `RUSTFLAGS` selects a source
build by itself. It fails on macOS and Windows, and needs `CC` to name a clang with rustc's LLVM major, with
`llvm-ar` and `llvm-ranlib` beside it.

The build never probes for CMake to choose a mode. With no prebuilt libraries for the target and
no source build selected, it fails. `vendored` works only on a target with checked-in bindings.

### Install the build tools

| System | Command |
| --- | --- |
| macOS | `xcode-select --install`, then `brew install cmake` |
| Debian 13, Ubuntu 25.04 or later | `sudo apt install gcc g++ make cmake` |
| Ubuntu 22.04 and 24.04 | `sudo apt install gcc g++ make`, then `sudo snap install cmake --classic` |
| Alpine 3.21 or later, x86-64 | `apk add build-base linux-headers cmake` |
| Windows | "Desktop development with C++" in the Visual Studio Installer, then `winget install Kitware.CMake` |

Check the version with `cmake --version`. The `cmake` package of Debian 12 and of Ubuntu 24.04 is too old. Without `snap`,
as in a container, take CMake from [cmake.org](https://cmake.org/download/), as
[`install-cmake.sh`](https://github.com/mimran1980/ergo-aeron/blob/main/docker-samples/compat/install-cmake.sh) does.

Only tests that start an Archive need Java, 17 or later, because Aeron's Archive is a Java program:

| System | Command |
| --- | --- |
| macOS | `brew install openjdk@21`, then the `ln` command that it prints |
| Debian 13, Ubuntu 22.04 or later | `sudo apt install openjdk-21-jdk-headless` |
| Debian 12 | `sudo apt install openjdk-17-jdk-headless` |
| Alpine | `apk add openjdk21-jdk` |
| Windows | `winget install EclipseAdoptium.Temurin.21.JDK` |

### Environment variables

Each variable is read as `<TARGET>_ERGO_AERON_SYS_*` first, with the target in upper case and `-`
as `_`, then as `ERGO_AERON_SYS_*`. An empty value counts as unset. A switch takes `1` or `true`,
and `0` or `false` to turn it off.

| Variable | Effect |
| --- | --- |
| `ERGO_AERON_SYS_FROM_SOURCE=1` | Compile the bundled Aeron, as `vendored` does. |
| `ERGO_AERON_SYS_NO_VENDOR=1` | Ignore a dependency's `vendored` feature. A setting that needs a source build then fails, unless `ERGO_AERON_SYS_SOURCE_DIR` is set. |
| `ERGO_AERON_SYS_SOURCE_DIR` | Build from your own Aeron tree, given as an absolute path. The build fails, naming the files, if its headers, archive codec schema or version differ from those the bindings were generated from. |
| `ERGO_AERON_SYS_LIB_DIR` | Link your own static Aeron libraries, given as an absolute path, without CMake. Needs `ERGO_AERON_SYS_SOURCE_DIR` for the header check, and refuses `ERGO_AERON_SYS_SANITIZE`, `ERGO_AERON_SYS_C_DEBUG=1` and cross-language LTO. `vendored`, `ERGO_AERON_SYS_FROM_SOURCE` and `ERGO_AERON_SYS_C_MARCH` then have no effect. On Linux the build also links `libatomic` when `CC` is clang. |
| `ERGO_AERON_SYS_C_MARCH` | CPU for the C code, such as `x86-64-v3`, `neoverse-n1` or `native`. Selects a source build. Under cross-language LTO it must match `-Ctarget-cpu` or stay unset. |
| `ERGO_AERON_SYS_C_LTO` | `thin` compiles the C code for thin LTO in a cross-language LTO build. `full`, the default, is fat LTO. |
| `ERGO_AERON_SYS_C_DEBUG=1` | Build Aeron's C as an unoptimised CMake Debug build, so its `assert`s and bounds checks run. Selects a source build and ignores `ERGO_AERON_SYS_C_MARCH`. A release profile refuses it. |
| `ERGO_AERON_SYS_SANITIZE` | `address` builds Aeron with its `SANITISE_BUILD` option: ASan, UBSan, and LSan where the compiler supports it. `thread` builds it with ThreadSanitizer. Selects a source build. The build does not link the sanitizer runtime. [Sanitizers](#sanitizers) shows how to link it. |

On Windows, Aeron always builds with MSVC's Release options. The build refuses `ERGO_AERON_SYS_C_MARCH`,
`ERGO_AERON_SYS_C_DEBUG=1`, `ERGO_AERON_SYS_SANITIZE` and `-Clinker-plugin-lto` there.

## Build times

A new application with one publication and one subscription builds from nothing in 6 to 21 seconds.
After that, a change to your own code takes at most half a second, or 6 seconds with cross-language LTO. Aeron is not
compiled again.

> **What this test is:** how long `cargo build` takes for a small application with one publication and one subscription, on
> 8 virtual CPUs of a cloud server. Nothing is compiled yet when it starts, but all crates are downloaded. Lower is better.
>
> **What each row is:** the ergo-aeron features that the application turns on.
>
> **Columns:** "Debug" is `cargo build` and "Release" is `cargo build --release`. "Prebuilt" links Aeron's C libraries as they
> come, and "from source" compiles them too. Cross-language LTO also compiles them, and then optimises Rust and C together.

Seconds for a clean build:

| Features | Debug, prebuilt | Debug, from source | Release, prebuilt | Release, from source | Release, cross-language LTO |
| --- | ---: | ---: | ---: | ---: | ---: |
| `client` (default) | 5.5 | 8.0 | 6.9 | 9.4 | 14.3 |
| `archive` | 6.5 | 9.8 | 8.7 | 11.9 | 16.8 |
| `media-driver` | 6.7 | 11.2 | 8.2 | 12.7 | 17.6 |
| `archive` and `media-driver` | 7.7 | 14.9 | 10.0 | 17.0 | 21.0 |

> **What this test is:** the same application and server, built a second time after a change to one line of its own code.
> Only the application is compiled again, not Aeron. Lower is better.
>
> **What each row is:** there is one row because the features made no real difference. Prebuilt libraries and a build from
> source took the same time too.

Seconds to build again after you change one line of the application:

| | Debug | Release | Release, cross-language LTO |
| --- | ---: | ---: | ---: |
| Any features | 0.1 | 0.5 | 6.0 |

- **Prebuilt** is the default. It needs no C compiler.
- **From source** is the `vendored` feature. Setting `ERGO_AERON_SYS_C_MARCH=native` adds at most 0.3 seconds.
- **Cross-language LTO** optimises Rust and C together at the last step, so every build repeats that step.
  Use it for the program you deploy, not while you develop.

Each figure is the middle of three runs, on 8 virtual CPUs of an AWS `m6a.4xlarge` (AMD EPYC 7R13)
with Rust 1.98.1. Each clean build started with an empty `target` folder and used no compiler cache.
The sources were already downloaded and in memory, so the first build on a new machine takes longer.

## What each build gives you

Fewer instructions per message leave more time for your own work. These are the instructions that
x86-64 runs for one call, from Rust through Aeron's C code:

> **What this test is:** a count of the machine instructions that one call runs, on x86-64 with 32-byte messages. It is not a
> time. Fewer is better.
>
> **What each row is:** one call of ergo-aeron. For a `poll` that receives 10 messages, the count is for the whole poll, not
> for each message.
>
> **Columns:** three builds of the same call. In the first, Rust calls Aeron's C functions as they are. With cross-language
> LTO, the compiler can put the C functions inside your Rust code. In the last, it did that with `poll` too.

| Call | Prebuilt or from source | Cross-language LTO | Cross-language LTO with `poll` inlined |
| --- | ---: | ---: | ---: |
| `offer` on an exclusive publication | 115 | 113 | 113 |
| `try_claim` and `commit` on an exclusive publication | 106 | 107 | 108 |
| `poll` that receives nothing | 183 | 152 | 96 |
| `poll` that receives 1 message | 214 | 189 | 104 |
| `poll` that receives 10 messages | 556 | 540 | 314 |

- Prebuilt libraries and a source build run the same C code, compiled for any x86-64 CPU. Build from
  source when you want to choose the CPU or use LTO.
- [Cross-language LTO](docs/cross-language-lto.md) lets the compiler merge Aeron's C functions into
  your code. LLVM keeps `poll` as a separate call unless you raise its inlining limit when you link.
- The messages were 32 bytes. An instruction count is not a time. See
  [the benchmarks](BENCHMARKS.md) for latency.

Choose the default while you develop. For production, build from source for your CPU, and add
cross-language LTO on Linux if each message must cost as little as possible.

## Sanitizers

`ERGO_AERON_SYS_SANITIZE=address` compiles Aeron's C code with AddressSanitizer and UBSan, to find use after free
in your own `unsafe` code. The build does not link the sanitizer's runtime, so pass it yourself:

```bash
export CC=clang ERGO_AERON_SYS_SANITIZE=address ASAN_OPTIONS=detect_leaks=0

# macOS: link the clang runtime dylib, which also carries the UBSan handlers
runtime="$("$CC" -print-resource-dir)/lib/darwin"
link="-Clink-arg=$runtime/libclang_rt.asan_osx_dynamic.dylib -Clink-arg=-Wl,-rpath,$runtime"

# Linux: link with clang and the ASan runtime
# link="-Clinker=$CC -Clink-arg=-fsanitize=address"

# --target keeps RUSTFLAGS off build scripts
RUSTFLAGS="$link" RUSTDOCFLAGS="$link" cargo test \
  --target "$(rustc -vV | sed -n 's/host: //p')"
```

- Keep `detect_leaks=0` when a media driver runs in the same process.
- UBSan only prints what it finds. To stop at the first finding, set `UBSAN_OPTIONS=halt_on_error=1:print_stacktrace=1`.
- Rust code needs its own sanitizer flags.

In this repository, `just test-asan` runs the client tests with AddressSanitizer. On Linux, `just test-tsan` runs
Rust, std and Aeron's C code with ThreadSanitizer. It needs `rust-src` and Clang's sanitizer runtime:

- A ThreadSanitizer build uses compiler atomics in place of Aeron's own, so that it can see them. Normal builds do not
  change.
- [`scripts/tsan.supp`](scripts/tsan.supp) leaves out two Aeron protocols that ThreadSanitizer cannot model: the
  sequence lock of the loss metadata, and the gap scanner's probes.
- The run fails unless ThreadSanitizer finds two races that are there on purpose, one in C and one in a Rust callback.

## Working on this repository

You need the Rust toolchain pinned in `rust-toolchain.toml`, [just](https://github.com/casey/just)
(`cargo install just`), and the [build tools](#install-the-build-tools). The Archive tests
also need Java 17 or later. Clone with the Aeron submodule:

```bash
git clone --recurse-submodules https://github.com/mimran1980/ergo-aeron.git
cd ergo-aeron
export ERGO_AERON_SYS_FROM_SOURCE=1
```

The Binary crates' libraries are not in Git, so a checkout builds Aeron from source. The `just`
recipes export `ERGO_AERON_SYS_FROM_SOURCE=1`. Export it yourself for direct Cargo commands. To
try the prebuilt path, run `scripts/build-prebuilt.sh <triple>` and unset the variable. That
script builds the Linux targets in Docker, and Apple silicon and Windows natively.

On Windows, run `git config --global core.autocrlf false` and `git config --global core.eol lf` before you clone,
because the tests and scripts compare files byte for byte. Run the `just` recipes and scripts in Git Bash.

After a change to `code-gen`, regenerate the wrappers with
`cargo run -p ergo-aeron-regen -- --wrappers`. To move to another Aeron release, run
`just update-aeron-version <tag>` on an Apple silicon Mac. It regenerates the Archive codecs,
the bindings of every Linux and macOS target, the header manifest and the wrappers. `just regen` does the same for the
host target only, and `just regen-linux` makes one Linux target's bindings in Docker. `just regen`
needs Java 17 or later and libclang, plus clang on Linux. `just regen-linux` needs Docker, and
the update needs both. For the Windows bindings, push the change to a `feat/*-windows` branch. Commit the
`bindings` artifact of its Windows workflow, then regenerate the wrappers.

Then put the name and SHA-256 of the new `aeron-all` jar from Maven Central in
`docker-samples/aeron-media-driver/aeron-all.sha256`. The Docker examples and CI stop until you do.

After the update, run `just check-upstream-faults`. It runs the ignored tests in
`ergo-aeron/tests/upstream_faults.rs`, one for each known fault in Aeron. For each test that passes,
remove its `#[ignore]` and do what its `TODO` says.

Two functions work around faults in Aeron 1.54.4. When an Aeron release has the fix, remove `init_client`
([aeron#2304](https://github.com/real-logic/aeron/pull/2304)), and only the `aeron_image_release` call in
`close_replay_merge` ([aeron#2314](https://github.com/real-logic/aeron/pull/2314)).

The Archive tests start a Java Archive. In a checkout, the test helper builds Aeron's jars with
Gradle when they are missing. To reuse a finished build, set `ERGO_AERON_TEST_JAR_DIR` to its
absolute `aeron-all/build` path. The helper checks the jar and its `ergo-aeron-ready-<version>`
marker against the checked-out Aeron commit before it starts Java. That check needs the Aeron
submodule on a detached `HEAD`, as `git submodule update` leaves it. On a branch, such as the one
`just update-aeron-version` creates, the helper refuses the cached build. Outside a checkout,
such as a crates.io install, set `ERGO_AERON_ARCHIVE_JAR` to an `aeron-all-<version>.jar`. The
helper runs it as it is, with no Aeron tree or Gradle.

Run `just` to list the other recipes.
