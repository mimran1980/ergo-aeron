//! Start-up, bounded waits and checked message streams, shared by the archive tests.

use super::testing::offer_until_sent;
use crate::testing::{
    EmbeddedArchiveMediaDriverProcess, find_counter_id_by_session_blocking, find_unused_udp_ports,
    get_recording_id_blocking, valgrind_timeout,
};
use crate::*;
use log::error;
use std::cell::{Cell, RefCell};
use std::error::Error;
use std::io;
use std::os::raw::c_int;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

/// Where the tests' Archives make their directories.
pub const SCRATCH: &str = "target/aeron";

#[derive(Default, Debug)]
pub struct ErrorCount {
    pub error_count: usize,
}

impl AeronErrorHandlerCallback for ErrorCount {
    fn handle_aeron_error_handler(&mut self, error_code: c_int, msg: &str) {
        error!("Aeron error {}: {}", error_code, msg);
        self.error_count += 1;
    }
}

/// A client, an archive context, the Java process and the client's error handler.
pub type StartedArchive = (
    Aeron,
    AeronArchiveContext,
    EmbeddedArchiveMediaDriverProcess,
    SharedHandler<ErrorCount>,
);

/// Starts a Java Archive with its own driver, and returns once it listens for clients.
pub fn start_aeron_archive_with_config(name: &str, start_port: u16) -> Result<StartedArchive, Box<dyn Error>> {
    let (aeron, context, process, _publication_errors, errors) = start_archive(name, start_port, &[])?;
    Ok((aeron, context, process, errors))
}

/// [`start_aeron_archive_with_config`] with extra `-D` JVM properties. Also returns the handler
/// for publication error frames.
#[allow(clippy::type_complexity)]
pub fn start_archive(
    name: &str,
    start_port: u16,
    properties: &[String],
) -> Result<
    (
        Aeron,
        AeronArchiveContext,
        EmbeddedArchiveMediaDriverProcess,
        SharedHandler<AeronPublicationErrorFrameHandlerLogger>,
        SharedHandler<ErrorCount>,
    ),
    Box<dyn Error>,
