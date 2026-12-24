//! # Persistent Subscription example
//!
//! Demonstrates Aeron Archive **persistent subscriptions**: replay a recording from the start,
//! then join the live stream (`on_live_joined` fires at the handover).
//!
//! Requires a running Aeron **Java** Archive. This example starts one for you via the
//! `ergo_aeron::testing` harness, so `java` must be on `PATH`. In the repository checkout the
//! harness builds the jars on first run; elsewhere, set `ERGO_AERON_ARCHIVE_JAR` to an `aeron-all` jar.
//!
//! ```bash
//! cargo run --release --features archive,media-driver --example persistent_subscription
//! ```
//!
//! It connects and adds its publication with calls that block, as a program can do at start-up. The
//! `non_blocking_recording` example does those steps in a loop too.
//!
//! See [persistent subscriptions](https://mimran1980.github.io/ergo-aeron/docs/archive-guide.html#persistent-subscriptions) and the upstream docs.
//! <https://github.com/aeron-io/aeron/wiki/Persistent-Subscriptions>

use ergo_aeron::testing::{EmbeddedArchiveMediaDriverProcess, find_unused_udp_ports};
use ergo_aeron::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Three distinct UDP control ports for the Archive.
    let [req_port, resp_port, events_port] = find_unused_udp_ports(9000).ok_or("no free UDP ports")?;

    // Keep `process` in scope so the Java Archive lives for the whole example.
    let process = EmbeddedArchiveMediaDriverProcess::start_in(
        "target/aeron",
        "target/aeron",
        &format!("aeron:udp?endpoint=localhost:{req_port}"),
        &format!("aeron:udp?endpoint=localhost:{resp_port}"),
        &format!("aeron:udp?endpoint=localhost:{events_port}"),
    )?;

    // An Aeron client and an archive context on it: the persistent subscription below
    // takes both, which the testing helper `process.archive_connect()` does not return.
    let aeron_context = AeronContext::new()?;
    aeron_context.set_dir(&cformat!("{}", process.aeron_dir()))?;
    aeron_context.set_client_name(c"ps-example")?;
    let aeron = Aeron::new(&aeron_context)?;
    aeron.start()?;

    let archive_context = process.archive_context(&aeron)?;
    // For an Archive on this host. With another response channel, `ps.poll_messages()` waits for the media
    // driver each time it connects to the Archive
    archive_context.set_control_request_channel(c"aeron:ipc")?;
    archive_context.set_control_response_channel(c"aeron:ipc?control-mode=response")?;

    // This call, `start_recording` and `poll_blocking` block. That is fine at start-up, before the loops
    let archive = archive_context.connect(Duration::from_secs(20))?;
    println!("connected to archive");

    // 1. Record a live IPC stream and seed it with a little history.
    let live_channel = c"aeron:ipc";
    let stream_id = 1001;
    archive.start_recording(live_channel, stream_id, SourceLocation::Local, AutoStop::Enabled)?;

    let publication = aeron
        .async_add_publication(live_channel, stream_id)?
        .poll_blocking(Duration::from_secs(5))?;
    for i in 0..10 {
        let msg = format!("History-{i}");
        offer(&publication, msg.as_bytes())?;
    }
    println!("seeded 10 historical messages");

    // 2. Get the recording ID, and see the Archive record what we published. Neither call waits, so
    //    a service can do its other work on each pass of this loop.
    let published = RecordingState::Recording(publication.position());
    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    let mut found = None;
    let recording_id = loop {
        let work = archive.do_work()?;
        match &found {
            None => found = archive.poll_for_recording(stream_id, publication.session_id())?,
            Some(recording) if recording.check()? == published => break recording.recording_id(),
            Some(_) => {}
        }
        if start.elapsed() > Duration::from_secs(5) {
            return Err("the Archive did not record the history in time".into());
        }
        idle.idle(work);
    };

    // 3. Listener records the replay -> live transition. State is shared via Arc so
    //    the instance handed to the builder and the one this thread reads stay in sync
    //    (the builder takes ownership and boxes the listener).
    struct Listener {
        joined: Arc<AtomicUsize>,
        errors: Arc<Mutex<Vec<(i32, String)>>>,
    }
    impl PersistentSubscriptionListener for Listener {
        fn on_live_joined(&self) {
            self.joined.fetch_add(1, Ordering::SeqCst);
            println!("on_live_joined: replay merged into the live stream");
        }
        fn on_live_left(&self) {
            println!("on_live_left: fell back to replay");
        }
        fn on_error(&self, code: i32, msg: &str) {
            self.errors.lock().unwrap().push((code, msg.into()));
        }
    }
    let joined = Arc::new(AtomicUsize::new(0));
    let errors: Arc<Mutex<Vec<(i32, String)>>> = Arc::new(Mutex::new(Vec::new()));

    // 4. Build the persistent subscription. `StartPosition::Live` would skip the replay.
    // one client for the subscription and its archive context
    let ps = PersistentSubscriptionBuilder::new_with_aeron(&archive_context, &aeron)?
        .live_channel(live_channel.to_str()?)?
        .live_stream_id(stream_id)
        .replay_channel("aeron:udp?endpoint=localhost:0")? // ephemeral scratch channel
        .replay_stream_id(stream_id + 1)
        .start_position(StartPosition::Beginning)
        .recording_id(recording_id)
        .listener(Listener {
            joined: joined.clone(),
            errors: errors.clone(),
        })
        .build()?;
    println!("persistent subscription created, replaying then joining live...");

    // 5. Drive it: keep publishing so the live image stays active; poll until live.
    //    `ps.poll_messages()` runs the PS state machine and drives its own archive client, so it
    //    needs nothing from `archive` (whose `do_work()` a control loop would call each
    //    cycle). Abort if the PS fails terminally.
    //
    //    Each live message carries its send time in the frame's reserved value.
    //    `offer_reserved` writes it, and `header.reserved_value()` reads it back.
    let start = Instant::now();
    let mut live_sent = 0;
    let (mut received, mut slowest) = (0, 0);
    while !ps.is_live() && start.elapsed() < Duration::from_secs(30) {
        if ps.has_failed() {
            let (code, msg) = ps.get_failure_reason_owned().unwrap_or((-1, "unknown".into()));
            return Err(format!("persistent subscription failed ({code}): {msg}").into());
        }
        let msg = format!("Live-{}", live_sent + 1);
        match publication.offer_reserved(msg.as_bytes(), Aeron::nano_clock()) {
            Ok(_) => live_sent += 1,
            Err(error) if error.is_retryable() => {}
            Err(error) => return Err(error.into()),
        }
        let work = ps.poll_messages(
            |_message, header| {
                received += 1;
                // history was published without a send time, so it reads 0
                let sent = header.reserved_value();
                if sent > 0 {
                    slowest = slowest.max(Aeron::nano_clock() - sent);
                }
            },
            100,
        )?;
        idle.idle(work.get());
    }

    let joined_count = joined.load(Ordering::SeqCst);
    println!("joined live {joined_count} time(s); sent {live_sent} live messages, received {received} in all");
    println!("longest time from send to receipt: {slowest} ns");

    assert!(joined_count >= 1, "did not join live; errors: {:?}", errors);
    ps.close()?;
    Ok(())
}
