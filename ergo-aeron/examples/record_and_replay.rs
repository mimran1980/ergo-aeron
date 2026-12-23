//! # Record and Replay example
//!
//! Ports Aeron's `RecordedBasicPublisher` + `ReplayedBasicSubscriber`: record a stream to the
//! Aeron Archive, then replay it from the start. Registration and publishing use
//! bounded waits and back off when a retry can succeed.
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
use std::thread::sleep;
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

// ANCHOR: recording_progress
/// Waits until the Archive has recorded `session_id` up to `position`, and returns the recording id.
fn wait_for_recording(
    client: &Aeron,
    archive: &AeronArchive,
    session_id: i32,
    position: i64,
    timeout: Duration,
) -> Result<i64, Box<dyn std::error::Error>> {
    let start = Instant::now();
    let mut progress = None;
    let mut idle = BackoffIdleStrategy::new();
    while start.elapsed() < timeout {
        match &progress {
            // The Archive allocates the counter a moment after the recording starts.
            None => {
                let counters = client.counters_reader();
                let archive_id = Some(archive.get_archive_id());
                progress = RecordingPos::find_counter_id_by_session(&counters, session_id, archive_id)
                    .and_then(|counter_id| RecordingProgress::new(client, counter_id).ok());
            }
            Some(progress) => match progress.check()? {
                RecordingState::Recording(recorded) if recorded >= position => return Ok(progress.recording_id()),
                RecordingState::Recording(_) => {}
                ended => return Err(format!("the recording ended before position {position}: {ended:?}").into()),
            },
        }
        idle.idle(0);
    }
    Err(format!("the recording did not reach position {position} in time").into())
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
    // Start recording, then publish.
    let channel = "aeron:ipc";
    let stream_id = 4001;
    archive.start_recording(
        &cformat!("{channel}"),
        stream_id,
        SourceLocation::Local,
        AutoStop::Enabled,
    )?;
    let publication = aeron.add_publication(&cformat!("{channel}"), stream_id, Duration::from_secs(10))?;

    const MSG_COUNT: usize = 50;
    let mut published_position = 0;
    for i in 0..MSG_COUNT {
        let msg = format!("message-{i}");
        published_position = offer(&publication, msg.as_bytes())?;
    }
    // ANCHOR_END: record
    println!("published {MSG_COUNT} messages");

    // Wait until the Archive holds everything that was offered.
    let timeout = Duration::from_secs(5);
    let recording_id = wait_for_recording(&aeron, &archive, publication.session_id(), published_position, timeout)?;
    println!("recorded {MSG_COUNT} messages");

    // ANCHOR: replay
    // Replay from the start to a stream of its own. By default the replay ends at the recorded position.
    let replay_stream_id = 4002;
    let replay_params = AeronArchiveReplayParams::builder().position(0).build()?;
    let replay_session_id =
        archive.start_replay(recording_id, &cformat!("{channel}"), replay_stream_id, &replay_params)?;
    let replay_channel = ChannelUri::add_session_id(channel, replay_session_id.image_session_id()).into_c_string();
    let replay_sub = aeron.add_subscription(&replay_channel, replay_stream_id, Duration::from_secs(10))?;

    // These messages fit in one fragment each, so every call of the closure is a whole message.
    let mut received = 0usize;
    let start = Instant::now();
    while received < MSG_COUNT && start.elapsed() < Duration::from_secs(20) {
        if replay_sub.poll_fragments(|_message, _header| received += 1, 100)? == 0 {
            sleep(Duration::from_millis(1));
        }
    }
    // ANCHOR_END: replay
    println!("replayed {received}/{MSG_COUNT} messages");

    if received < MSG_COUNT {
        return Err(format!("only received {received} of {MSG_COUNT} replayed messages").into());
    }
    Ok(())
}
