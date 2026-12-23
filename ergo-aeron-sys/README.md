# ergo-aeron-sys

Raw bindings to the Aeron C client, Archive client and media driver.
Use [`ergo-aeron`](https://crates.io/crates/ergo-aeron) in application code.

By default, Cargo selects the `ergo-aeron-sys-<target>` package with prebuilt libraries
and headers for your Rust target. In a repository checkout, set `ERGO_AERON_SYS_FROM_SOURCE=1`
to build the bundled sources. This needs CMake 3.30 or later, C and C++ compilers and, except on Windows, Make.
See the [build guide](https://github.com/mimran1980/ergo-aeron/blob/main/BUILD.md) for other options.

| Path | What it is |
| --- | --- |
| `build/` | `decide.rs` selects prebuilt libraries, your own libraries, your Aeron tree or the bundled sources. docs.rs skips native linking. |
| `codecs/` | Aeron's archive C codecs, generated once with Java and Gradle and checked in, so building never needs Java. Do not edit them: `just regen` replaces the whole folder. |
| `src/bindings/<target>/` | Checked in per Rust target (`aarch64-apple-darwin`, `aarch64-unknown-linux-gnu`, `x86_64-unknown-linux-gnu`, `x86_64-unknown-linux-musl`, `x86_64-pc-windows-msvc`): `aeron.rs`, the bindgen output with every type and function defined once, and `client.rs`, `archive.rs` and `media_driver.rs`, which only re-export the names of their Component from it. Regenerate with `just regen` (host target) or `just regen-linux` (Linux targets, in a pinned Docker image). The Windows workflow makes the Windows ones; see [`tools/regen`](https://github.com/mimran1980/ergo-aeron/blob/main/tools/regen/README.md). |
| `links-test/` | A test crate that compiles a C file against the Aeron header paths this crate exports through `links = "aeron"`, as an out-of-tree UDP transport does. Run it with `cargo test -p ergo-aeron-sys-links-test`. |
| `tests/` | `build_logic.rs` unit-tests the build script's decisions, `native_enums.rs` checks the Rust names and conversions of native enums, `canonical_types.rs` checks that every module names the same types, and `smoke.rs` runs raw calls against the linked Aeron (client, an embedded driver with one IPC message, an archive context). |
