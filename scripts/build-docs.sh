#!/usr/bin/env bash
# Builds what the Docs workflow deploys, into target/book: the book, with the API documentation
# under api/. Fails on any rustdoc warning, broken book link or anchor, or empty Rust block.
# Needs mdbook 0.5.4 and mdbook-mermaid 0.17.1 on PATH.
set -euo pipefail
export ERGO_AERON_SYS_FROM_SOURCE=1

cd "$(dirname "${BASH_SOURCE[0]}")/.."

export RUSTDOCFLAGS="${RUSTDOCFLAGS:-} -D warnings"
cargo clean --doc
# --workspace ignores member features, so ergo-aeron gets its own run with the docs.rs set
cargo doc --workspace --no-deps --exclude ergo-aeron
cargo doc -p ergo-aeron --no-deps --features archive,media-driver,test-loss,internals

# mdbook-mermaid writes the assets the book includes; they are not in git
if [[ ! -f book/mermaid.min.js || ! -f book/mermaid-init.js ]]; then
  (cd book && mdbook-mermaid install .)
fi
mdbook build book
python3 -I scripts/check-book-links.py target/book

test -f target/doc/ergo_aeron/index.html
rm -f target/doc/.lock
mv target/doc target/book/api
echo '<meta http-equiv="refresh" content="0;url=ergo_aeron/index.html">' > target/book/api/index.html
