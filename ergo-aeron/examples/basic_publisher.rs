//! # Basic publisher
//!
//! Port of Aeron's `basic_publisher.c` / `BasicPublisher.java`: publish messages on a
//! channel+stream until interrupted. Shows the typed-offer retry pattern. Retry the
//! retryable errors (back-pressure / admin action / not-connected) and stop on fatal ones.
//!
//! Run standalone against [`basic_subscriber`]:
//!
//! ```bash
//! cargo run --release --features examples --example basic_publisher
//! ```

use ergo_aeron::testing::EmbeddedDriver;
use ergo_aeron::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const CHANNEL: &std::ffi::CStr = c"aeron:udp?endpoint=localhost:40123";
const STREAM_ID: i32 = 10;
const MESSAGE: &[u8] = b"Hello World! ";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let running = Arc::new(AtomicBool::new(true));
    let r = running.clone();
    let _ = ctrlc::set_handler(move || r.store(false, Ordering::SeqCst));

    let driver = EmbeddedDriver::launch()?;
    let aeron = Aeron::connect_dir(driver.dir())?;

    // Blocks until the driver answers. That is fine at start-up, before the loop
    let publication = aeron.add_publication(CHANNEL, STREAM_ID, Duration::from_secs(5))?;
    println!("publishing to {} on stream id {STREAM_ID}", CHANNEL.to_str()?);

    let mut count: u64 = 0;
    let mut idle = BackoffIdleStrategy::new();
    let mut next_message = Instant::now();
    while running.load(Ordering::SeqCst) {
        let mut work = 0;
        // One message every 100 ms. The loop does not sleep in between, so it can do other work
        if Instant::now() >= next_message {
            let mut buf = MESSAGE.to_vec();
            buf.extend_from_slice(count.to_string().as_bytes());
            // offer() returns Ok(position) or a typed AeronOfferError.
            match publication.offer(&buf) {
                Ok(_pos) => {
                    count += 1;
                    next_message = Instant::now() + Duration::from_millis(100);
                    work = 1;
                }
                // Offer it again on the next pass
                Err(e) if e.is_retryable() => {}
                Err(e) => return Err(format!("publication gone: {e}").into()),
            }
        }
        idle.idle(work);
    }

    println!("published {count} messages; shutting down");
    drop(publication);
    drop(aeron);
    Ok(())
}
