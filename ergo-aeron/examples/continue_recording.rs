//! Stops a stream and its recording, starts both again, and continues the same recording.
//!
//! It does one thing after the other, as a tool can. The `failure_recovery` example does it in the
//! loop of a service.
//!
//! Needs `java` on `PATH`. Outside the repository, set `ERGO_AERON_ARCHIVE_JAR` to an `aeron-all` jar.
//!
//! ```bash
//! cargo run --release --features archive,media-driver --example continue_recording
//! ```

use ergo_aeron::testing::{EmbeddedArchiveMediaDriverProcess, find_unused_udp_ports};
use ergo_aeron::*;
use std::error::Error;
use std::ffi::CStr;
use std::time::{Duration, Instant};

const STREAM_ID: i32 = 4201;
const TIMEOUT: Duration = Duration::from_secs(20);

// ANCHOR: continue_recording
/// Adds a publication that starts where a stopped recording ends, and records it there.
fn continue_recording(
    client: &Aeron,
    archive: &AeronArchive,
    recording_id: i64,
) -> Result<(AeronExclusivePublication, RecordingProgress), Box<dyn Error>> {
    // 1. Look up where the recording ends
    let old = archive
        .find_recording(|found| found.recording_id() == recording_id)?
        .ok_or("the Archive has no such recording")?;
    let end = old.stop_position.ok_or("the Archive still records")?;

    // 2. Make a channel that starts there. `old.channel` lacks some settings, such as `ssc`
    let settings: AeronUriStringBuilder = old.original_channel.parse()?;
    settings.session_id(SessionId::Id(old.session_id))?;
    settings.set_initial_position(end, old.initial_term_id, old.term_buffer_length)?;
    settings.mtu_length(old.mtu_length)?;
    let channel = settings.build()?;

    // 3. Add the publication. The driver refuses it until the old one has gone, usually for a second or two
    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    let publication = loop {
        let added = client.add_exclusive_publication(&channel, old.stream_id, TIMEOUT); // blocks: a tool may wait
        match added {
            Err(_) if start.elapsed() < TIMEOUT => idle.idle(0),
            result => break result?,
        }
    };

    // 4. Ask the Archive to record this session only. Send nothing until it does
    let (local, auto_stop) = (SourceLocation::Local, AutoStop::Enabled);
    let request = archive.extend_recording(recording_id, &channel, old.stream_id, local, auto_stop)?;
    let start = Instant::now();
    loop {
        // Returns the reason if the Archive refuses
        let work = archive.do_work()?;
        if let Some(recording) = archive.poll_for_recording_id(recording_id)? {
            return Ok((publication, recording));
        }
        if start.elapsed() > TIMEOUT {
            archive.try_stop_recording_subscription(request)?; // blocks: this function gives up here
            return Err("the Archive does not record the stream".into());
        }
        idle.idle(work);
    }
}
// ANCHOR_END: continue_recording

/// Looks until `look` finds something.
fn wait_for<T>(mut look: impl FnMut() -> Result<Option<T>, Box<dyn Error>>) -> Result<T, Box<dyn Error>> {
    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    loop {
        if let Some(found) = look()? {
            return Ok(found);
        }
        if start.elapsed() > TIMEOUT {
            return Err("nothing came in time".into());
        }
        idle.idle(0);
    }
}

/// Sends `message` and waits until the Archive has it.
fn send(
    publication: &AeronExclusivePublication,
    recording: &RecordingProgress,
    message: &[u8],
) -> Result<(), Box<dyn Error>> {
    let end = wait_for(|| match publication.offer(message) {
        Ok(position) => Ok(Some(position)),
        Err(error) if error.is_retryable() => Ok(None),
        Err(error) => Err(error.into()),
    })?;
    wait_for(|| match recording.check()? {
        RecordingState::Recording(position) => Ok((position >= end).then_some(())),
        ended => Err(format!("the recording ended: {ended:?}").into()),
    })
}

/// Returns the ID of the one recording that has both messages.
pub fn run(client: &Aeron, archive: &AeronArchive, channel: &CStr) -> Result<i64, Box<dyn Error>> {
    let (local, auto_stop) = (SourceLocation::Local, AutoStop::Enabled);
    archive.start_recording(channel, STREAM_ID, local, auto_stop)?;
    let publication = client.add_exclusive_publication(channel, STREAM_ID, TIMEOUT)?;
    let recording = wait_for(|| {
        archive.do_work()?;
        Ok(archive.poll_for_recording(STREAM_ID, publication.session_id())?)
    })?;
    send(&publication, &recording, b"before")?;

    // Stop. With `AutoStop::Enabled`, closing the publication ends its recording
    drop(publication);
    wait_for(|| Ok((recording.check()? == RecordingState::Stopped).then_some(())))?;

    // Start again
    let (publication, recording) = continue_recording(client, archive, recording.recording_id())?;
    send(&publication, &recording, b"after")?;
    Ok(recording.recording_id())
}

fn main() -> Result<(), Box<dyn Error>> {
    let [request_port, events_port] = find_unused_udp_ports(9100).ok_or("no free UDP ports")?;
    let process = EmbeddedArchiveMediaDriverProcess::start_in(
        "target/aeron",
        "target/aeron",
        &format!("aeron:udp?endpoint=localhost:{request_port}"),
        "aeron:udp?endpoint=localhost:0",
        &format!("aeron:udp?endpoint=localhost:{events_port}"),
    )?;
    let (archive, client) = process.archive_connect()?;
    let recording_id = run(&client, &archive, c"aeron:ipc")?;
    println!("recording {recording_id} has both messages");
    Ok(())
}
