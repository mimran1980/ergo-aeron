# ergo-aeron/docs

Symlinks to the guides in the repository's top-level [`docs/`](../../docs/README.md), which holds the real files. They are here because `ergo-aeron/src` pulls the guides into the API docs with `include_str!("../../docs/...")`, and a crate can only package files inside its own folder, so the symlinks bring the guides into it. Edit the files in the top-level `docs/`; this folder has no files of its own except this one.
