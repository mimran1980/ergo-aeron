# tools/regen

`ergo-aeron-regen` regenerates what the repository checks in from the bundled Aeron tree. With no argument it runs bindgen on the host target and writes the canonical `ergo-aeron-sys/src/bindings/<target>/aeron.rs`, the bindings of each Component alone under `tools/regen/bindings/<target>/`, the Component modules that re-export from `aeron.rs` (`client.rs`, `archive.rs`, `media_driver.rs` beside it) and `ergo-aeron-sys/build/headers.manifest`. With `--wrappers` it reads every target's Component bindings, writes `ergo-aeron/src/generated/` using `code-gen`, and rewrites every target's Component modules. A Component module fails to generate when a name it declares is missing from `aeron.rs` or has another layout there, so every raw type has one definition. The Component bindings are generator input only: the sys crate neither compiles nor ships them.

| Path | What it is |
| --- | --- |
| `wrappers/` | The header files bindgen reads: `client.h`, `archive.h` and `media_driver.h` per component, and `aeron.h`, their union, which is the file `ergo-aeron-sys` compiles. |
| `ubuntu.Dockerfile`, `alpine.Dockerfile` | Pinned images (Ubuntu 24.04 for `-gnu`, Alpine for `-musl`) so Linux bindings do not depend on the host's libclang. |
| `regen-linux.sh` | Builds one of those images and runs the regenerator in it, on `linux/amd64` or `linux/arm64`. |

Run from the repository root. `just regen` regenerates the archive codecs (needs Java 17 or later), then runs both modes for the host target. `just regen-linux ubuntu|alpine [platform]` does the bindings for a Linux target in Docker. `cargo run -p ergo-aeron-regen -- --wrappers` redoes only the wrappers, for a change to `code-gen`. After changing the Aeron version, regenerate on every target. The Windows workflow runs the regenerator on Windows, fails if the checked-in bindings differ and uploads the new ones as its `bindings` artifact.
