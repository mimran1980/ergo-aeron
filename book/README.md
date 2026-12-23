# book

The mdBook project behind the [ergo-aeron book](https://mimran1980.github.io/ergo-aeron/). `book.toml` is its configuration and `src/SUMMARY.md` its table of contents. Everything else in `src/` is a symlink to the real file in the repository (the root README, `BUILD.md`, `docs/`, the extension examples), laid out as in the repository so relative links work in both places. Edit the files the symlinks point to, not this folder; the Rust code blocks in them are compiled by `just docs`.

| Command | What it does |
| --- | --- |
| `just book-deps` | Installs mdbook and mdbook-mermaid if missing and writes the mermaid assets (`book/mermaid*.js`, not in git). |
| `just book-build` | Builds the book into `target/book` and fails on a broken relative link or anchor. |
| `just book-serve` | Serves it with live reload on port 3002. |

`scripts/build-docs.sh` builds the book together with the API documentation; the Docs workflow deploys that to GitHub Pages after CI passes on `main`.
