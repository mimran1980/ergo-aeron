//! # Persistent Subscription failure & recovery
//!
//! The failure-mode companion to `persistent_subscription.rs`. A persistent subscription
//! survives the loss of the live stream:
//!
//! 1. replay + join live (`on_live_joined`);
//! 2. the live publication dies → `on_live_left`. The subscription re-reads the recording,
//!    replays anything recorded past its position (nothing here, as the stream stopped)
//!    and waits for live again;
//! 3. the live stream comes back, resumed where it stopped → it **rejoins live**
//!    (`on_live_joined` again). Aeron refuses a live stream that restarts behind what the
//!    subscription has seen.
//!
//! Requires `java` on PATH (an embedded Java Archive is started for you). Outside the repository,
//! set `ERGO_AERON_ARCHIVE_JAR` to an `aeron-all` jar.
//!
//! ```bash
//! cargo run --release --features archive,media-driver --example persistent_subscription_failover
//! ```

use ergo_aeron::testing::{
    EmbeddedArchiveMediaDriverProcess, find_counter_id_by_session_blocking, find_unused_udp_ports,
    get_recording_id_blocking,
};
use ergo_aeron::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

fn poll_until_live(
    ps: &AeronArchivePersistentSubscription,
    publication: &AeronExclusivePublication,
) -> Result<usize, Box<dyn std::error::Error>> {
    let mut received = 0;
    let start = Instant::now();
    while !ps.is_live() {
        if ps.has_failed() {
            return Err(format!("persistent subscription failed: {:?}", ps.get_failure_reason_owned()).into());
        }
        if start.elapsed() >= Duration::from_secs(30) {
            return Err("timed out waiting to join the live stream".into());
        }
        if let Err(error) = publication.offer(b"live-beat")
            && !error.is_retryable()
        {
            return Err(error.into());
        }
        ps.poll_messages(|_message, _| received += 1, 100)?;
        // This example publishes and polls on one thread, so it paces both.
        sleep(Duration::from_millis(1));
    }
    Ok(received)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let [req_port, resp_port, events_port] = find_unused_udp_ports(9300).ok_or("no free UDP ports")?;
    let process = EmbeddedArchiveMediaDriverProcess::start_in(
        "target/aeron",
        "target/aeron",
        &format!("aeron:udp?endpoint=localhost:{req_port}"),
        &format!("aeron:udp?endpoint=localhost:{resp_port}"),
        &format!("aeron:udp?endpoint=localhost:{events_port}"),
    )?;

    let aeron = Aeron::connect_dir(process.aeron_dir())?;

    let archive_context = process.archive_context(&aeron)?;
    let archive = archive_context.connect(Duration::from_secs(20))?;
    println!("connected to archive");

    // Record the live stream and seed history. An *exclusive* publication so we can
    // tear it down (simulating the upstream service dying) and add it again.
    let live_channel = "aeron:ipc";
    let stream_id = 3201;
    archive.start_recording(
        &cformat!("{live_channel}"),
        stream_id,
        SourceLocation::Local,
        AutoStop::Enabled,
    )?;
    let mut publication = aeron
        .async_add_exclusive_publication(&cformat!("{live_channel}"), stream_id)?
        .poll_blocking(Duration::from_secs(5))?;
    let start = Instant::now();
    while !publication.is_connected() && start.elapsed() < Duration::from_secs(5) {
        sleep(Duration::from_millis(10));
    }
    let seed_start = Instant::now();
    for i in 0..10 {
        let m = format!("Seed-{i}");
        loop {
            match publication.offer(m.as_bytes()) {
                Ok(_) => break,
                Err(e) if e.is_retryable() && seed_start.elapsed() < Duration::from_secs(5) => {
                    sleep(Duration::from_millis(1));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    let session_id = publication.get_constants()?.session_id();
    let counters_reader = aeron.counters_reader();
    let counter_id = find_counter_id_by_session_blocking(
        &counters_reader,
        session_id,
        Some(archive.get_archive_id()),
        Duration::from_secs(5),
    )?;
    let recording_id = get_recording_id_blocking(&counters_reader, counter_id, Duration::from_secs(5))?;
    println!("recording id {recording_id}, seeded 10 messages");

    struct FailoverListener {
        joined: Arc<AtomicUsize>,
        left: Arc<AtomicUsize>,
        errors: Arc<Mutex<Vec<(i32, String)>>>,
    }
    impl PersistentSubscriptionListener for FailoverListener {
        fn on_live_joined(&self) {
            self.joined.fetch_add(1, Ordering::SeqCst);
            println!(
                "[listener] on_live_joined (total {})",
                self.joined.load(Ordering::SeqCst)
            );
        }
        fn on_live_left(&self) {
            self.left.fetch_add(1, Ordering::SeqCst);
            println!("[listener] on_live_left — live stream lost");
        }
        fn on_error(&self, code: i32, msg: &str) {
            eprintln!("[listener] error {code}: {msg}");
            self.errors.lock().unwrap().push((code, msg.into()));
        }
    }
    let joined = Arc::new(AtomicUsize::new(0));
    let left = Arc::new(AtomicUsize::new(0));
    let errors: Arc<Mutex<Vec<(i32, String)>>> = Arc::new(Mutex::new(Vec::new()));

    // one client for the subscription and its archive context
    let ps = PersistentSubscriptionBuilder::new_with_aeron(&archive_context, &aeron)?
        .live_channel(live_channel)?
        .live_stream_id(stream_id)
        .replay_channel("aeron:udp?endpoint=localhost:0")?
        .replay_stream_id(stream_id + 1)
        .start_position(StartPosition::Beginning)
        .recording_id(recording_id)
        .listener(FailoverListener {
            joined: joined.clone(),
            left: left.clone(),
            errors: errors.clone(),
        })
        .build()?;

    // Phase 1: replay history, then join live
    println!("phase 1: replaying history, waiting to join live...");
    let received = poll_until_live(&ps, &publication)?;
    println!("joined live after {received} messages");
    assert!(joined.load(Ordering::SeqCst) >= 1, "never joined live");

    // Phase 2: the live stream dies
    println!("phase 2: dropping the live publication (upstream service dies)...");
    // where the stream stopped, so the restarted publisher can resume it there
    let (initial_term_id, term_buffer_length) = {
        let constants = publication.get_constants()?;
        (constants.initial_term_id(), constants.term_buffer_length())
    };
    let stopped_at = publication.position();
    drop(publication);
    let start = Instant::now();
    while ps.is_live() && start.elapsed() < Duration::from_secs(30) {
        if ps.has_failed() {
            let (code, msg) = ps.get_failure_reason_owned().unwrap_or((-1, "unknown".into()));
            return Err(format!("persistent subscription failed during outage ({code}): {msg}").into());
        }
        ps.poll_messages(|_buf, _hdr| {}, 100)?;
        sleep(Duration::from_millis(10));
    }
    assert!(left.load(Ordering::SeqCst) >= 1, "never detected loss of live stream");
    println!(
        "live stream lost; waiting to rejoin (is_replaying = {})",
        ps.is_replaying()
    );

    // Phase 3: the live stream comes back and rejoins
    // Aeron refuses a live stream behind what the subscription has already seen, so a
    // restarted publisher resumes the same session where it stopped.
    println!("phase 3: resuming the live publication where it stopped...");
    let resumed = live_channel.parse::<AeronUriStringBuilder>()?;
    resumed.session_id(SessionId::Id(session_id))?;
    resumed.set_initial_position(stopped_at, initial_term_id, term_buffer_length as i32)?;
    publication = aeron
        .async_add_exclusive_publication(&resumed.build()?, stream_id)?
        .poll_blocking(Duration::from_secs(5))?;
    let start = Instant::now();
    while joined.load(Ordering::SeqCst) < 2 && start.elapsed() < Duration::from_secs(30) {
        if ps.has_failed() {
            let (code, msg) = ps.get_failure_reason_owned().unwrap_or((-1, "unknown".into()));
            return Err(format!("persistent subscription failed on rejoin ({code}): {msg}").into());
        }
        let _ = publication.offer(b"live-beat");
        ps.poll_messages(|_buf, _hdr| {}, 100)?;
        sleep(Duration::from_millis(1));
    }

    let joined_count = joined.load(Ordering::SeqCst);
    ps.close()?;
    assert!(
        joined_count >= 2,
        "did not rejoin live (joined {joined_count}); errors: {:?}",
        errors.lock().unwrap().clone()
    );
    println!(
        "failover complete: joined live {joined_count} time(s), lost it {} time(s)",
        left.load(Ordering::SeqCst)
    );
    Ok(())
}
