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
use std::time::Duration;

const CHANNEL: &std::ffi::CStr = c"aeron:udp?endpoint=localhost:40123";
const STREAM_ID: i32 = 10;
const MESSAGE: &[u8] = b"Hello World! ";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let running = Arc::new(AtomicBool::new(true));
    let r = running.clone();
    let _ = ctrlc::set_handler(move || r.store(false, Ordering::SeqCst));

    let driver = EmbeddedDriver::launch()?;
    let aeron = Aeron::connect_dir(driver.dir())?;

    let publication = aeron.add_publication(CHANNEL, STREAM_ID, Duration::from_secs(5))?;
    println!("publishing to {} on stream id {STREAM_ID}", CHANNEL.to_str()?);

    let mut count: u64 = 0;
    let mut idle = BackoffIdleStrategy::new();
    while running.load(Ordering::SeqCst) {
        let mut buf = MESSAGE.to_vec();
        buf.extend_from_slice(count.to_string().as_bytes());
        // offer() returns Ok(position) or a typed AeronOfferError.
        match publication.offer(&buf) {
            Ok(_pos) => {
                count += 1;
                idle.reset();
            }
            Err(e) if e.is_retryable() => {
                idle.idle(0);
                continue;
            }
            Err(e) => return Err(format!("publication gone: {e}").into()),
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    println!("published {count} messages; shutting down");
    drop(publication);
    drop(aeron);
    Ok(())
}
