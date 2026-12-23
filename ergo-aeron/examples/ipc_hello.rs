//! Send one message through a media driver running in the default directory.
//! Start `cargo run -p ergo-aeron-driver --bin media_driver` first, then
//! run `cargo run --example ipc_hello` in another terminal.

// ANCHOR: publish_message
use ergo_aeron::prelude::*;
use std::time::{Duration, Instant};

pub fn publish_message(publication: &AeronPublication, data: &[u8]) -> Result<i64, AeronOfferError> {
    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    loop {
        match publication.offer(data) {
            Err(e) if e.is_retryable() && start.elapsed() < Duration::from_secs(5) => idle.idle(0),
            outcome => return outcome,
        }
    }
}
// ANCHOR_END: publish_message

// ANCHOR: ipc_hello
fn main() -> Result<(), Box<dyn std::error::Error>> {
    // These three calls block until the driver answers. Make them at start-up, before your loop
    let client = Aeron::connect_default()?;
    let timeout = Duration::from_secs(5);
    let subscription = client.add_subscription(c"aeron:ipc", 123, timeout)?;
    let publication = client.add_publication(c"aeron:ipc", 123, timeout)?;
    publish_message(&publication, b"hello")?;
    println!("received {}", receive_hello(&subscription, timeout)?);
    Ok(())
}
// ANCHOR_END: ipc_hello

// ANCHOR: poll_fragments
/// For messages that fit in one fragment.
pub fn receive_hello(
    subscription: &AeronSubscription,
    timeout: Duration,
) -> Result<String, Box<dyn std::error::Error>> {
    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    let mut received = String::new();
    while received.is_empty() && start.elapsed() < timeout {
        let fragments = subscription.poll_fragments(
            |message, _header| received = String::from_utf8_lossy(message).into_owned(),
            // One message, so that the next one stays for the next call
            1,
        )?;
        idle.idle(fragments);
    }
    if received.is_empty() {
        return Err("no message arrived".into());
    }
    Ok(received)
}
// ANCHOR_END: poll_fragments
