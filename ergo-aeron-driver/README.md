# ergo-aeron-driver

**[Read the book](https://mimran1980.github.io/ergo-aeron/)** for guides, examples and tuning · [API reference](https://docs.rs/ergo-aeron/) · [Examples](https://github.com/mimran1980/ergo-aeron/blob/main/ergo-aeron/examples/README.md)

Install the three programs and start the driver in a terminal.

```sh
cargo install ergo-aeron-driver
export AERON_DIR="$PWD/target/aeron"
aeronmd -Daeron.threading.mode=SHARED
```

Keep nothing else in `AERON_DIR`. Each start of the driver deletes that directory with everything in it.

In a second terminal in the same directory, point the client at the same files.

```sh
export AERON_DIR="$PWD/target/aeron"
aeron-stat
```

To download the binaries, use `cargo binstall ergo-aeron-driver` in place of `cargo install`.

| Program | What it is |
| --- | --- |
| `aeronmd` | Aeron's own C driver program, compiled into the driver library. A stock Aeron driver. |
| `media_driver` | The same driver engine, started from Rust on `ergo-aeron`'s API. Prints the driver's directory, configuration and host environment, and is the base for Rust extensions. |
| `aeron-stat` | Print driver identity, counters, distinct errors and loss from a read-only driver directory. |

Run `aeron-stat DIR` to select a different directory. Add `--interval-ms 1000` to repeat every second.

For the two drivers, `-v` prints the version, `-Dname=value` sets a property, and every other argument is a
properties file or `http://` URL. Stop either driver with SIGTERM or SIGINT, or with a client's
termination request when `aeron.driver.termination.validator=allow`.

See the [media driver chapter](https://mimran1980.github.io/ergo-aeron/docs/media-driver.html).
Dual-licensed under MIT or Apache-2.0.
