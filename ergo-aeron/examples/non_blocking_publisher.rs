//! # Non-blocking publisher
//!
//! Companion to [`basic_publisher`]. Adds a publication without blocking the thread.
//! [`Aeron::add_publication`] and [`poll_blocking`] wait with backoff on the calling thread.
//!
//! This example drives the async poller's [`poll()`](AeronAsyncAddPublication::poll) from a
//! hand-written loop, interleaving other work while the publication comes up. The same shape
//! applies to subscriptions (`async_add_subscription` + `poll()`) and to the archive client, as the
//! `non_blocking_recording` example shows.
//!
//! Run it:
//!
//! ```bash
//! cargo run --release --features examples --example non_blocking_publisher
//! ```
//!
//! [`add_publication`]: Aeron::add_publication
//! [`poll_blocking`]: AeronAsyncAddPublication::poll_blocking

use ergo_aeron::testing::EmbeddedDriver;
use ergo_aeron::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const CHANNEL: &std::ffi::CStr = c"aeron:udp?endpoint=localhost:40124";
const STREAM_ID: i32 = 11;
const MESSAGE: &[u8] = b"Hello World! ";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let running = Arc::new(AtomicBool::new(true));
    let r = running.clone();
    let _ = ctrlc::set_handler(move || r.store(false, Ordering::SeqCst));

    let driver = EmbeddedDriver::launch()?;
    let aeron = Aeron::connect_dir(driver.dir())?;

    // Non-blocking publication setup
    // `add_publication(.., timeout)` would block here until the publication is ready.
    // Instead we take the async poller and drive it ourselves, so the thread is free to do
    // other things while the driver sets up the publication.
    let start = Instant::now();
    let poller = aeron.async_add_publication(CHANNEL, STREAM_ID)?;
    let mut idle = BackoffIdleStrategy::new();
    let publication = loop {
        if let Some(publication) = poller.poll()? {
            break publication;
        }
        if start.elapsed() > Duration::from_secs(5) {
            return Err("timed out waiting for publication".into());
        }
        // While the publication is coming up we can service other work instead of blocking,
        // such as other subscriptions, timers, a duty cycle or telemetry
        idle.idle(do_other_work());
    };
    println!("publishing to {} on stream id {STREAM_ID}", CHANNEL.to_str()?);

    // Publication duty cycle: one message every 100 ms, with a timer and not a sleep
    let mut count: u64 = 0;
    let mut next_message = Instant::now();
    idle.reset();
    while running.load(Ordering::SeqCst) {
        let mut work_count = 0;
        if Instant::now() >= next_message {
            let mut buf = MESSAGE.to_vec();
            buf.extend_from_slice(count.to_string().as_bytes());
            match publication.offer(&buf) {
                Ok(_pos) => {
                    count += 1;
                    next_message = Instant::now() + Duration::from_millis(100);
                    work_count = 1;
                }
                Err(e) if e.is_retryable() => {}
                Err(e) => return Err(format!("publication gone: {e}").into()),
            }
        }
        // Interleave the non-publication work with the publish loop.
        idle.idle(work_count + do_other_work());
    }

    println!("published {count} messages; shutting down");
    drop(publication);
    drop(aeron);
    Ok(())
}

/// Placeholder for whatever else your application does, such as servicing other
/// subscriptions, timers or telemetry. Return the number of work items processed.
fn do_other_work() -> i32 {
    0
}