> {
    let [request_port, recording_event_port] = find_unused_udp_ports(start_port).ok_or("no free UDP ports")?;
    let process = EmbeddedArchiveMediaDriverProcess::start_with_properties(
        SCRATCH,
        [
            &format!("aeron:udp?endpoint=localhost:{request_port}"),
            // Each connection needs its own response endpoint while earlier subscriptions close
            "aeron:udp?endpoint=localhost:0",
            &format!("aeron:udp?endpoint=localhost:{recording_event_port}"),
        ],
        properties,
    )?;

    let aeron_context = AeronContext::new()?;
    aeron_context.set_dir(&process.aeron_dir().into_c_string())?;
    aeron_context.set_client_name(&format!("test-{name}").into_c_string())?;
    // The Java process was only launched: on a loaded host it can take longer than the 10 s
    // default to create the driver directory
    aeron_context.set_driver_timeout(valgrind_timeout(60))?;
    let publication_errors = SharedHandler::new_shared(AeronPublicationErrorFrameHandlerLogger);
    aeron_context.set_publication_error_frame_handler(publication_errors.clone())?;
    let errors = SharedHandler::new_shared(ErrorCount::default());
    aeron_context.set_error_handler(Some(errors.clone()))?;
    let aeron = Aeron::new(&aeron_context)?;
    aeron.start()?;

    // Aeron applies the message timeout to a connect, so a test must not start its first one
    // before the Archive listens: wait for its control channel subscription
    let reader = aeron.counters_reader();
    let deadline = Instant::now() + valgrind_timeout(60);
    loop {
        let mut listening = false;
        reader.foreach_typed_counter_fn(|status, _, counter_type, _, label| {
            // 1 is the driver's "channel active" status
            listening |= counter_type == AeronCounterTypeId::ReceiveChannelStatus
                && status == 1
                && label.contains(&format!("endpoint=localhost:{request_port}"));
        });
        if listening {
            break;
        }
        if Instant::now() > deadline {
            return Err("the Archive never subscribed to its control channel".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let archive_context = process.archive_context(&aeron)?;
    archive_context.set_error_handler(Some(errors.clone()))?;
    Ok((aeron, archive_context, process, publication_errors, errors))
}

/// Repeats an archive request until `deadline` while the Archive or its driver reports a state that
/// passes by itself: a recording that is still stopping, no free slot, or a channel that is still
/// closing. Returns any other error at once.
pub fn retry_archive_op<T>(
    deadline: Instant,
    mut op: impl FnMut() -> Result<T, AeronArchiveError>,
) -> Result<T, AeronArchiveError> {
    // The client negates a driver's code, so no `errno` value can match it
    let channel_closing = AeronArchiveErrorCode::Unknown(-AeronDriverErrorCode::ResourceTemporarilyUnavailable.code());
    loop {
        match op() {
            Err(e)
                if Instant::now() < deadline
                    && (e.code == AeronArchiveErrorCode::ActiveRecording
                        || e.code.is_resource_exhausted()
                        || e.code == channel_closing) =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

/// Connects to the Archive again, and repeats while the driver still closes the channel of the
/// last connection.
pub fn reconnect(context: &AeronArchiveContext) -> Result<AeronArchive, AeronArchiveError> {
    retry_archive_op(Instant::now() + valgrind_timeout(30), || {
        context
            .async_connect()
            .and_then(|connect| connect.poll_blocking(valgrind_timeout(20)))
            .map_err(|e| AeronArchiveError {
                code: AeronArchiveErrorCode::from_native_code(e.native_code().unwrap_or(e.code)),
                message: e.to_string().into(),
            })
    })
}

#[test]
fn a_channel_that_is_still_closing_is_retried() {
    let mut attempts = 0;
    let result = retry_archive_op(Instant::now() + Duration::from_secs(5), || {
        attempts += 1;
        if attempts > 1 {
            return Ok(attempts);
        }
        let code = -AeronDriverErrorCode::ResourceTemporarilyUnavailable.code();
        Err(AeronArchiveError {
            code: AeronArchiveErrorCode::from_native_code(code),
            message: "closing".into(),
        })
    });
    assert_eq!(result, Ok(2));
}

/// Repeats `attempt` until it returns a value. Fails with an error that names `what` after 30 s.
pub fn try_wait_for<T>(what: &str, mut attempt: impl FnMut() -> Option<T>) -> io::Result<T> {
    let deadline = Instant::now() + valgrind_timeout(30);
    loop {
        if let Some(value) = attempt() {
            return Ok(value);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("timed out waiting for {what}"),
            ));
        }
        std::thread::park_timeout(Duration::from_micros(200));
    }
}

/// [`try_wait_for`] that fails the test.
pub fn wait_for<T>(what: &str, attempt: impl FnMut() -> Option<T>) -> T {
    try_wait_for(what, attempt).unwrap_or_else(|e| panic!("{e}"))
}

/// Either kind of publication.
pub trait Offer {
    fn offer_once(&self, message: &[u8]) -> Result<i64, AeronOfferError>;
}

impl Offer for AeronPublication {
    fn offer_once(&self, message: &[u8]) -> Result<i64, AeronOfferError> {
        self.offer(message)
    }
}

impl Offer for AeronExclusivePublication {
    fn offer_once(&self, message: &[u8]) -> Result<i64, AeronOfferError> {
        self.offer(message)
    }
}

/// Offers `message` once, and returns whether the log took it. Any error that a retry cannot fix
/// fails the test.
pub fn try_publish(publication: &impl Offer, message: &[u8]) -> bool {
    match publication.offer_once(message) {
        Ok(_) => true,
        Err(refused) => {
            assert!(refused.is_retryable(), "{refused:?}");
            false
        }
    }
}

/// Offers `message` until the log takes it. A thread that also polls a subscription to the
/// stream must use [`try_publish`]: the log can stay full until that subscription is polled.
pub fn publish(publication: &impl Offer, message: &[u8]) {
    offer_until_sent(|| publication.offer_once(message));
}

/// The 8-byte message that carries `number`. It takes 64 bytes in the log.
pub fn numbered(number: u64) -> Vec<u8> {
    number.to_le_bytes().to_vec()
}

/// Checks that messages arrive once each and in order.
pub struct InOrder {
    /// The number the next message must carry.
    pub next: u64,
    message: fn(u64) -> Vec<u8>,
}

impl InOrder {
    /// Expects `message(first)`, then `message(first + 1)`, and so on.
    pub fn starting_at(first: u64, message: fn(u64) -> Vec<u8>) -> Self {
        Self { next: first, message }
    }

    /// Fails the test unless `received` is exactly the next message.
    pub fn take(&mut self, received: &[u8]) {
        let number = received.first_chunk().map(|bytes| u64::from_le_bytes(*bytes));
        assert_eq!(
            number,
            Some(self.next),
            "a message is missing, repeated or out of order"
        );
        assert!(
            received == (self.message)(self.next),
            "message {} arrived with other bytes",
            self.next
        );
        self.next += 1;
    }
}

/// What a publisher thread and the thread that polls tell each other.
#[derive(Default)]
pub struct Progress {
    pub sent: AtomicU64,
    pub received: AtomicU64,
    /// The subscriber has joined the live stream.
    pub live: AtomicBool,
    /// The other thread has finished or failed.
    pub stop: AtomicBool,
}

/// Sets `stop` when dropped, so a thread that fails ends the other one too.
pub struct StopOnDrop<'a>(pub &'a Progress);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::Release);
    }
}

