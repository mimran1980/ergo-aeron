# docker-samples/compat

Checks that `ergo-aeron` builds and runs on musl and several glibc versions, in two build modes (Aeron compiled by `ergo-aeron-sys`, or linked from static libraries built beforehand). `run.sh` builds one image per case from the `Dockerfile`, runs `compat-smoke` in it (an embedded driver, a client and 1,000 IPC messages checked in order), and prints a table of results. Run it from the repository root with `just docker-compat [case...]` or `docker-samples/compat/run.sh --list`; CI runs some of the cases on each push, and all of them when started by hand. The cases and options are described in the [docker-samples README](../README.md#compat-images).

| Path | What it is |
| --- | --- |
| `compat-smoke/` | The smoke-test crate (standalone, outside the workspace). |
| `build-aeron-libs.sh` | Builds Aeron's static libraries with CMake for the `libdir` mode. |
| `build-smoke.sh`, `install-cmake.sh`, `install-rust.sh` | Image build steps; the ticker example's Dockerfile reuses the CMake and Rust installers. |
