# The crates include the READMEs and docs/ guides, so their Rust examples run as doctests.

# Run doctests, build the API docs and open them in a browser
[group('docs')]
docs:
  cargo clean --doc
  cargo test  --workspace --doc
  # --workspace ignores member features, so ergo-aeron gets its own run with the docs.rs set
  cargo doc --workspace --no-deps --exclude ergo-aeron
  cargo doc -p ergo-aeron --no-deps --features archive,media-driver,test-loss,internals --open

# docs.rs builds each crate offline with nightly rustdoc and DOCS_RS=1, which makes ergo-aeron-sys skip its C build.
# Needs nightly with the targets in the crates' package.metadata.docs.rs (rustup +"$(cat scripts/nightly)" target add <target>)
# and cargo-docs-rs (cargo install --locked cargo-docs-rs --version 1.0.4)

# Build the docs for each published crate and target as docs.rs does
[group('docs')]
check-docs-rs:
  bash scripts/check-docs-rs.sh

# Install mdBook and its Mermaid preprocessor and generate the diagram assets
[group('docs')]
book-deps:
  #!/usr/bin/env bash
  set -euo pipefail
  command -v mdbook >/dev/null || cargo install mdbook --version 0.5.4
  command -v mdbook-mermaid >/dev/null || cargo install mdbook-mermaid --version 0.17.1
  [ -f book/mermaid.min.js ] && [ -f book/mermaid-init.js ] || (cd book && mdbook-mermaid install .)

# Build the book in target/book and check links and anchors
[group('docs')]
book-build: book-deps
  cd book && mdbook build
  python3 -I scripts/check-book-links.py target/book

# Serve the book with live reload on port 3002
[group('docs')]
book-serve: book-deps
  cd book && mdbook serve --hostname 0.0.0.0 --port 3002

[group('docs')]
check-docs:
  bash scripts/build-docs.sh
