//! # Replay merge for late-joiner catch-up
//!
//! Port of Aeron's `ReplayMergeSubscriber` sample: a subscriber that starts *after* the
//! stream began replays the recorded history from the archive and, once it has caught up,
//! **merges onto the live multicast/MDC stream** (`is_merged`, `is_live_added`).
//! This is the standard late-joiner pattern for market-data / order-flow feeds.
//!
//! Flow: publisher on an MDC channel → archive records it (remote source) → late joiner
//! drives an [`AeronArchiveReplayMerge`] over a manual-control subscription.
//!
//! Requires `java` on PATH (an embedded Java Archive is started for you). Outside the repository,
//! set `ERGO_AERON_ARCHIVE_JAR` to an `aeron-all` jar.
//!
//! ```bash
//! cargo run --release --features archive,media-driver --example replay_merge
//! ```

use ergo_aeron::testing::{EmbeddedArchiveMediaDriverProcess, find_unused_udp_ports};
use ergo_aeron::*;
use std::time::{Duration, Instant};

const STREAM_ID: i32 = 1042;
const HISTORY_MESSAGES: u64 = 10_000;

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
    let [
        req_port,
        resp_port,
        events_port,
        control_port,
        recording_port,
        live_port,
    ] = find_unused_udp_ports(9400).ok_or("no free UDP ports")?;
    let control_endpoint = format!("localhost:{control_port}");
    let process = EmbeddedArchiveMediaDriverProcess::start_in(
        "target/aeron",
        "target/aeron",
        &format!("aeron:udp?endpoint=localhost:{req_port}"),
        &format!("aeron:udp?endpoint=localhost:{resp_port}"),
        &format!("aeron:udp?endpoint=localhost:{events_port}"),
    )?;

    let aeron = Aeron::connect_dir(process.aeron_dir())?;

    let archive_context = process.archive_context(&aeron)?;
    // ANCHOR: two_connections
    archive_context.set_recording_signal_consumer(Some(|signal: &AeronArchiveRecordingSignalRef| {
        println!("recording {}: {:?}", signal.recording_id(), signal.signal());
    }))?;
    // `connect` blocks. That is fine at start-up, before your loop.
    // Starts the recording and receives its signals
    let archive = archive_context.connect(Duration::from_secs(20))?;
    // Only for the merge, which drops the signals that arrive on its connection
    let merge_archive = archive_context.connect(Duration::from_secs(20))?;
    // ANCHOR_END: two_connections
    println!("connected to archive");

    // Publisher on an MDC (multi-destination-cast) channel, recorded remotely
    let publication = aeron.add_publication(
        &cformat!("aeron:udp?control={control_endpoint}|control-mode=dynamic|term-length=65536"),
        STREAM_ID,
        Duration::from_secs(5),
    )?;
    let session_id = publication.session_id();
    archive.start_recording(
        &cformat!("aeron:udp?endpoint=localhost:{recording_port}|control={control_endpoint}|session-id={session_id}"),
        STREAM_ID,
        SourceLocation::Remote,
        AutoStop::Enabled,
    )?;

    // The Archive joins over the network. What you send before that is not recorded, so look for the
    // recording on each pass of the loop until it is there
    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    let recording = loop {
        let work = archive.do_work()?;
        if let Some(recording) = archive.poll_for_recording(STREAM_ID, session_id)? {
            break recording;
        }
        if start.elapsed() > Duration::from_secs(10) {
            return Err("the Archive does not record the stream".into());
        }
        idle.idle(work);
    };

    // Publish the history on this thread as fast as flow control allows.
    let mut published = 0u64;
    while published < HISTORY_MESSAGES {
        let message = format!("message-{published}");
        offer(&publication, message.as_bytes())?;
        published += 1;
    }
    println!("{HISTORY_MESSAGES} historical messages recorded; late joiner starting");

    // The late joiner: replay history, then merge onto the live stream

    let mut subscription = aeron.add_subscription(
        &cformat!("aeron:udp?control-mode=manual|session-id={session_id}"),
        STREAM_ID,
        Duration::from_secs(5),
    )?;
    let replay_merge = AeronArchiveReplayMerge::new(
        &mut subscription,
        merge_archive,
        &cformat!("aeron:udp?session-id={session_id}"),
        c"aeron:udp?endpoint=localhost:0", // replay destination (ephemeral)
        &cformat!("aeron:udp?endpoint=localhost:{live_port}|control={control_endpoint}"),
        recording.recording_id(),
        0,                       // start position: from the beginning
        Duration::from_secs(10), // give up after this long without progress
    )?;

    // ANCHOR: merge_loop
    let mut received = 0u64;
    // Choose the time you allow for the whole replay
    let mut deadline = Instant::now() + Duration::from_secs(60);
    let mut live_added = false;
    while !replay_merge.is_merged() {
        if !live_added && replay_merge.is_live_added() {
            live_added = true;
            // The replay has caught up, so the live stream should join soon
            deadline = deadline.min(Instant::now() + Duration::from_secs(10));
        }
        if Instant::now() > deadline {
            return Err("the merge did not finish in time".into());
        }
        // the live stream goes on while the joiner catches up
        publish_live(&publication, &recording, &mut published)?;
        // recording signals arrive on the other connection
        archive.do_work()?;
        // A failed merge and Archive errors arrive as Err here
        let work = replay_merge.poll_fragments(|_buf, _hdr| received += 1, 256)?;
        idle.idle(work);
    }
    // ANCHOR_END: merge_loop
    assert!(replay_merge.is_live_added());
    println!("merged onto live after {received} replayed messages (published so far: {published})");

    // Release the borrow before polling the live stream directly.
    drop(replay_merge);
    let mut live_received = 0u64;
    let start = Instant::now();
    while live_received < 1_000 && start.elapsed() < Duration::from_secs(10) {
        let published_before = published;
        publish_live(&publication, &recording, &mut published)?;
        let polled = subscription.poll_fragments(|_buf, _hdr| live_received += 1, 256)?;
        // Back off only when neither the publish nor the poll made progress
        idle.idle(polled + i32::from(published != published_before));
    }
    assert!(live_received >= 1_000, "expected live traffic after the merge");
    println!("received {live_received} further messages live; replay-merge complete");

    drop(subscription);
    Ok(())
}

/// Offers the next live message once the archiver has recorded everything published so far,
/// so it stays caught up; does nothing until then.
fn publish_live(
    publication: &AeronPublication,
    recording: &RecordingProgress,
    published: &mut u64,
) -> Result<(), Box<dyn std::error::Error>> {
    match recording.check()? {
        RecordingState::Recording(recorded) if recorded >= publication.position() => {}
        RecordingState::Recording(_) => return Ok(()),
        // a stopped recording never catches up
        ended => return Err(format!("recording {}: {ended:?}", recording.recording_id()).into()),
    }
    match publication.offer(format!("message-{published}").as_bytes()) {
        Ok(_) => *published += 1,
        Err(e) if e.is_retryable() => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}
