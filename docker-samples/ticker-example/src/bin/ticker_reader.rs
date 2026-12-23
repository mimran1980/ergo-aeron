//! Replays the newest recording and follows it. When the recording ends or the driver dies, it exits
//! with an error, and Kubernetes starts it again.
use ergo_aeron::*;
use std::error::Error;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use ticker_example::*;

fn main() -> Result<(), Box<dyn Error>> {
    let stop = shutdown_flag()?;
    let check = std::env::args().nth(1).as_deref() == Some("--check");
    // Spins, then yields, then sleeps up to 1 ms. On a core of its own, use BusySpinIdleStrategy.
    let mut idle = BackoffIdleStrategy::new();

    let mut connecting = Connecting::default();
    let (archive, client) = loop {
        if let Some(connection) = connecting.poll()? {
            break connection;
        }
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        idle.idle(0);
    };

    // Start-up: the Archive requests and add_subscription block. No prices flow yet.
    println!("waiting for a recording of stream {STREAM}");
    let start = Instant::now();
    let mut next_request = start;
    let record = loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if Instant::now() >= next_request {
            next_request = Instant::now() + Duration::from_millis(100);
            // The check reads what the writer has finished. Otherwise, read what still grows.
            let wanted = |r: &RecordingDescriptor| r.stop_position.is_some() == check;
            let newest = archive.find_recording_for_stream(STREAM)?; // blocks: start-up, no prices flow yet
            if let Some(record) = newest.filter(wanted) {
                break record;
            }
            if check && start.elapsed() > TIMEOUT {
                return Err("no finished ticker recording".into());
            }
        }
        idle.idle(0);
    };
    let id = record.recording_id;
    let recording = archive.poll_for_recording_id(id)?;
    // Replay history, then follow new prices on the same IPC subscription.
    let params = AeronArchiveReplayParams::builder()
        .limit(ReplayLimit::FollowLive)
        .build()?;
    let session = archive
        .start_replay(id, AERON_IPC_STREAM, STREAM + 1, &params)?
        .image_session_id();
    let channel = cformat!("aeron:ipc?session-id={session}");
    let subscription = client.add_subscription(&channel, STREAM + 1, TIMEOUT)?;

    let mut assembler = AeronFragmentClosureAssembler::new()?;
    let mut count = 0;
    let mut position = record.start_position;
    let mut expected = String::new();
    let mut mismatch = None;
    let mut joined = false;
    let mut progress = Instant::now();
    let mut report = progress;
    // Nothing in this loop waits. The Archive ends the replay when the recording stops.
    while !joined || subscription.is_connected() {
        if stop.load(Ordering::Relaxed) {
            println!("stopped after {count} messages id={id} position={position}");
            return if check { Err("interrupted".into()) } else { Ok(()) };
        }
        let fragments = assembler.poll(
            &subscription,
            |data, header| {
                // The last price is also written out by hand, so a wrong generator fails the test.
                if check
                    && (price(&mut expected, count).is_err()
                        || data != expected.as_bytes()
                        || (count == BATCH - 1 && data != br#"{"symbol":"ABC","seq":999,"cents":10099}"#))
                {
                    mismatch.get_or_insert(count);
                }
                count += 1;
                position = header.position();
            },
            256,
        )?;
        if let Some(seq) = mismatch {
            return Err(format!("missing or incorrect price at sequence {seq} in recording {id}").into());
        }
        if fragments > 0 {
            joined = true;
            progress = Instant::now();
        } else {
            client.check_open()?;
        }
        if report.elapsed() >= Duration::from_secs(1) {
            // The Archive sends a ping every second, and ends a connection that leaves them unread.
            archive.do_work()?;
            println!("received {count} messages id={id} position={position}");
            report = Instant::now();
        }
        if progress.elapsed() > TIMEOUT {
            // Prices are missing, unless the feed is idle and there are none.
            let state = recording.as_ref().map(RecordingProgress::check).transpose()?;
            if !matches!(state, Some(RecordingState::Recording(recorded)) if recorded <= position) {
                return Err(format!("incomplete replay id={id} position={position}: {state:?}").into());
            }
            progress = Instant::now();
        }
        idle.idle(fragments);
    }

    // The replay is over, so this request may block.
    client.check_open()?;
    let end = archive.get_stop_position(id)?;
    if end != Some(position) {
        return Err(format!("incomplete replay id={id} position={position} stop={end:?}").into());
    }
    println!("replayed {count} messages id={id} position={position}");
    if !check {
        return Err(format!("recording {id} has ended").into());
    }
    if count != BATCH {
        return Err(format!("replayed {count} of {BATCH} prices").into());
    }
    Ok(())
}
