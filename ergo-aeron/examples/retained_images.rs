//! # Retained images
//!
//! The lifecycle of an image handle kept beyond a poll: `for_each_image` lends each
//! image for one call, `image_by_session_id` retains one, which is polled directly,
//! stays valid after its publisher goes (`is_closed` turns true), and is dropped before the
//! subscription closes.
//!
//! ```bash
//! cargo run --release --example retained_images
//! ```

use ergo_aeron::testing::EmbeddedDriver;
use ergo_aeron::*;
use std::time::{Duration, Instant};

const STREAM_ID: i32 = 1201;
const MESSAGES: usize = 5;

/// Offers `message`, trying again for up to 5 s while the publication refuses it.
fn offer(publication: &AeronPublication, message: &[u8]) -> Result<i64, AeronOfferError> {
    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    loop {
        match publication.offer(message) {
            Err(e) if e.is_retryable() && start.elapsed() < Duration::from_secs(5) => idle.idle(0),
            outcome => return outcome,
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let driver = EmbeddedDriver::launch()?;
    let aeron = Aeron::connect_dir(driver.dir())?;

    // the image passed here is valid only during the call; retain one from the subscription
    let on_available = SharedHandler::new_shared(|_sub: &AeronSubscriptionLent<'_>, image: &AeronImageLent<'_>| {
        if let Ok(constants) = image.get_constants() {
            println!(">> image available: session {}", constants.session_id());
        }
    });
    // callbacks run on the conductor thread: a lent image offers constants and status, not polls
    let on_unavailable = SharedHandler::new_shared(|_sub: &AeronSubscriptionLent<'_>, image: &AeronImageLent<'_>| {
        println!("<< image unavailable, end of stream: {}", image.is_end_of_stream());
    });
    // Both calls block until the driver answers. That is fine at start-up, before the loops
    let subscription = aeron
        .async_add_subscription_with_handlers(AERON_IPC_STREAM, STREAM_ID, Some(&on_available), Some(&on_unavailable))?
        .poll_blocking(Duration::from_secs(5))?;
    let publication = aeron
        .async_add_publication(AERON_IPC_STREAM, STREAM_ID)?
        .poll_blocking(Duration::from_secs(5))?;

    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    let image = loop {
        if let Some(image) = subscription.image_by_session_id(publication.session_id()) {
            break image;
        }
        if start.elapsed() > Duration::from_secs(5) {
            return Err("the publication's image never appeared".into());
        }
        idle.idle(0);
    };
    println!("retained the image of session {}", publication.session_id());

    // Aeron retains each image for the closure only
    subscription.for_each_image(|img| println!("for_each_image: image at position {}", img.position()));

    for i in 0..MESSAGES {
        let message = format!("message {i}");
        offer(&publication, message.as_bytes())?;
    }

    // poll the retained image directly, as a subscription poll would
    let mut received = 0;
    let start = Instant::now();
    while received < MESSAGES {
        if start.elapsed() > Duration::from_secs(5) {
            return Err(format!("read only {received} of {MESSAGES} messages").into());
        }
        let fragments = image.poll_fragments(|_message, _header| {}, 10)?;
        received += fragments as usize;
        idle.idle(fragments);
    }
    println!(
        "image.poll_fragments read {received} messages, to position {}",
        image.position()
    );

    drop(publication);
    let start = Instant::now();
    while !image.is_closed() {
        if start.elapsed() > Duration::from_secs(30) {
            return Err("the image did not close after its publisher went".into());
        }
        // the client's conductor delivers the unavailable-image callback
        idle.idle(0);
    }
    let after_close = image.poll_fragments(|_, _| {}, 10)?;
    println!(
        "publisher gone: the retained handle is still valid, is_closed() is true, a poll read {after_close} fragments"
    );

    // a handle must not be used after the subscription closes, so release it first
    drop(image);
    subscription.close()?;
    println!("dropped the image handle, then closed the subscription");
    Ok(())
}
