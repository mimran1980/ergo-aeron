//! # Basic subscriber
//!
//! Port of Aeron's `basic_subscriber.c` / `BasicSubscriber.java`: subscribe to a
//! channel+stream and count fragments until interrupted. The poll callback only counts,
//! because printing there would delay the next fragment. Shows per-subscription
//! image lifecycle handlers and the zero-allocation `poll_fragments`.
//!
//! Run standalone against [`basic_publisher`]:
//!
//! ```bash
//! cargo run --release --features examples --example basic_subscriber
//! ```

use ergo_aeron::testing::EmbeddedDriver;
use ergo_aeron::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const CHANNEL: &std::ffi::CStr = c"aeron:udp?endpoint=localhost:40123";
const STREAM_ID: i32 = 10;
const FRAGMENT_COUNT_LIMIT: usize = 10;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let running = Arc::new(AtomicBool::new(true));
    let r = running.clone();
    let _ = ctrlc::set_handler(move || r.store(false, Ordering::SeqCst));

    let driver = EmbeddedDriver::launch()?;
    let aeron = Aeron::connect_dir(driver.dir())?;

    // Image lifecycle handlers are per-subscription in the C API (unlike Java's
    // Context-level handlers). Each fires with the subscription + the new image.
    let on_avail = SharedHandler::new_shared(|_sub: &AeronSubscriptionLent<'_>, _image: &AeronImageLent<'_>| {
        println!(">> available image");
    });
    let on_unavail = SharedHandler::new_shared(|_sub: &AeronSubscriptionLent<'_>, _image: &AeronImageLent<'_>| {
        println!("<< unavailable image");
    });

    // Blocks until the driver answers. That is fine at start-up, before the loop
    let subscription = aeron.add_subscription_with_handlers(
        CHANNEL,
        STREAM_ID,
        Some(&on_avail),
        Some(&on_unavail),
        Duration::from_secs(5),
    )?;
    println!("subscribing to {} on stream id {STREAM_ID}", CHANNEL.to_str()?);

    let (mut received, mut bytes) = (0, 0);
    let mut idle = BackoffIdleStrategy::new();
    while running.load(Ordering::SeqCst) {
        // The closure gets raw fragments. Use an assembler for messages longer than one fragment.
        let fragments =
            subscription.poll_fragments(|fragment, _header| bytes += fragment.len(), FRAGMENT_COUNT_LIMIT)?;
        if fragments == 0 {
            aeron.check_open()?;
        }
        received += fragments;
        idle.idle(fragments);
    }

    println!("received {received} fragments, {bytes} bytes; shutting down");
    drop(subscription);
    drop(aeron);
    Ok(())
}
