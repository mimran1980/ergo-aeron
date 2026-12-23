# ergo-aeron-src

This crate supplies Aeron's C sources to `ergo-aeron-sys`. Applications use
[`ergo-aeron`](https://crates.io/crates/ergo-aeron).

To build Aeron from source, install CMake 3.30 or later, C and C++ compilers and Make.
The build runs offline without Java or Gradle. `source_dir()` returns the path to the bundled tree.

The package includes two C loss generators and their headers from Aeron's test support.
`ergo-aeron-sys` compiles them only with the `test-loss` feature.

In a checkout, initialise the `aeron/` submodule with `git submodule update --init --recursive`.
See the [build guide](https://github.com/mimran1980/ergo-aeron/blob/main/BUILD.md).