/// Sends numbered messages at the pace of a subscriber on another thread. Every call returns
/// early once that thread stops.
pub struct Publisher<'a, P> {
    pub publication: &'a P,
    pub message: fn(u64) -> Vec<u8>,
    pub progress: &'a Progress,
}

impl<P: Offer> Publisher<'_, P> {
    fn sent(&self) -> u64 {
        self.progress.sent.load(Ordering::Relaxed)
    }

    fn send(&self, what: &str, limit: impl Fn(u64) -> u64, done: impl Fn() -> bool) {
        wait_for(what, || {
            loop {
                if done() || self.progress.stop.load(Ordering::Acquire) {
                    return Some(());
                }
                let number = self.sent();
                if number >= limit(self.progress.received.load(Ordering::Acquire))
                    || !try_publish(self.publication, &(self.message)(number))
                {
                    return None;
                }
                self.progress.sent.store(number + 1, Ordering::Release);
            }
        });
    }

    /// Sends until `total` messages are out, with at most `outstanding` still to arrive.
    pub fn send_to(&self, total: u64, outstanding: u64) {
        self.send(
            "the subscriber to keep up",
            |received| total.min(received.saturating_add(outstanding)),
            || self.sent() == total,
        );
    }

    /// Sends one message for every two received, and always some that are still to arrive, until
    /// the subscriber is live. It catches up with a stream that never stops.
    pub fn send_until_live(&self) {
        let backlog = self.sent();
        self.send(
            "the subscriber to join live",
            |received| (backlog + received / 2).max(received + 100),
            || self.progress.live.load(Ordering::Acquire),
        );
    }

    /// Sends until the subscriber is live, then `after_join` more, and reports the total.
    /// Returns once the subscriber has stopped, because dropping the publication ends the stream.
    pub fn send_through_join(&self, after_join: u64, total: &std::sync::mpsc::Sender<u64>) {
        self.send_until_live();
        let last = self.sent() + after_join;
        self.send_to(last, 100);
        let _ = total.send(last);
        wait_for("the subscriber to finish", || {
            self.progress.stop.load(Ordering::Acquire).then_some(())
        });
    }
}

/// Receives a stream from a [`Publisher::send_through_join`] to its end. `poll` polls once and
/// returns whether the subscriber is live. Returns how many messages had arrived at the join.
pub fn receive_through_join(
    progress: &Progress,
    total: &Receiver<u64>,
    messages: &mut InOrder,
    mut poll: impl FnMut(&mut InOrder) -> bool,
) -> u64 {
    let mut received_at_join = None;
    let mut last = None;
    wait_for("every message", || {
        let live = poll(messages);
        progress.received.store(messages.next, Ordering::Release);
        assert!(!progress.stop.load(Ordering::Acquire), "the publisher failed");
        if live && received_at_join.is_none() {
            received_at_join = Some(messages.next);
            // The publisher does not know about the join yet, so this traffic would have come anyway
            wait_for("traffic at the join", || {
                (progress.sent.load(Ordering::Acquire) > messages.next).then_some(())
            });
            progress.live.store(true, Ordering::Release);
        }
        last = last.or_else(|| total.try_recv().ok());
        (last == Some(messages.next)).then_some(())
    });
    received_at_join.expect("the publisher reports its total only after the join")
}

