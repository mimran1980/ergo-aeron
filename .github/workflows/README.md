# GitHub Actions workflows

| Workflow | When it runs | What it does |
| --- | --- | --- |
| `ci.yml` | Push to `main` or `release_*`, every pull request and manual dispatch | The checks below. GitHub skips push and pull request runs when the head commit message contains `[skip ci]`. |
| `release.yml` | Manual dispatch from `main` only | Publishes the version already in `Cargo.toml`: `verify` (version, changelog, tag, and a green CI run for this exact commit), then `libraries` (each target's libraries and driver archive) followed by `package`, with `docker-examples` alongside, then `publish` to crates.io (environment `CARGO_REGISTRY_TOKEN`), then `release` (tag and GitHub release). Re-running it finishes an interrupted release. See [RELEASING.md](../../RELEASING.md). |
| `windows.yml` | Push to a `feat/*-windows` branch, manual dispatch, and from a dispatched `ci.yml` | On x86-64 Windows: `just check-generated x86_64-pc-windows-msvc`, then the workspace tests with the Archive jar that a Linux job downloads, Clippy and the doctests. |
| `docs.yml` | After CI or Release completes successfully on `main` (CI only for pushes) | Uses the successful push’s site artifact or builds the release site. Checks the tip of `main` again before deploying to Pages. |

## CI jobs

Pushes and pull requests run on Linux. A manual dispatch also runs the Apple and Windows builds. Release requires every job in the latest dispatched run on the same commit to pass.

A push or pull request to `main` that only edits existing documentation runs `lint`, `inputs`, `docs` and `test`, whose doctests compile the code in the pages. `scripts/docs-only.py` decides, in the `changes` job. A push is compared with the newest commit of `main` that passed a push or manual run, not with the commit before the push, whose run may have been cancelled.

| Job | Pull requests and pushes | Extra checks on dispatch |
| --- | --- | --- |
| `changes` | Say whether only documentation changed. | |
| `inputs` | Supply a fresh Cargo lockfile and Aeron's published `aeron-all` jar, checked against its SHA-256. | |
| `lint` | Run `just check-scripts` including the offline lab tests, `just check-docs-kept` against `main`, `just check` including the Docker samples, cargo-deny and cargo-audit. | |
| `features` | Check the minimum Rust version, then run `just check-features` and `just check-minimal-versions`. | |
| `docs` | `just check-docs` checks rustdoc, book links, includes and Rust blocks. `just check-codecs` compares the generated Archive headers. | |
| `docs-rs` | | `just check-docs-rs` builds all declared targets offline with the toolchain in `scripts/nightly`. |
| `prebuilt` | Build both GNU targets and x86-64 musl in parallel. Extract the driver archive, run its tools and upload the native libraries and headers. | Apple silicon and Windows |
| `package` | `just check-packages linux` verifies all Linux payloads and runs offline x86-64 consumers. `scripts/check-consumer.sh` tests the packaged crates. | `just check-packages` requires all five payloads. |
| `windows` | | All jobs of `windows.yml` |
| `docker-examples` | Build both samples, record and replay 1,000 ticker messages and regenerate GNU x86-64 bindings. | |
| `musl` | Check Alpine vendored, Alpine libdir and Ubuntu 24 libdir. Regenerate musl bindings. | All ten compatibility cases |
| `test` | `just test-default` on x86-64 and ARM64. Run `just test-doc` and `just test-sbe` on x86-64 and the client ownership doctests on ARM64. On both, `just check-instructions` compares the instructions of the hot calls with Aeron's C API and checks that none allocates or frees memory. | `just test-all-features` on x86-64, default tests on macOS, and ARM64 GNU and Apple binding regeneration |
| `release-build` | `just test-generators` and `just release-libs` on x86-64 | `just release` builds all targets on Linux x86-64, Linux ARM64 and Apple silicon. |
| `strict-lifecycle` | `just test-strict` on x86-64 | Linux ARM64 |
| `cross-language-lto` | `just test-lto` runs the library tests and checks that cross-language LTO inlines the C call in a claim probe on x86-64. | Linux ARM64 |
| `extension-thread-sanitizer` | `just test-tsan` on x86-64 | Linux ARM64 |
| `debug-c` | `just test-debug-c` checks tests and CMake Debug settings. | |
| `sanitize` | `just test-asan` checks client leaks and runs each integration target once under ASan and UBSan. | |
| `memory-check` | `just test-valgrind` runs the native test binaries in Docker with its own JDK and caches. | |

Linux test failures upload crash logs. The Test summary lists the 25 slowest binaries.
