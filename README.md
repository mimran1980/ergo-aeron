# ergo-aeron

[![Crates.io](https://img.shields.io/crates/v/ergo-aeron)](https://crates.io/crates/ergo-aeron)
[![CI](https://github.com/mimran1980/ergo-aeron/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/mimran1980/ergo-aeron/actions/workflows/ci.yml)
[![API Docs](https://docs.rs/ergo-aeron/badge.svg)](https://docs.rs/ergo-aeron/)
[![Book](https://img.shields.io/badge/book-mimran1980.github.io%2Fergo--aeron-blue)](https://mimran1980.github.io/ergo-aeron/)

ergo-aeron sends messages between threads, programs and hosts, through shared memory or UDP. It is a Rust library over
the C code of [Aeron](https://github.com/real-logic/aeron): its client, its Archive client and its media driver.
This release contains Aeron 1.54.4.

- **Easy to install:** you need only Rust. No CMake, C compiler or libclang.
- **No Java to install or build,** not even from source. You need it only to run Aeron's Archive, which is a Java program.
- **One crate:** Cargo features add the Archive client and the media driver.
- **Builds offline:** Aeron comes compiled, in ordinary crates. No build script downloads anything.
- **Nothing extra to ship:** Aeron's C code is linked into your program.
- **Low latency:** sending and polling take no lock, count no references and allocate nothing.
- **Safe Rust** for everyday calls, and errors that you can match on.
- **Linux, macOS (Apple silicon) and Windows.**

For production:

- **[Build Aeron from source](https://mimran1980.github.io/ergo-aeron/BUILD.html#building-from-source)** for the CPU you
  deploy on. You need CMake and a C and C++ compiler, but no Java.
- **[Turn on cross-language LTO](https://mimran1980.github.io/ergo-aeron/docs/cross-language-lto.html)** on Linux. It puts
  Aeron's C functions inside your Rust code, so each message costs fewer instructions. You need Clang and lld.
- **Install Java 17 or later only where you run the Archive.** Programs that connect to it need no Java.

**[Read the book](https://mimran1980.github.io/ergo-aeron/)** for guides, examples and tuning · [API reference](https://docs.rs/ergo-aeron/) · [Examples](https://github.com/mimran1980/ergo-aeron/blob/main/ergo-aeron/examples/README.md)

You need these words to start:

- A **publication** sends messages. A **subscription** receives them.
- A **channel** says how messages travel. `aeron:ipc` is shared memory on one host, called IPC.
  `aeron:udp?endpoint=10.0.0.5:40123` is UDP to that address.
- A **stream ID** is a number that you choose. A subscription receives from the publications that have
  the same channel and stream ID.
- The **media driver** moves the messages. Each host runs one, as its own program or inside yours.
- The **Archive** is an optional server that records streams to disk and replays them.

**ergo-aeron is an independent fork of [rusteron](https://github.com/gsrxyz/rusteron), by its main developer.** I started
rusteron as a personal project and stayed its main developer while I worked at GSR. I now continue that work here,
independently of GSR ([history](#history)).

Most method names and signatures are the same.
If rusteron works for you and building with CMake and Java is no trouble, you can stay on it.
[Compare the two](https://mimran1980.github.io/ergo-aeron/docs/migrating_from_rusteron.html#should-you-move).

## Install

You need Rust 1.95 or later, on Apple silicon, x86-64 Linux, ARM64 Linux or x86-64 Windows. For a first try, enable
the media driver as well:

```toml
[dependencies]
ergo-aeron = { version = "0.1", features = ["media-driver"] }
```

[Supported targets](https://mimran1980.github.io/ergo-aeron/BUILD.html#supported-targets) has the exact list.

## Send your first message

Put this in `src/main.rs` and run `cargo run`. It starts a media driver, sends one message through shared
memory and prints `received hello`.

```rust
use ergo_aeron::prelude::*;
use ergo_aeron::testing::EmbeddedDriver;
use std::time::{Duration, Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // A media driver inside this program, for tests and first steps
    let driver = EmbeddedDriver::launch()?;
    let client = Aeron::connect_dir(driver.dir())?;

    // These two wait for the driver's answer. That is fine here, before the loop
    let timeout = Duration::from_secs(5);
    let subscription = client.add_subscription(c"aeron:ipc", 1001, timeout)?;
    let publication = client.add_publication(c"aeron:ipc", 1001, timeout)?;

    let mut idle = BackoffIdleStrategy::new();

    // Aeron can refuse a message, for example while no subscriber is connected. Then try again
    let start = Instant::now();
    while let Err(error) = publication.offer(b"hello") {
        if !error.is_retryable() || start.elapsed() > timeout {
            return Err(error.into());
        }
        idle.idle(0);
    }

    let start = Instant::now();
    let mut received = String::new();
    while received.is_empty() && start.elapsed() < timeout {
        let fragments = subscription.poll_fragments(
            |message, _header| received = String::from_utf8_lossy(message).into_owned(),
            10,
        )?;
        idle.idle(fragments);
    }
    if received.is_empty() {
        return Err("no message arrived".into());
    }
    println!("received {received}");
    Ok(())
}
```

- `connect_dir`, `add_subscription` and `add_publication` block until the driver answers. Call them at start-up, before
  your loop.
- `offer` and `poll_fragments` never wait. Call them in a loop.
- `idle` is an **idle strategy**: it decides how the loop waits. This one waits a little longer each time. On a dedicated
  core, use `BusySpinIdleStrategy`, which never sleeps.
- In a Docker container, run it with `docker run --shm-size=512m`: the default 64 MB of shared memory is too small.

### Longer messages

A message of up to `publication.max_payload_length()?` bytes (1,376 by default) arrives as one **fragment**. So
`poll_fragments` gives you whole messages when yours are never longer. For longer ones, poll through an assembler:

```rust
use ergo_aeron::prelude::*;
use std::time::{Duration, Instant};

/// The next message, or `None` when none arrives within `timeout`.
fn receive_long(
    subscription: &AeronSubscription,
    assembler: &mut AeronFragmentClosureAssembler,
    timeout: Duration,
) -> Result<Option<Vec<u8>>, AeronCError> {
    let mut idle = BackoffIdleStrategy::new();
    let mut received = None;
    let start = Instant::now();
    while received.is_none() && start.elapsed() < timeout {
        // A limit of 1, so that one call never takes more than one message
        let fragments = assembler.poll(subscription, |message, _header| received = Some(message.to_vec()), 1)?;
        idle.idle(fragments);
    }
    Ok(received)
}
```

Create one assembler with `AeronFragmentClosureAssembler::new()?` per subscription and pass the same one each time,
because it holds the first part of a message. A short message goes straight to your closure, so the assembler costs
next to nothing for it.

## Where to go next

| You want to | Read |
| --- | --- |
| Send and receive in a real program | [Send and receive](https://mimran1980.github.io/ergo-aeron/docs/client.html) |
| Send SBE messages without a copy | [Send SBE messages](https://mimran1980.github.io/ergo-aeron/docs/sbe.html) |
| Record a stream and replay it | [Archive](https://mimran1980.github.io/ergo-aeron/docs/archive.html) |
| Run the media driver as its own program | [Media driver](https://mimran1980.github.io/ergo-aeron/docs/media-driver.html) |
| Find out why messages do not arrive | [Debug and monitor](https://mimran1980.github.io/ergo-aeron/docs/debug-and-monitor.html) |
| Look up a type or method | [API reference](https://mimran1980.github.io/ergo-aeron/api/) |
| Move from rusteron | [Migration guide](https://mimran1980.github.io/ergo-aeron/docs/migrating_from_rusteron.html) |
| Run an example program | [List of examples](https://github.com/mimran1980/ergo-aeron/blob/main/ergo-aeron/examples/README.md) |
| Report a problem or send a change | [Contributing](https://github.com/mimran1980/ergo-aeron/blob/main/CONTRIBUTING.md) |

## Crates that work with ergo-aeron

They have their own repository, [ergon](https://github.com/mimran1980/ergon), and need Rust 1.99 or later:

| Crate | What it does | Read |
| --- | --- | --- |
| [ergo-sbe](https://crates.io/crates/ergo-sbe) | Turns an SBE schema into Rust types that read and write messages in place | [Book](https://mimran1980.github.io/ergon/sbe/getting-started.html), [API](https://docs.rs/ergo-sbe) |
| [ergo-aeron-tools](https://crates.io/crates/ergo-aeron-tools) | Shows what a media driver and an Archive are doing, in a terminal or a script | [Book](https://mimran1980.github.io/ergon/ergo-aeron-tools/overview.html), [API](https://docs.rs/ergo-aeron-tools) |
| [ergo-aeron-cluster](https://crates.io/crates/ergo-aeron-cluster) | A client of Aeron Cluster | [Book](https://mimran1980.github.io/ergon/cluster/overview.html), [API](https://docs.rs/ergo-aeron-cluster) |

## Go to production

1. Run the driver as [its own program](https://mimran1980.github.io/ergo-aeron/docs/media-driver.html#the-aeronmd-and-media_driver-programs),
   so that it survives a restart of your application.
2. Decide what your program does when [the driver stops](https://mimran1980.github.io/ergo-aeron/docs/failure-recovery.html).
   The client closes, and your program must connect again or end.
3. If you may not lose a message, record the stream and follow the
   [rules to resume](https://mimran1980.github.io/ergo-aeron/docs/client-guide.html#resume-without-losing-messages).
4. Give each busy thread its own core, and touch the memory before trading starts. The
   [tuning page](https://mimran1980.github.io/ergo-aeron/docs/tuning_x86_64_linux.html) has the settings.
   For Kubernetes, start from the [complete pod](https://mimran1980.github.io/ergo-aeron/docs/kubernetes.html).
5. [Build Aeron from source](https://mimran1980.github.io/ergo-aeron/BUILD.html#building-from-source) for the CPU you deploy on,
   with the `vendored` feature. On Linux, add
   [cross-language LTO](https://mimran1980.github.io/ergo-aeron/docs/cross-language-lto.html), which puts Aeron's C functions inside your Rust code.
6. Watch the driver's counters (such as bytes sent), its errors and its losses with
   [`aeron-stat`](https://mimran1980.github.io/ergo-aeron/docs/media-driver.html#read-driver-statistics), or with the
   terminal view of [`ergo-aeron-tools`](https://mimran1980.github.io/ergo-aeron/docs/debug-and-monitor.html).

## Features

| Cargo feature | What it adds |
| --- | --- |
| `client` (default) | Publications, subscriptions, counters and channels |
| `archive` | Recording, replay, replication and persistent subscriptions |
| `media-driver` | A media driver inside your program, and Rust extensions for it |
| `internals` | Methods for C functions that Aeron keeps to itself, such as those for sockets, files, URI parsing and threads. Aeron can change them in any version. If the compiler cannot find a method that the [API documentation](https://docs.rs/ergo-aeron) has, enable this |
| `vendored` | Aeron compiled from its source, which is in the crate |
| `test-loss` | Packet loss that you control, for tests. Needs a C compiler |
| `strict-lifecycle` | For tests: a panic when you forget an explicit close |
| `backtrace`, `extra-logging`, `log-c-bindings` | Logs of errors, resource lifetimes and native calls. Leave them off in production, because they can log every message |
| `examples` | What some examples of this repository need |

## Design goals

- **As safe and as cheap as Aeron's Java and C++ clients.** Rust's compiler checks what it can. ergo-aeron adds no
  run-time checks, locks or copies that those clients do not have.
- **Calls go straight to Aeron's C code.** If that code accepts something invalid, the fix belongs in
  [Aeron](https://github.com/aeron-io/aeron/issues), so that every client gets it.
- **Aeron's own rules are written down**, such as not to poll an image from inside a poll of the same image.
- **Aeron's names are kept**, so Aeron's own documentation applies.

## History

ergo-aeron is an independent fork of [rusteron](https://github.com/gsrxyz/rusteron). I started rusteron in October 2024
as a personal project. [GSR](https://www.gsr.io) then sponsored and maintained it as open source, and I carried on as its
main developer while I worked there. [Its README](https://github.com/gsrxyz/rusteron#readme) says that rusteron has run
in production at GSR since the beginning of 2025.

I now continue that work in ergo-aeron, an independent project that keeps rusteron's full history. It is not affiliated
with GSR or endorsed by it.

## Thanks

- [GSR](https://www.gsr.io), for sponsoring rusteron and keeping it open source, and everyone who contributed to it there
  and from the community.
- [@bspeice](https://github.com/bspeice), for the original [libaeron-sys](https://github.com/bspeice/libaeron-sys).
- The [Aeron](https://github.com/aeron-io/aeron) community.

## License

MIT or Apache-2.0, as you choose.
