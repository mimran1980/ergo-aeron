//! # Recording replication (archive → archive)
//!
//! Port of Aeron's `RecordingReplicator` sample: a **destination** archive pulls a recording
//! from a **source** archive over the source's control channel (`archive.replicate(...)`).
//! This is the standard pattern for archive redundancy / promoting a backup.
//!
//! Flow: record + stop a stream on the source archive → ask the destination archive to
//! replicate it → wait until the destination's copy reaches the source's stop position.
//!
//! This is a tool: it does one thing after the other, and waits for each. The loop of a service must
//! not wait, so start from the `non_blocking_recording` example there.
//!
//! Requires `java` on PATH (two embedded Java Archives are started for you). Outside the repository,
//! set `ERGO_AERON_ARCHIVE_JAR` to an `aeron-all` jar.
//!
//! ```bash
//! cargo run --release --features archive,media-driver --example recording_replication
//! ```

use ergo_aeron::testing::{EmbeddedArchiveMediaDriverProcess, find_unused_udp_ports};
use ergo_aeron::*;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const STREAM_ID: i32 = 1060;
const MESSAGES: u64 = 10_000;

struct ArchiveInstance {
    aeron: Aeron,
    archive: AeronArchive,
    /// The recording that stopped last.
    stopped: Arc<Mutex<Option<i64>>>,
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

    // `archive.do_work()` passes the Archive's signals to this closure
    let stopped = Arc::new(Mutex::new(None));
    let on_stop = stopped.clone();
    let archive_context = process.archive_context(&aeron)?;
    archive_context.set_recording_signal_consumer(Some(move |signal: &AeronArchiveRecordingSignalRef| {
        if signal.signal() == Some(RecordingSignal::Stop) {
            *on_stop.lock().unwrap() = Some(signal.recording_id());
        }
    }))?;
    let archive = archive_context.connect(Duration::from_secs(20))?;
    println!("[{name}] archive up (control {control_request_channel})");
    Ok(ArchiveInstance {
        aeron,
        archive,
        stopped,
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

/// Waits until the Archive has recorded everything up to `position`.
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
    let timeout = Duration::from_secs(15);
    let session_id = publication.session_id();
    // Look once a pass until the Archive records, then send
    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    let recording = loop {
        let work = src.archive.do_work()?;
        if let Some(recording) = src.archive.poll_for_recording(STREAM_ID, session_id)? {
            break recording;
        }
        if start.elapsed() > timeout {
            return Err("the source Archive does not record the stream".into());
        }
        idle.idle(work);
    };
    let src_recording_id = recording.recording_id();
    let mut stop_position = 0;
    for i in 0..MESSAGES {
        let message = format!("replicated-{i}");
        stop_position = offer(&publication, message.as_bytes())?;
    }
    // Stop only once the recorder holds the last offered position
    wait_until_recorded(&recording, stop_position, timeout)?;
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

    // 3. The destination's copy stops when it is complete. Its signal says so without a request
    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    let recording_id = loop {
        // One duty-cycle step: dispatches a recording signal, or returns the archive error
        // (this context has no archive error handler).
        let work = dst
            .archive
            .do_work()
            .map_err(|e| format!("destination archive error: {e}"))?;
        if let Some(recording_id) = *dst.stopped.lock().unwrap() {
            break recording_id;
        }
        if start.elapsed() > Duration::from_secs(30) {
            return Err("replication did not complete in time".into());
        }
        idle.idle(work);
    };
    // Now one request is enough. It blocks for a round trip, after the loop
    let mut copy = (0, 0, 0);
    dst.archive.list_recording_fn(recording_id, |descriptor| {
        copy = (
            descriptor.start_position(),
            descriptor.stop_position(),
            descriptor.session_id(),
        );
    })?;
    let (start_position, replicated_stop, replicated_session) = copy;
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
