//! # Recording replication (archive → archive)
//!
//! Port of Aeron's `RecordingReplicator` sample: a **destination** archive pulls a recording
//! from a **source** archive over the source's control channel (`archive.replicate(...)`).
//! This is the standard pattern for archive redundancy / promoting a backup.
//!
//! Flow: record + stop a stream on the source archive → ask the destination archive to
//! replicate it → wait until the destination's copy reaches the source's stop position.
//!
//! Requires `java` on PATH (two embedded Java Archives are started for you). Outside the repository,
//! set `ERGO_AERON_ARCHIVE_JAR` to an `aeron-all` jar.
//!
//! ```bash
//! cargo run --release --features archive,media-driver --example recording_replication
//! ```

use ergo_aeron::testing::{EmbeddedArchiveMediaDriverProcess, find_unused_udp_ports};
use ergo_aeron::*;
use std::thread::sleep;
use std::time::{Duration, Instant};

const STREAM_ID: i32 = 1060;
const MESSAGES: u64 = 10_000;

struct ArchiveInstance {
    aeron: Aeron,
    archive: AeronArchive,
    control_request_channel: String,
    _process: EmbeddedArchiveMediaDriverProcess,
    _contexts: AeronContext,
}

fn start_archive(name: &str, first_port: u16) -> Result<ArchiveInstance, Box<dyn std::error::Error>> {
    let [req_port, resp_port, events_port] = find_unused_udp_ports(first_port).ok_or("no free UDP ports")?;
    let control_request_channel = format!("aeron:udp?endpoint=localhost:{req_port}");
    let process = EmbeddedArchiveMediaDriverProcess::start_in(
        "target/aeron",
        "target/aeron",
        &control_request_channel,
        &format!("aeron:udp?endpoint=localhost:{resp_port}"),
        &format!("aeron:udp?endpoint=localhost:{events_port}"),
    )?;

    let aeron_context = AeronContext::new()?;
    aeron_context.set_dir(&cformat!("{}", process.aeron_dir()))?;
    let aeron = Aeron::new(&aeron_context)?;
    aeron.start()?;

    let archive = AeronArchive::connect(
        &aeron,
        process.control_request_channel(),
        process.control_response_channel(),
        Some(process.recording_events_channel()),
        Duration::from_secs(20),
    )?;
    println!("[{name}] archive up (control {control_request_channel})");
    Ok(ArchiveInstance {
        aeron,
        archive,
        control_request_channel,
        _process: process,
        _contexts: aeron_context,
    })
}

/// Offers `message`, trying again for up to 5 s while the publication refuses it.
fn offer(publication: &AeronExclusivePublication, message: &[u8]) -> Result<i64, AeronOfferError> {
    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    loop {
        match publication.offer(message) {
            Err(e) if e.is_retryable() && start.elapsed() < Duration::from_secs(5) => idle.idle(0),
            outcome => return outcome,
        }
    }
}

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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let src = start_archive("src", 9600)?;
    let dst = start_archive("dst", 9700)?;

    // 1. Record a finished stream on the SOURCE archive
    let subscription_id =
        src.archive
            .start_recording(AERON_IPC_STREAM, STREAM_ID, SourceLocation::Local, AutoStop::Disabled)?;
    let publication = src
        .aeron
        .async_add_exclusive_publication(AERON_IPC_STREAM, STREAM_ID)?
        .poll_blocking(Duration::from_secs(5))?;
    let mut stop_position = 0;
    for i in 0..MESSAGES {
        let message = format!("replicated-{i}");
        stop_position = offer(&publication, message.as_bytes())?;
    }
    let session_id = publication.get_constants()?.session_id();
    // Stop only once the recorder holds the last offered position
    let timeout = Duration::from_secs(15);
    let src_recording_id = wait_for_recording(&src.aeron, &src.archive, session_id, stop_position, timeout)?;
    drop(publication);
    src.archive.stop_recording_subscription(subscription_id)?;
    println!("[src] recording {src_recording_id} complete at position {stop_position}");

    // 2. Ask the DESTINATION archive to replicate it from the source
    // Builder defaults: replicate into a NEW recording, no live merge, the context's
    // default replication channel, no credentials.
    let params = AeronArchiveReplicationParams::builder().build()?;
    let replication_id = dst.archive.replicate(
        src_recording_id,
        &cformat!("{}", src.control_request_channel),
        dst.archive.get_archive_context().get_control_request_stream_id(), // archives share the default control stream id
        &params,
    )?;
    println!("[dst] replication {replication_id} started");

    // 3. Wait for the destination copy to reach the source stop position
    let start = Instant::now();
    let mut replicated = None;
    while start.elapsed() < Duration::from_secs(30) {
        // One duty-cycle step: dispatches a recording signal, or returns the archive error
        // (this context has no archive error handler).
        dst.archive
            .do_work()
            .map_err(|e| format!("destination archive error: {e}"))?;
        let mut found = None;
        dst.archive.list_recordings_fn(0, 100, |descriptor| {
            if descriptor.stop_position() == stop_position {
                found = Some((
                    descriptor.recording_id(),
                    descriptor.start_position(),
                    descriptor.stop_position(),
                    descriptor.session_id(),
                ));
            }
        })?;
        if let Some(descriptor) = found {
            replicated = Some(descriptor);
            break;
        }
        sleep(Duration::from_millis(50));
    }
    let (recording_id, start_position, replicated_stop, replicated_session) =
        replicated.ok_or("replication did not complete in time")?;
    println!(
        "[dst] recording {} replicated: [{} .. {}] ({} bytes), source session {}",
        recording_id,
        start_position,
        replicated_stop,
        replicated_stop - start_position,
        replicated_session,
    );
    assert_eq!(replicated_stop, stop_position);
    assert_eq!(
        replicated_session, session_id,
        "replication keeps the source session id"
    );
    println!("replication complete and verified");
    Ok(())
}
