//! # Survive every failure, without blocking the loop
//!
//! A service that records what it sends and reads it back, in one loop on one thread. This program
//! kills the Archive, and later the media driver and the Archive. The service makes again what has
//! gone, nothing more, and every message arrives once and in order.
//!
//! What is gone, and what do I make again?
//!
//! - `client.check_open()` fails: the client, and everything made from it.
//! - The Archive connection has gone: that connection, the publication and its recording.
//! - `RecordingProgress::check` says `Stopped`: the publication and its recording.
//! - A persistent subscription fails, or leaves the live stream: that subscription.
//! - `offer` returns `NotConnected`, `BackPressured` or `AdminAction`: nothing. Try later.
//!
//! If nothing moves for too long, end the process with an error. systemd or Kubernetes then starts it
//! again. The new process needs the saved state of the old one, or it refuses to go on.
//!
//! Copy `service.rs` and `retry.rs`, with `writer.rs` for the sending side and `reader.rs` for the
//! reading side. `servers.rs` only plays systemd.
//!
//! Needs `java` on `PATH`. Outside the repository, set `ERGO_AERON_ARCHIVE_JAR` to an `aeron-all` jar.
//! Takes about a minute, because Aeron's timeouts are 10 seconds.
//!
//! ```bash
//! cargo run --release --features archive,media-driver --example failure_recovery
//! ```
//!
//! See [when something fails](https://mimran1980.github.io/ergo-aeron/docs/failure-recovery.html).

#![forbid(unsafe_code)]

mod reader;
mod retry;
mod servers;
mod service;
mod writer;

use ergo_aeron::testing::find_unused_udp_ports;
use ergo_aeron::*;
use servers::{Server, Servers};
use service::{Service, Settings, Stream};
use std::error::Error;
use std::time::{Duration, Instant};

const MESSAGES: u64 = 50_000;
const BOTH: [Server; 2] = [Server::Driver, Server::Archive];

fn main() -> Result<(), Box<dyn Error>> {
    let [port] = find_unused_udp_ports(9900).ok_or("no free UDP port")?;
    let root = format!("target/aeron/{}_failure_recovery", Aeron::nano_clock());
    let mut servers = Servers::new(root.into(), port)?;
    let mut disasters = vec![(25_000, &BOTH[..]), (3_000, &BOTH[1..])];

    // ANCHOR: run
    let settings = Settings {
        aeron_dir: cformat!("{}", servers.aeron_dir()),
        archive_stream: 10,
        timeout: Duration::from_secs(10),
        give_up_after: Duration::from_secs(120),
    };
    // One stream. For a second one, add it to the list. The outbox holds an outage of 100 seconds
    let mut service = Service::new(settings, vec![Stream::new(5001, 100_000)]);
    let (mut sent, mut received) = (0, 0_u64);
    let mut next_message = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    while received < MESSAGES || service.streams[0].outbox.unrecorded() > 0 {
        // Read the clock once for each pass
        let now = Instant::now();
        // A new message each millisecond, also while the servers are away. A full outbox takes it later
        if sent < MESSAGES && now >= next_message && service.streams[0].outbox.push(b"a message").is_ok() {
            sent += 1;
            next_message += Duration::from_millis(1);
        }
        // An error ends the process, with exit code 1. This program starts afresh each time. If yours
        // must go on after that, save its streams: see `Stream`
        let work = service.poll(now, &mut |_stream_id, _message| received += 1)?;
        idle.idle(work + do_other_work());
        // ANCHOR_END: run

        servers.keep_running(&BOTH)?;
        if let Some((_, victims)) = disasters.pop_if(|(at, _)| received >= *at) {
            println!("after {received} messages: killing {victims:?}");
            for &victim in victims {
                servers.kill(victim)?;
            }
        }
    }
    let stream = &service.streams[0];
    println!(
        "{received} messages arrived. {:?}. Dropped {} repeats",
        stream.made, stream.inbox.repeats
    );
    Ok(())
}

/// The rest of your service. Returns how much work it did.
fn do_other_work() -> i32 {
    0
}
