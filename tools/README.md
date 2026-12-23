# tools

Helpers for contributors; nothing here is shipped to users.

| Path | What it is | Run with |
| --- | --- | --- |
| [`regen/`](regen/README.md) | `ergo-aeron-regen`: regenerates the checked-in bindings, the header manifest and `ergo-aeron`'s generated wrappers. | `just regen`, `just regen-linux` |
| `gen-codecs.sh` | Generates Aeron's archive C codecs with Java and Gradle (needs Java 17 or later) into an empty output folder, working on a scratch copy of the Aeron tree. | called by `just regen` |
