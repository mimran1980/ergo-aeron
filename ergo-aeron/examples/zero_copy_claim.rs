//! # Zero-copy claim
//!
//! Publishes by writing straight into the publication's term buffer with
//! `try_claim`, stamps each frame's reserved value with a send timestamp, and reads
//! the frame header fields on the subscriber side. One claim is dropped without a
//! commit: it is aborted, and the subscriber never sees it.
//!
//! ```bash
//! cargo run --release --example zero_copy_claim
//! ```

use ergo_aeron::testing::EmbeddedDriver;
use ergo_aeron::*;
use std::time::{Duration, Instant};

const STREAM_ID: i32 = 1101;
const MESSAGES: u64 = 10;
/// Written into the claim that is dropped, so a delivery of it would show up.
const ABORTED: u64 = u64::MAX;

// ANCHOR: claim_slot
const MESSAGE_LEN: usize = 16;

/// Claims a slot, retrying only the retryable errors.
fn claim_slot<'a>(
    publication: &'a AeronExclusivePublication,
    idle: &mut BackoffIdleStrategy,
) -> Result<AeronClaim<'a>, AeronOfferError> {
    let start = Instant::now();
    loop {
        match publication.try_claim(MESSAGE_LEN) {
            Ok(claim) => {
                idle.reset();
                return Ok(claim);
            }
            Err(e) if e.is_retryable() && start.elapsed() < Duration::from_secs(5) => idle.idle(0),
            Err(e) => return Err(e),
        }
    }
}
// ANCHOR_END: claim_slot

// ANCHOR: commit_claim
fn commit_claim(
    publication: &AeronExclusivePublication,
    idle: &mut BackoffIdleStrategy,
    seq: u64,
) -> Result<i64, Box<dyn std::error::Error>> {
    let mut claim = claim_slot(publication, idle)?;
    claim.data()[..8].copy_from_slice(&seq.to_le_bytes());
    claim.set_reserved_value(Aeron::nano_clock());
    Ok(claim.commit())
}
// ANCHOR_END: commit_claim

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let driver = EmbeddedDriver::launch()?;
    let aeron = Aeron::connect_dir(driver.dir())?;

    // Both calls block until the driver answers. That is fine at start-up, before the loops
    let subscription = aeron.add_subscription(AERON_IPC_STREAM, STREAM_ID, Duration::from_secs(5))?;
    let publication = aeron.add_exclusive_publication(AERON_IPC_STREAM, STREAM_ID, Duration::from_secs(5))?;

    let mut idle = BackoffIdleStrategy::new();
    for seq in 0..MESSAGES {
        if seq == MESSAGES / 2 {
            // no commit: the claim aborts on drop, and its slot becomes padding at once
            // rather than after the publication unblock timeout
            let mut dropped = claim_slot(&publication, &mut idle)?;
            dropped.data()[..8].copy_from_slice(&ABORTED.to_le_bytes());
            println!("dropped an uncommitted claim at position {}", dropped.position());
        }
        commit_claim(&publication, &mut idle, seq)?;
    }
    println!("committed {MESSAGES} claims, to position {}", publication.position());

    // Read the header in the callback and report after the loop: printing delays the next message.
    let mut received = Vec::with_capacity(MESSAGES as usize);
    let mut slowest = 0;
    let mut last_frame = None;
    let start = Instant::now();
    while received.len() < MESSAGES as usize {
        if start.elapsed() > Duration::from_secs(10) {
            return Err(format!("received only {} of {MESSAGES} messages", received.len()).into());
        }
        let fragments = subscription.poll_fragments(
            |buf, header| {
                slowest = slowest.max(Aeron::nano_clock() - header.reserved_value());
                last_frame = Some((
                    header.session_id(),
                    header.stream_id(),
                    header.term_id(),
                    header.term_offset(),
                    header.position(),
                ));
                received.push(buf.get(..8).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes));
            },
            10,
        )?;
        idle.idle(fragments);
    }

    let expected: Vec<_> = (0..MESSAGES).map(Some).collect();
    if received != expected {
        return Err(format!("expected {expected:?}, received {received:?}").into());
    }
    println!("received {MESSAGES} messages in order; the dropped claim was skipped as padding");
    println!("longest time from claim to receipt: {slowest} ns");
    println!("last frame (session, stream, term, offset, position): {last_frame:?}");
    Ok(())
}
