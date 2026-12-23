//! # Recording throughput + listing recordings
//!
//! Port of Aeron's `EmbeddedRecordingThroughput` sample plus a recording listing: publish a
//! burst to an IPC stream being recorded, measure publish throughput and how quickly the
//! archiver catches up, then enumerate the recordings (`list_recordings`) like the
//! `RecordingDescriptorCollector` utilities do.
//!
//! This is a tool: it does one thing after the other, and waits for each. The loop of a service must
//! not wait, so start from the `non_blocking_recording` example there.
//!
//! Requires `java` on PATH (an embedded Java Archive is started for you). Outside the repository,
//! set `ERGO_AERON_ARCHIVE_JAR` to an `aeron-all` jar.
//!
//! ```bash
//! cargo run --release --features archive,media-driver --example recording_throughput
//! ```

use ergo_aeron::testing::{EmbeddedArchiveMediaDriverProcess, find_unused_udp_ports};
use ergo_aeron::*;
use std::time::{Duration, Instant};

const STREAM_ID: i32 = 1050;
const MESSAGE_LENGTH: usize = 256;
const MESSAGES: u64 = 500_000;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let [req_port, resp_port, events_port] = find_unused_udp_ports(9500).ok_or("no free UDP ports")?;
    let process = EmbeddedArchiveMediaDriverProcess::start_in(
        "target/aeron",
        "target/aeron",
        &format!("aeron:udp?endpoint=localhost:{req_port}"),
        &format!("aeron:udp?endpoint=localhost:{resp_port}"),
        &format!("aeron:udp?endpoint=localhost:{events_port}"),
    )?;

    let aeron = Aeron::connect_dir(process.aeron_dir())?;

    let archive_context = process.archive_context(&aeron)?;
    // Everything up to the measurement may block
    let archive = archive_context.connect(Duration::from_secs(20))?;
    println!("connected to archive");

    // record an IPC stream and blast a burst through it
    let subscription_id =
        archive.start_recording(AERON_IPC_STREAM, STREAM_ID, SourceLocation::Local, AutoStop::Enabled)?;
    let publication = aeron
        .async_add_exclusive_publication(AERON_IPC_STREAM, STREAM_ID)?
        .poll_blocking(Duration::from_secs(5))?;
    // Look once a pass until the Archive records. The clock starts after that
    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    let recording = loop {
        let work = archive.do_work()?;
        if let Some(recording) = archive.poll_for_recording(STREAM_ID, publication.session_id())? {
            break recording;
        }
        if start.elapsed() > Duration::from_secs(5) {
            return Err("the Archive does not record the stream".into());
        }
        idle.idle(work);
    };

    let message = vec![7u8; MESSAGE_LENGTH];
    let mut back_pressure = 0u64;
    let publish_start = Instant::now();
    let mut sent = 0u64;
    let mut idle = BusySpinIdleStrategy::new();
    while sent < MESSAGES {
        match publication.offer(&message) {
            Ok(_) => sent += 1,
            Err(e) if e.is_retryable() && publish_start.elapsed() < Duration::from_secs(60) => {
                back_pressure += 1;
                idle.idle(0);
            }
            Err(e) => return Err(format!("fatal offer error after {sent} messages: {e}").into()),
        }
    }
    let publish_elapsed = publish_start.elapsed();
    let publish_rate = sent as f64 / publish_elapsed.as_secs_f64();
    let mb = (sent as usize * MESSAGE_LENGTH) as f64 / (1024.0 * 1024.0);
    println!(
        "published {sent} x {MESSAGE_LENGTH}B in {publish_elapsed:.2?} — {publish_rate:.0} msgs/sec, {:.1} MB/sec ({back_pressure} back-pressure events)",
        mb / publish_elapsed.as_secs_f64()
    );

    // how long until the archiver has everything on disk?
    let target = publication.position();
    let catchup_start = Instant::now();
    while recording.check()? != RecordingState::Recording(target) {
        if catchup_start.elapsed() > Duration::from_secs(30) {
            return Err("archiver did not catch up".into());
        }
        idle.idle(0);
    }
    println!(
        "archiver caught up to position {target} {:.2?} after publishing finished",
        catchup_start.elapsed()
    );

    archive.stop_recording_subscription(subscription_id)?;

    // list recordings, like the RecordingDescriptor utilities
    println!("\nrecordings in the archive:");
    let count = archive.list_recordings_fn(0, 100, |descriptor: &AeronArchiveRecordingDescriptor| {
        println!(
            "  recording {}: stream {} session {} [{} .. {}] ({} bytes) {}",
            descriptor.recording_id(),
            descriptor.stream_id(),
            descriptor.session_id(),
            descriptor.start_position(),
            descriptor.stop_position(),
            descriptor.stop_position() - descriptor.start_position(),
            descriptor.stripped_channel(),
        );
    })?;
    assert!(count >= 1, "expected at least our recording to be listed");
    assert_eq!(recording.recording_id(), 0, "first recording in a fresh archive");
    println!("({count} recording(s))");

    drop(publication);
    Ok(())
}
