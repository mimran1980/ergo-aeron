//! # Multi-destination subscription (MDS)
//!
//! Port of Aeron's `basic_mds_subscriber.c`: one subscription in **manual control mode**
//! aggregates several transport destinations, here two UDP endpoints fed by two
//! independent publications. Typical uses are consuming redundant feeds (A/B arbitration)
//! or merging shards onto one polling loop.
//!
//! ```bash
//! cargo run --release --features archive,media-driver --example multi_destination_subscription
//! ```

use ergo_aeron::testing::{EmbeddedDriver, find_unused_udp_ports};
use ergo_aeron::*;
use std::collections::HashSet;
use std::time::{Duration, Instant};

// ANCHOR: manual_subscription
const STREAM_ID: i32 = 1003;

fn manual_subscription(
    aeron: &Aeron,
    port_a: u16,
    port_b: u16,
) -> Result<(AeronSubscription, std::ffi::CString, std::ffi::CString), AeronCError> {
    let mds_channel = {
        let builder = AeronUriStringBuilder::default();
        builder.media(Media::Udp)?.control_mode(ControlMode::Manual)?;
        builder.build()?
    };
    // This call and `add_destination` block until the driver answers. That is fine at start-up
    let subscription = aeron
        .async_add_subscription(&mds_channel, STREAM_ID)?
        .poll_blocking(Duration::from_secs(5))?;

    // Two independent feeds on their own endpoints.
    let destination_a = AeronUriStringBuilder::udp(&format!("127.0.0.1:{port_a}"))?.build()?;
    let destination_b = AeronUriStringBuilder::udp(&format!("127.0.0.1:{port_b}"))?.build()?;
    subscription.add_destination(&destination_a, Duration::from_secs(5))?;
    subscription.add_destination(&destination_b, Duration::from_secs(5))?;
    Ok((subscription, destination_a, destination_b))
}
// ANCHOR_END: manual_subscription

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
    // embedded media driver with RAII teardown (stops + joins on drop)
    let driver = EmbeddedDriver::launch()?;

    let aeron = Aeron::connect_dir(driver.dir())?;

    let [port_a, port_b] = find_unused_udp_ports(20200).ok_or("no free UDP ports")?;
    let (subscription, destination_a, destination_b) = manual_subscription(&aeron, port_a, port_b)?;
    println!("subscription aggregating {destination_a:?} + {destination_b:?}");

    let publication_a = aeron
        .async_add_publication(&destination_a, STREAM_ID)?
        .poll_blocking(Duration::from_secs(5))?;
    let publication_b = aeron
        .async_add_publication(&destination_b, STREAM_ID)?
        .poll_blocking(Duration::from_secs(5))?;

    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    while (!publication_a.is_connected() || !publication_b.is_connected()) && start.elapsed() < Duration::from_secs(10)
    {
        idle.idle(0);
    }
    assert!(
        publication_a.is_connected() && publication_b.is_connected(),
        "publications did not connect to the MDS destinations (a={}, b={})",
        publication_a.is_connected(),
        publication_b.is_connected()
    );

    // Publish distinct messages on each feed; both must arrive through the one subscription.
    for (publication, tag) in [(&publication_a, "feed-A"), (&publication_b, "feed-B")] {
        offer(publication, tag.as_bytes())?;
    }

    let mut seen: HashSet<String> = HashSet::new();
    let start = Instant::now();
    while seen.len() < 2 && start.elapsed() < Duration::from_secs(5) {
        let fragments = subscription.poll_fragments(
            |buf, _hdr| {
                seen.insert(String::from_utf8_lossy(buf).to_string());
            },
            16,
        )?;
        idle.idle(fragments);
    }
    assert!(
        seen.contains("feed-A") && seen.contains("feed-B"),
        "expected both feeds through the MDS subscription, got {seen:?}"
    );
    println!("both destinations delivered through one subscription: {seen:?}");

    drop(publication_a);
    drop(publication_b);
    drop(subscription);
    drop(aeron);
    Ok(())
}
