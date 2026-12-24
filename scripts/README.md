# scripts

Helpers that CI, the release workflow and `just` recipes call. Run them from the repository root unless a script says otherwise.

## Documentation

| Script | What it does |
| --- | --- |
| `build-docs.sh` | Builds what the Docs workflow deploys into `target/book`: rustdoc (warnings denied) and the book, then runs `check-book-links.py`. Needs mdbook 0.5.4 and mdbook-mermaid 0.17.1. |
| `check-book-links.py` | Fails on broken relative links, missing include anchors, an empty Rust inventory or empty Rust blocks in the built book. Also run by `just book-build`. |
| `docker-examples.sh` | Builds the two images of [`docker-samples/`](../docker-samples/README.md). |

## Packaging and release

| Script | What it does |
| --- | --- |
| `publish-order.txt` | The crates published to crates.io, each after the crates it depends on. The other scripts here read it. |
| `package-check.sh` | Runs `cargo package` with verification for every listed crate and fails above crates.io's 10 MiB limit. CI and the release workflow run it. |
| `check-consumer.sh` | Packages the listed crates, unpacks them and patches them in under their crates.io names, then builds and runs the throwaway crate in `consumer/` with the default, `archive`, `media-driver` and both features. It also compiles the tests of the unpacked `ergo-aeron` and runs those that need no Java. Leave `ERGO_AERON_SYS_FROM_SOURCE` empty to link the packaged prebuilt libraries, as CI does. |
| `build-prebuilt.sh`, `build-native.sh` | Build the static libraries and driver programs of one target: the first starts Docker where needed, and runs the second. |
| `check-prebuilt.sh` | Checks the libraries and headers of one Binary crate, or of all before a release. |
| `test-prebuilt.sh` | Builds and runs a program against the prebuilt x86-64 Linux libraries, without a C compiler on `PATH`. |
| `package-driver.sh` | Pack the driver programs, unpack the archive and check both driver versions and the help for `aeron-stat`. |
| `release-check.sh` | Checks that the crates share one version, that it names the bundled Aeron version, that they pin each other, that `CHANGELOG.md` has that version, and that its tag is not on another commit. |
| `release-notes.sh` | Prints a version's `CHANGELOG.md` entries for the GitHub release. |
| `crate-published.sh` | Asks the crates.io index whether a crate version is published (exit codes in its header). |
| `release-publish.sh` | Publishes the listed crates in order; running it again finishes an interrupted release. |
| `release-github.sh` | Creates the tag and the GitHub release with the driver archives, or finishes an interrupted one. |
| `test-release-scripts.sh` | Tests `release-check.sh`, `release-notes.sh`, `crate-published.sh` and `release-publish.sh` on fixtures. The Lint job runs it. |

The steps and who runs them are in [RELEASING.md](../RELEASING.md).

## Sanitisers and Valgrind

| Script | What it does |
| --- | --- |
| `test-asan.sh` | Select integration targets from Cargo metadata and run each under its assigned leak policy. |
| `test-tsan.sh` | Builds Rust, its standard library and Aeron's C with ThreadSanitizer, runs the thread-safety suites, and requires TSan to report two deliberate races. `just test-tsan`. |
| `tsan.supp` | TSan suppressions for two Aeron protocols TSan cannot model. |
| `lsan.supp` | LeakSanitizer suppressions for leaks in Aeron's own C, used by the AddressSanitizer job. |
| `ubsan.supp` | UBSan suppressions for two places in Aeron's own C, each with its reason. |
| `valgrind-run.sh` | Run native test binaries under Memcheck. Both `just test-valgrind` and `just valgrind-gen-suppressions` use your UID and keep Gradle and Cargo homes under `target/valgrind`. |
| `test-valgrind-run.sh` | Checks that `valgrind-run.sh` fails on a failing test, a Valgrind error or a missing summary. The Lint job runs it. |

## Test runs

| Script | What it does |
| --- | --- |
| `check-rules.py` | Fails on mistakes that must not come back: an example or page that blocks the loop of a service, a check that only catches misuse, a C name in the generator, a download without a pinned version, a fact that the docs lost, a long changelog entry. `just check-scripts` and `just check-docs-kept` run it. |
| `docs-only.py` | Says whether a change only edits documentation, so that CI can skip the jobs that only build and test code. |
| `docs-dropped.txt` | The facts that the docs dropped on purpose, with the reason. `check-rules.py docs` reads it. |
| `instructions/` | Counts the instructions of the hot calls next to those of Aeron's C API. `just check-instructions` runs it. |
| `lto-probe/` | The program in which `just test-lto` looks for inlined C calls. |
| `test-fast-skips.txt` | The tests that `just test-fast` leaves out, because they start a Java Archive. |
| `prepare-archive.sh` | Check the JDK and download the Archive jar of the bundled Aeron version. The checksum is in `docker-samples/aeron-media-driver/aeron-all.sha256`. |
| `install-llvm.sh` | Install the LLVM version that rustc uses for `just test-lto` on Ubuntu. |
| `require-tests.sh` | Fail a filtered Cargo run if no tests pass. |
| `test-ci.py` | Test name filters, ASan coverage, book examples and source anchors offline. |
| `nextest-timings.sh` | Prints the 25 slowest tests from the JUnit report of `cargo nextest run --profile ci` as a Markdown table; `just test-nextest` prints it. |
| `test-timings.sh` | Prints each test binary's wall time from a `cargo test` log; the Test job adds it to the run summary. |
| `crash-logs.sh` | `enable` makes a Linux runner write core files to `/var/coredump`, and only warns when it cannot; `collect DIR` turns each core into a gdb backtrace and copies the Aeron driver's `cnc.dat`, loss report, archive mark file and catalogs from `/dev/shm`, the working tree and `ergo-aeron-*` in the temp directory, and any `hs_err_pid*.log`. The test jobs run both, and upload DIR when a test fails. |
| `test-crash-logs.sh` | Checks `crash-logs.sh` on fixtures with a fake gdb, sudo and uname: what `collect` gathers, and that `enable` never fails. The Lint job runs it. |
| `check-docs-rs.sh` | Builds the docs of every crate in `publish-order.txt` offline with `cargo docs-rs`, for each target in the crate's `package.metadata.docs.rs` (nightly rustdoc, `DOCS_RS=1`, its features), and fails if `ergo-aeron-sys` ran its C build. Install the targets with the toolchain in `scripts/nightly`. `just check-docs-rs`. |

[`x86-lab/`](x86-lab/README.md) holds the AWS benchmark lab.

## Updating the pins

- Before each release, put the latest dated nightly in `scripts/nightly`. Run `just check-docs-rs` and `just check-minimal-versions`.
- When updating manylinux2014, take both image digests from cibuildwheel's `pinned_docker_images.cfg` and update `build-prebuilt.sh` for both CPUs together.
- When updating rustup, use one version for all four targets in `docker-samples/compat/install-rust.sh`. Append `.sha256` to each installer URL to get its checksum. Run `just docker-compat`.
- Change the fingerprint in `install-llvm.sh` only when LLVM rotates its apt signing key. Verify the new fingerprint with LLVM before running `just test-lto`.
- Review Dependabot's weekly updates for GitHub Actions and the images in `tools/regen`. Run `just check-generated TRIPLE` in a clean checkout for each affected target.
