use ergo_aeron::*;
use std::error::Error;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};
use ticker_example::*;

fn main() -> Result<(), Box<dyn Error>> {
    let stop = shutdown_flag()?;
    let check = std::env::args().nth(1).as_deref() == Some("--check");
    while let Some((archive, client)) = archive_connect(&stop)? {
        let result = read(&archive, &client, &stop, check);
        if check || !client.is_closed() {
            return result;
        }
        eprintln!("driver closed, reconnecting to the latest recording");
    }
    Ok(())
}

fn read(archive: &AeronArchive, client: &Aeron, stop: &AtomicBool, check: bool) -> Result<(), Box<dyn Error>> {
    let mut last = None;
    // Spins, then yields, then sleeps up to 1 ms. On a core of its own, use BusySpinIdleStrategy.
    let mut idle = BackoffIdleStrategy::new();
    let waiting = Instant::now();
    println!("waiting for a recording of stream {STREAM}");
    while !stop.load(Ordering::Relaxed) {
        client.check_open()?;
        let record = archive.find_recording_for_stream(STREAM)?;
        let Some(record) = record.filter(|r| Some(r.recording_id) != last && r.recording_length != Some(0)) else {
            if check && waiting.elapsed() > TIMEOUT {
                return Err("no non-empty ticker recording".into());
            }
            sleep(Duration::from_millis(100));
            continue;
        };
        let id = record.recording_id;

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
        let mut end = record.stop_position;
        let mut expected = String::new();
        let mut mismatch = None;
        let mut progress = Instant::now();
        let mut report = progress;

        while end != Some(position) {
            if stop.load(Ordering::Relaxed) {
                if check {
                    return Err(format!("interrupted replay id={id} position={position}").into());
                }
                println!("stopped after {count} messages id={id} position={position}");
                return Ok(());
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
                progress = Instant::now();
            } else {
                client.check_open()?;
            }
            idle.idle(fragments);
            if end.is_none() && report.elapsed() >= Duration::from_secs(1) {
                // Blocks for an Archive round trip. RecordingProgress::check reads a counter instead.
                end = archive.get_stop_position(id)?;
                println!("received {count} messages id={id} position={position}");
                report = Instant::now();
            }
            if end != Some(position) && progress.elapsed() > TIMEOUT {
                // An idle live feed has nothing left to replay.
                if check || end.is_some() || archive.get_max_recorded_position(id)? > position {
                    return Err(format!("incomplete replay id={id} position={position} stop={end:?}").into());
                }
                progress = Instant::now();
            }
        }
        if check && count != BATCH {
            return Err(format!("replayed {count} of {BATCH} prices").into());
        }
        println!("replayed {count} messages id={id} position={position}");
        if check {
            return Ok(());
        }
        last = Some(id);
    }
    Ok(())
}
