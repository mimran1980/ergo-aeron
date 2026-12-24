# Contributing to ergo-aeron

Send bug fixes, documentation and features as pull requests. Report bugs and ask questions in
[GitHub Issues](https://github.com/mimran1980/ergo-aeron/issues), with the steps to reproduce,
the error messages and your configuration. Contributions to `ergo-aeron`, `ergo-aeron-sys` and
`ergo-aeron-driver` are licensed under MIT or Apache-2.0, as those crates are.

## Pull requests

Fork the repository, clone your fork with `--recurse-submodules` and set it up as in
[Working on this repository](BUILD.md#working-on-this-repository). Make the change on a branch,
format it with `cargo fmt --all`, then run what CI runs:

```bash
cargo fmt --all -- --check
cargo clippy --all -- --deny warnings
cargo test --workspace --all-targets
cargo test --workspace --doc
```

`just test-fast` runs only the tests that start no Java Archive, and `just test` runs them all.
Keep each pull request to one change, and add tests for a fix or a feature.

Do not add runtime checks for a caller who misuses the API, because every correct caller pays for them: state the rule in the doc comment, or make the method `unsafe` with a `# Safety` section if an experienced developer could realistically hit it.

In an example or a page for a service, call nothing that waits inside the loop. `just check-scripts` checks this, and its
message names the call to use instead.

## Documentation

Write docs and comments in plain English for a developer who is new to Aeron:

- Say what to call and when, then why in a few words.
- One API per sentence. A short list is easier to read than a long paragraph.
- Use short sentences and everyday words.

A documentation-only change needs no new test. The doc test run above compiles the README and
API doc examples.

The code samples in `docs/` come from `ergo-aeron/examples/`, `ergo-aeron/tests/book_snippets.rs`,
`ergo-aeron-driver/src/bin/media_driver.rs` and `samples/sbe/`, so they are compiled and tested. The book pulls
them in by name; GitHub shows only the include line. Run
`cargo test -p ergo-aeron -p ergo-aeron-driver --tests --examples` and `just test-sbe` to test them, and
`just book-build` to check the book and its links.

## Ownership and lifetime checks

Doctests check code that must compile and code that must not: borrowed lifetimes, clone
restrictions, thread traits and native access that requires `unsafe`. When a change should
reject code that could cause undefined behaviour, add a doctest next to the API or in the
component's `ownership_contracts.rs` (`ergo-aeron/src/{client,archive,media_driver}/`). Mark
rejected code `compile_fail` and code that only needs to compile `no_run`. The doc test run
above includes them.

## Releasing

Maintainers: see [RELEASING.md](https://github.com/mimran1980/ergo-aeron/blob/main/RELEASING.md).
