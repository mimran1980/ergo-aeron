//! # Record and Replay example
//!
//! Ports Aeron's `RecordedBasicPublisher` + `ReplayedBasicSubscriber`: record a stream to the
//! Aeron Archive, then replay it from the start. It does one thing after the other, as a tool can.
//! The `non_blocking_recording` example does it in the loop of a service.
//!
//! Requires a running Aeron **Java** Archive. This example starts one for you via the
//! `ergo_aeron::testing` harness, so `java` must be on `PATH`. In the repository checkout the
//! harness builds the jars on first run; elsewhere, set `ERGO_AERON_ARCHIVE_JAR` to an `aeron-all` jar.
//!
//! ```bash
//! cargo run --release --features archive,media-driver --example record_and_replay
//! ```
//!
//! See the [Archive guide](https://github.com/mimran1980/ergo-aeron/blob/main/docs/archive-guide.md) and the upstream sample
//! <https://github.com/aeron-io/aeron/tree/main/aeron-samples/src/main/java/io/aeron/samples/archive>.

use ergo_aeron::testing::{EmbeddedArchiveMediaDriverProcess, find_unused_udp_ports};
use ergo_aeron::*;
use std::time::{Duration, Instant};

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

// ANCHOR: find_recording
/// Looks for the recording of `publication` until the Archive records it.
fn find_recording(
    archive: &AeronArchive,
    publication: &AeronPublication,
    timeout: Duration,
) -> Result<RecordingProgress, Box<dyn std::error::Error>> {
    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    loop {
        // Returns the error of an Archive that cannot record
        let work = archive.do_work()?;
        // Looks once, and never waits
        if let Some(recording) = archive.poll_for_recording(publication.stream_id(), publication.session_id())? {
            return Ok(recording);
        }
        if start.elapsed() > timeout {
            return Err("the Archive does not record the stream".into());
        }
        idle.idle(work);
    }
}
// ANCHOR_END: find_recording

// ANCHOR: recording_progress
/// Checks the recording until the Archive has everything up to `position`.
fn wait_until_recorded(
    recording: &RecordingProgress,
    position: i64,
    timeout: Duration,
) -> Result<(), Box<dyn std::error::Error>> {
    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    loop {
        match recording.check()? {
            RecordingState::Recording(recorded) if recorded >= position => return Ok(()),
            RecordingState::Recording(_) if start.elapsed() < timeout => idle.idle(0),
            state => return Err(format!("the recording did not reach position {position}: {state:?}").into()),
        }
    }
}
// ANCHOR_END: recording_progress

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // ANCHOR: start_archive
    // Start the Java Archive. It gets a new directory inside each of the first two paths.
    let [req_port, resp_port, events_port] = find_unused_udp_ports(9000).ok_or("no free UDP ports")?;
    let process = EmbeddedArchiveMediaDriverProcess::start_in(
        "target/aeron",
        "target/aeron",
        &format!("aeron:udp?endpoint=localhost:{req_port}"),
        &format!("aeron:udp?endpoint=localhost:{resp_port}"),
        &format!("aeron:udp?endpoint=localhost:{events_port}"),
    )?;

    // Connect a client to the Archive's media driver, then to the Archive.
    let aeron = Aeron::connect_dir(process.aeron_dir())?;
    let archive_context = process.archive_context(&aeron)?;
    let archive = archive_context.connect(Duration::from_secs(20))?;
    // ANCHOR_END: start_archive
    println!("connected to archive");

    // ANCHOR: record
    // Start recording, look until the Archive has joined the stream, then publish.
    // `start_recording` and `add_publication` block. That is fine at start-up, before your loop.
    let channel = "aeron:ipc";
    let stream_id = 4001;
    let timeout = Duration::from_secs(10);
    archive.start_recording(
        &cformat!("{channel}"),
        stream_id,
        SourceLocation::Local,
        AutoStop::Enabled,
    )?;
    let publication = aeron.add_publication(&cformat!("{channel}"), stream_id, timeout)?;
    let recording = find_recording(&archive, &publication, timeout)?;

    const MSG_COUNT: usize = 50;
    let mut published_position = 0;
    for i in 0..MSG_COUNT {
        let msg = format!("message-{i}");
        published_position = offer(&publication, msg.as_bytes())?;
    }
    // ANCHOR_END: record
    println!("published {MSG_COUNT} messages");

    // ANCHOR: wait_until_recorded
    // Wait until the Archive holds everything that was offered.
    wait_until_recorded(&recording, published_position, timeout)?;
    // ANCHOR_END: wait_until_recorded
    println!("recorded {MSG_COUNT} messages");

    // ANCHOR: replay
    // Replay from the start to a stream of its own. By default the replay ends at the recorded position.
    // `start_replay` and `add_subscription` block, so call them before the loop that reads.
    let replay_stream_id = 4002;
    let replay_params = AeronArchiveReplayParams::builder().position(0).build()?;
    let replay_session_id = archive.start_replay(
        recording.recording_id(),
        &cformat!("{channel}"),
        replay_stream_id,
        &replay_params,
    )?;
    let replay_channel = ChannelUri::add_session_id(channel, replay_session_id.image_session_id()).into_c_string();
    let replay_sub = aeron.add_subscription(&replay_channel, replay_stream_id, Duration::from_secs(10))?;

    // These messages fit in one fragment each, so every call of the closure is a whole message.
    let mut received = 0usize;
    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    while received < MSG_COUNT && start.elapsed() < Duration::from_secs(20) {
        let fragments = replay_sub.poll_fragments(|_message, _header| received += 1, 100)?;
        idle.idle(fragments);
    }
    // ANCHOR_END: replay
    println!("replayed {received}/{MSG_COUNT} messages");

    if received < MSG_COUNT {
        return Err(format!("only received {received} of {MSG_COUNT} replayed messages").into());
    }
    Ok(())
}
