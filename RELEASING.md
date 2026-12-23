# Releasing

A release publishes the nine crates of `scripts/publish-order.txt` at one version, in that
order: `ergo-aeron-src`, the five `ergo-aeron-sys-<triple>` Binary crates, `ergo-aeron-sys`,
`ergo-aeron` and `ergo-aeron-driver`. `ergo-aeron-code-gen` has `publish = false`, so no published
crate may depend on it.

A version is the crate number, then `+aeron.` and the bundled Aeron version from
`ergo-aeron-src/aeron/version.txt`, such as `0.1.0+aeron.1.54.4`. The tag is that version with a
`v` in front.

When you upgrade Aeron, raise the crate number too. crates.io treats `0.1.0+aeron.1.54.4` and
`0.1.0+aeron.1.55.0` as the same version, because it
[ignores what follows the `+`](https://doc.rust-lang.org/cargo/reference/registry-index.html#version-uniqueness).

Then run `just regen` and read the diff of `ergo-aeron/src/generated`. The generator guesses from names and signatures,
so check these against Aeron's C source:

- each new function that a `*` in `code-gen/src/c_facts.rs` covers
- each function that has become `unsafe`, or is not `unsafe` any more
- each new safe function: does it call or follow a pointer that a new object does not have yet?

## Prepare the release

In a reviewed pull request:

1. Set `version` in the nine crate manifests and in `code-gen/Cargo.toml`. Update the `=` pins
   for `ergo-aeron`, `ergo-aeron-src` and `ergo-aeron-sys` in the root `Cargo.toml`, and for the
   five Binary crates in `ergo-aeron-sys/Cargo.toml`. A pin holds the crate number only, such
   as `=0.1.0`: Cargo ignores `+aeron.` in a requirement and warns about it.
2. In `CHANGELOG.md`, rename `## Unreleased` to `## <version> - <date>`, such as
   `## 0.1.0+aeron.1.54.4 - 2026-12-22`, and, after the first release, add an empty `## Unreleased`
   above it. The entries under the version heading become the GitHub release notes.
3. Merge to `main`. Run the CI workflow on `main` by hand (Actions, CI, Run workflow) and wait
   for it to pass. Only a dispatched run tests macOS and Windows. Push and pull-request runs test Linux only.

`scripts/release-check.sh` checks the versions, pins, changelog and tag. It also queries
crates.io for each published crate. It needs `cargo`, `jq`, `curl`, an `origin` remote, the
Aeron submodule and Bash 4 or later, which macOS does not ship.

## Run the release

Run the Release workflow from `main` (Actions, Release, Run workflow). It publishes the version
in the manifests, and only one release runs at a time.

Before the first release, create the `CARGO_REGISTRY_TOKEN` environment (Settings, Environments). Store
`CARGO_REGISTRY_TOKEN` as a secret of that environment, not of the repository. Only a job that
names the environment can read it, and only the `publish` job does. Limit its deployment branches
to `main`, and add required reviewers so a person approves each run's `publish` job, which uploads
all nine crates. GitHub creates a missing environment with none of these protections. The
repository must also support [artifact attestations](https://github.com/actions/attest-build-provenance).

Also turn on GitHub Pages (Settings, Pages, Source: GitHub Actions) before the first push to `main`, and check that
the book is online before you publish.

| Job | What it does |
| --- | --- |
| Verify the commit | Refuses any ref but `main`. Checks the versions, the Aeron version in them, pins, changelog section and tag. Stops if the crate number is yanked or has different metadata on crates.io. Requires the latest dispatched CI run on `main` for this commit to have succeeded with every job green. |
| Build and attest | Checks out the verified commit. Builds the two GNU targets in manylinux2014 on runners of their architecture, musl in Alpine, Apple silicon natively with a macOS 11.0 deployment target, and Windows natively with Visual Studio 2022. Attests each target's three static libraries and uploads them with their headers. Links `aeronmd`, `media_driver` and `aeron-stat` against those libraries, packs them as `ergo-aeron-driver-<version>-<target>.tar.gz` (`scripts/package-driver.sh`), attests that archive and uploads it. |
| Package the crates | Downloads the five library artifacts. `scripts/package-check.sh` requires every library and header, runs Cargo's verification build from the bundled source, checks the packed files and commit, and fails a crate over 10 MiB, warning above 8 MiB. `scripts/check-consumer.sh` builds and runs a consumer crate against the packaged crates with each feature set. |
| Build the Docker examples | Builds `docker-samples/aeron-media-driver` and `docker-samples/ticker-example`. |
| Publish to crates.io | Downloads the five library artifacts of the same run and checks them before the first upload. Publishes in dependency order, waiting for each crate to appear in the index. Skips a crate already published from this commit. |
| Tag and create the GitHub release | Creates `v<version>` on the verified commit, with the changelog entries as notes and the five driver archives as assets, which `cargo binstall ergo-aeron-driver` downloads. |

Every Rust build in the workflow uses the toolchain in `rust-toolchain.toml`. The published crates take `rust-version`
from the workspace `Cargo.toml`. The `features` job in `ci.yml` checks that toolchain.
Raise it only in a minor release, after measuring it again, and say so in `CHANGELOG.md`. After a
successful release, the Docs workflow builds the documentation of the released commit and
deploys it to GitHub Pages.

## Check the packages locally

Run `scripts/build-prebuilt.sh <triple>` for each target. It builds the Linux targets in Docker,
Apple silicon on a Mac and Windows in Git Bash on Windows. Collect the five `lib/` and `include/` trees in their Binary crate
directories on one host and run `scripts/package-check.sh`. Pushes and pull requests use
`scripts/package-check.sh --linux` to verify all nine crates with all three Linux payloads.
Manual CI runs and releases require all five payloads. Like
`scripts/release-check.sh`, `scripts/package-check.sh` and `scripts/check-consumer.sh` need
Bash 4 or later.

`scripts/check-consumer.sh` builds and runs a throwaway crate against the packaged crates, as a
crates.io user would, with the default, `archive`, `media-driver` and combined features. With
`ERGO_AERON_SYS_FROM_SOURCE` empty, as in CI and the release, the consumer links the host's
Binary crate, which must hold its libraries. Set the variable to `1` to compile Aeron from the
packaged source instead.

The Binary crates' `include` lists package the libraries and headers that Git ignores, so their
packaging and publishing use `--allow-dirty`. Cargo still records the commit in each crate's
`.cargo_vcs_info.json`. The package job compares it with the checkout. The publish job reads it
back from crates.io and stops on a crate published from another commit, from no commit, or
yanked.

## When a run fails

Fix the cause and use "Re-run failed jobs" on the same run. The run keeps its commit, skips the
crates already on crates.io and creates the tag and release only if they are missing. If the
release is public, the run uploads only the driver archives that are missing. It never replaces
one, and fails if a published archive differs from its own or an earlier upload was cut off. If the release is a draft, the run
checks that it targets the verified commit, replaces all five archives, and then publishes it.
A new run on the same commit resumes too, but it builds the archives again, so the last step can
fail because they differ. The published ones stay. A new run from a later commit stops at the
first crate already published from the earlier one.

A published version cannot change. If the fix needs a source change after some crates were
published, release the next version of all nine crates and yank the partial one with
`cargo yank`.

## Changing the published crates

List a new crate in `scripts/publish-order.txt` after the crates it depends on.
`scripts/package-check.sh` fails when that list differs from the workspace's publishable crates.