/// Counts what a persistent subscription tells its listener.
#[derive(Default)]
pub struct Events {
    pub joined: Cell<usize>,
    pub left: Cell<usize>,
    pub errors: RefCell<Vec<(i32, String)>>,
}

impl PersistentSubscriptionListener for Rc<Events> {
    fn on_live_joined(&self) {
        self.joined.set(self.joined.get() + 1);
    }
    fn on_live_left(&self) {
        self.left.set(self.left.get() + 1);
    }
    fn on_error(&self, code: i32, message: &str) {
        self.errors.borrow_mut().push((code, message.to_owned()));
    }
}

/// Waits until `archive` records `session_id`, and returns the recording id.
pub fn recording_of(aeron: &Aeron, archive: &AeronArchive, session_id: i32) -> Result<i64, AeronCError> {
    let counters = aeron.counters_reader();
    let limit = valgrind_timeout(30);
    let counter = find_counter_id_by_session_blocking(&counters, session_id, Some(archive.get_archive_id()), limit)?;
    get_recording_id_blocking(&counters, counter, limit)
}

/// Adds a publication that the Archive records, and returns it with its recording id.
pub fn recorded_publication(
    aeron: &Aeron,
    archive: &AeronArchive,
    channel: &std::ffi::CStr,
    stream_id: i32,
) -> Result<(AeronPublication, i64), Box<dyn Error>> {
    archive.start_recording(channel, stream_id, SourceLocation::Local, AutoStop::Enabled)?;
    let publication = aeron.add_publication(channel, stream_id, valgrind_timeout(30))?;
    let recording_id = recording_of(aeron, archive, publication.session_id())?;
    Ok((publication, recording_id))
}

/// Waits until the recording holds everything up to `position`.
pub fn wait_recorded(archive: &AeronArchive, recording_id: i64, position: i64) {
    wait_for("the Archive to record", || {
        (archive.get_max_recorded_position(recording_id).unwrap() >= position).then_some(())
    });
}

/// Waits until the recording has stopped at `position`.
pub fn wait_stopped(archive: &AeronArchive, recording_id: i64, position: i64) {
    wait_for("the recording to stop", || {
        (archive.get_stop_position(recording_id).unwrap() == Some(position)).then_some(())
    });
}

/// Replays a recording from its start up to `end` and returns every message whole.
/// `replay_stream_id` must not be in use.
pub fn replay_all(
    aeron: &Aeron,
    archive: &AeronArchive,
    recording_id: i64,
    end: i64,
    replay_stream_id: i32,
) -> Result<Vec<Vec<u8>>, Box<dyn Error>> {
    let params = AeronArchiveReplayParams::builder().build()?;
    let session = archive.start_replay(recording_id, c"aeron:ipc", replay_stream_id, &params)?;
    let channel = format!("aeron:ipc?session-id={}", session.image_session_id()).into_c_string();
    let subscription = aeron.add_subscription(&channel, replay_stream_id, valgrind_timeout(30))?;
    let image = wait_for("the replay image", || subscription.image_at_index(0));
    let mut messages = Vec::new();
    let mut assembler = AeronFragmentClosureAssembler::new()?;
    let mut on_message = |message: &[u8], _: &AeronHeader| messages.push(message.to_vec());
    wait_for("the replay to finish", || {
        subscription.poll(&mut assembler.with(&mut on_message), 100).unwrap();
        (image.position() >= end).then_some(())
    });
    Ok(messages)
}

/// Polls `ps` once, checks what it delivers, and fails the test if it has given up.
pub fn poll_in_order(ps: &AeronArchivePersistentSubscription, messages: &mut InOrder) {
    ps.poll_messages(|message, _| messages.take(message), 100).unwrap();
    assert!(!ps.has_failed(), "{:?}", ps.get_failure_reason_owned());
}
