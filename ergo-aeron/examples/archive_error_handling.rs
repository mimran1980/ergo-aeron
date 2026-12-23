//! # Archive error handling
//!
//! The patterns every archive application needs, in one place:
//!
//! 1. **Asynchronous errors**. The client keeps its latest fault. Count notifications
//!    on the conductor and inspect the snapshot on the application thread.
//! 2. **Recording signal consumer**. The archive's signals about each recording (START,
//!    STOP, EXTEND, REPLICATE, MERGE, SYNC, DELETE, REPLICATE_END) are delivered from
//!    `archive.do_work()`.
//! 3. **Typed control-session errors**. A blocking call returns the archive's refusal
//!    as an `AeronArchiveError` (match on `e.code`); errors for requests no longer
//!    awaited arrive later on the control channel, so drain them each cycle with
//!    `archive.do_work()` (to the context's error handler) or `archive.poll_for_error()`.
//! 4. **Archive down**. `NotConnected` reports a lost control subscription.
//!    `IllegalState` means the client previously detected a fatal error and must
//!    be closed. Other transport failures and timeouts retain their native code
//!    in `Unknown(code)`. Reconnect with bounded retries. This example stops the
//!    media driver with the archive, so it reconnects with a new client too.
//!
//! It goes through these one after the other, with calls that block. A service connects and
//! reconnects inside its loop, without waiting: see the `failure_recovery` example.
//!
//! Requires `java` on PATH (an embedded Java Archive is started for you). Outside the repository,
//! set `ERGO_AERON_ARCHIVE_JAR` to an `aeron-all` jar.
//!
//! ```bash
//! cargo run --release --features archive,media-driver --example archive_error_handling
//! ```

use ergo_aeron::testing::{EmbeddedArchiveMediaDriverProcess, find_unused_udp_ports};
use ergo_aeron::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let [req_port, resp_port, events_port, replay_port] = find_unused_udp_ports(9100).ok_or("no free UDP ports")?;
    let request_channel = format!("aeron:udp?endpoint=localhost:{req_port}");
    let response_channel = format!("aeron:udp?endpoint=localhost:{resp_port}");
    let events_channel = format!("aeron:udp?endpoint=localhost:{events_port}");
    let process = EmbeddedArchiveMediaDriverProcess::start_in(
        "target/aeron",
        "target/aeron",
        &request_channel,
        &response_channel,
        &events_channel,
    )?;

    // 1. Error handlers on BOTH contexts (closures are accepted directly)
    let client_errors = Arc::new(AtomicUsize::new(0));
    let aeron_context = AeronContext::new()?;
    aeron_context.set_dir(&cformat!("{}", process.aeron_dir()))?;
    let seen = client_errors.clone();
    aeron_context.set_error_handler(Some(move |_: i32, _: &str| {
        seen.fetch_add(1, Ordering::SeqCst);
    }))?;
    let aeron = Aeron::new(&aeron_context)?;
    aeron.start()?;

    let archive_context = process.archive_context(&aeron)?;
    archive_context.set_error_handler(Some(|code: i32, msg: &str| {
        let code = AeronArchiveErrorCode::from_native_code(code);
        eprintln!("[archive error] {code:?}: {msg}");
    }))?;

    // 2. Recording signals: the archive announces recording lifecycle events
    struct SignalLogger(Arc<AtomicUsize>);
    impl AeronArchiveRecordingSignalConsumerFuncCallback for SignalLogger {
        fn handle_aeron_archive_recording_signal_consumer_func(&mut self, signal: &AeronArchiveRecordingSignal) {
            self.0.fetch_add(1, Ordering::SeqCst);
            println!("[recording signal] {:?}", signal.signal());
        }
    }
    let signals = Arc::new(AtomicUsize::new(0));
    archive_context.set_recording_signal_consumer(Some(SignalLogger(signals.clone())))?;

    let archive = archive_context.connect(Duration::from_secs(10))?;
    println!(
        "connected to archive (control session {})",
        archive.control_session_id()
    );

    // Record something so the archive has signals to send. Signals reach the consumer
    // from do_work, once a cycle.
    archive.start_recording(c"aeron:ipc", 5000, SourceLocation::Local, AutoStop::Enabled)?;
    let publication = aeron
        .async_add_publication(c"aeron:ipc", 5000)?
        .poll_blocking(Duration::from_secs(5))?;
    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    while signals.load(Ordering::SeqCst) == 0 && start.elapsed() < Duration::from_secs(10) {
        idle.idle(archive.do_work()?);
    }
    assert!(signals.load(Ordering::SeqCst) >= 1, "no recording signal");
    // the recording stops with its publication; the STOP signal arrives on a later do_work
    drop(publication);

    // 3. Control-session errors
    // Ask the archive to replay a recording that does not exist. The blocking call
    // returns the refusal, typed
    let bogus_recording_id = 424242;
    let params = AeronArchiveReplayParams::builder()
        .position(0)
        .limit(ReplayLimit::Bytes(100))
        .build()?;
    let Err(e) = archive.start_replay(
        bogus_recording_id,
        &cformat!("aeron:udp?endpoint=localhost:{replay_port}"),
        9999,
        &params,
    ) else {
        return Err("replaying a missing recording succeeded".into());
    };
    println!("[expected] replay failed with {:?}: {}", e.code, e.message);
    assert_eq!(e.code, AeronArchiveErrorCode::UnknownRecording);

    // A healthy control loop polls for error responses (and recording signals)
    // even when nothing seems wrong. `do_work` is the once-a-cycle call: it runs the
    // client's conductor when it uses the agent invoker, then hands one recording
    // signal to the consumer or one archive error to the error handler.
    assert!(archive.poll_for_error()?.is_none(), "unexpected archive error");
    archive.do_work()?;

    // 4. Archive down: a request fails, then reconnect with bounded retries
    println!("stopping the archive process to simulate an outage...");
    drop(process); // kills the Java archive + media driver

    let bad = archive.start_recording(c"aeron:ipc", 5001, SourceLocation::Local, AutoStop::Enabled);
    println!("[expected] request while archive is down -> {:?}", bad.err());

    // A restarted driver needs a new client and fresh registrations.
    println!("restarting archive...");
    let process2 = EmbeddedArchiveMediaDriverProcess::start_in(
        "target/aeron",
        "target/aeron",
        &request_channel,
        &response_channel,
        &events_channel,
    )?;
    let aeron_context2 = AeronContext::new()?;
    aeron_context2.set_dir(&cformat!("{}", process2.aeron_dir()))?;
    let aeron2 = Aeron::new(&aeron_context2)?;
    aeron2.start()?;
    let archive_context2 = process2.archive_context(&aeron2)?;
    archive_context2.set_error_handler(Some(|code: i32, msg: &str| eprintln!("[archive error] {code}: {msg}")))?;
    let archive2 = archive_context2.connect(Duration::from_secs(30))?;
    if let Some(error) = aeron.last_error() {
        eprintln!("previous client: {error}");
    }
    println!("reconnected (control session {})", archive2.control_session_id());

    println!(
        "done — client errors observed: {}",
        client_errors.load(Ordering::SeqCst)
    );
    Ok(())
}
