//! # Reconnect after a driver and Archive crash
//!
//! A publisher sends numbered messages that the Archive records. A consumer reads them with a
//! persistent subscription. Part-way through, the media driver and the Archive are killed and
//! started again. Both sides reconnect by themselves, and every message arrives.
//!
//! The publisher and the consumer share nothing here, so each can move to its own process.
//!
//! Three rules keep every message:
//!
//! - The publisher keeps a copy of each message until it is recorded, and sends the rest again.
//! - The consumer stores the position of a message it has processed, once that is recorded.
//! - The consumer drops the messages it gets twice, by sequence number.
//!
//! Each side is a state machine. Its loop looks once on each pass, also while it reconnects, so it can do
//! other work. Once messages flow, no step waits. **At the start of a session, some steps wait for an
//! answer:**
//!
//! - Archive requests, one or two of them. Each waits for one round trip to the Archive, at most for the
//!   message timeout, 10 seconds by default.
//! - `async_connect` and the `build` of a persistent subscription. They wait for one and four round trips
//!   to the media driver. That takes some milliseconds with the client below, at most the driver timeout.
//!
//! If the other work cannot wait for that, give the Archive a thread of its own.
//!
//! The example needs one publisher and one recording on its stream. If publishers share the
//! stream, save the recording ID and limit the live channel to your publisher's session ID.
//!
//! Needs `java` on `PATH`. Outside the repository, set `ERGO_AERON_ARCHIVE_JAR` to an `aeron-all`
//! jar. Takes about 40 seconds.
//!
//! ```bash
//! cargo run --release --features archive,media-driver --example reconnect
//! ```
//!
//! See [driver failure and reconnecting](https://mimran1980.github.io/ergo-aeron/docs/client-guide.html#driver-failure-and-reconnecting).

use ergo_aeron::testing::{EmbeddedArchiveMediaDriverProcess, find_unused_udp_ports};
use ergo_aeron::*;
use std::cell::Cell;
use std::collections::VecDeque;
use std::error::Error;
use std::ffi::CStr;
use std::fs::{self, File};
use std::ops::ControlFlow;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

const CHANNEL: &CStr = c"aeron:ipc";
const STREAM: i32 = 5001;
const MESSAGES: u64 = 20_000;
/// The publisher has a new message this often.
const MESSAGE_INTERVAL: Duration = Duration::from_millis(1);
/// Kill the driver and the Archive after this many. For 10 seconds neither client notices.
const CRASH_AFTER: u64 = 5_000;
const TIMEOUT: Duration = Duration::from_secs(10);

// ANCHOR: connect
/// What a session works with. All of it ends with the media driver.
struct Connection {
    client: Aeron,
    archive_context: AeronArchiveContext,
    archive: AeronArchive,
}

/// A connection that the Archive has not answered yet.
struct Connecting {
    client: Aeron,
    archive_context: AeronArchiveContext,
    archive: AeronArchiveAsyncConnect,
}

impl Connecting {
    /// Creates a client and asks the Archive for a connection. Call it once a media driver runs:
    /// without one, creating a client blocks for the driver timeout.
    fn start(server: &Server) -> Result<Self, Box<dyn Error>> {
        // The client's thread sleeps for 16 ms by default, which delays each answer of the driver
        let sleep = NativeIdleStrategy::Sleeping(Duration::from_millis(1));
        let context = AeronContext::with_idle_strategy(sleep)?;
        context.set_dir(&cformat!("{}", server.aeron_dir()))?;
        let client = Aeron::new(&context)?;
        client.start()?;
        let archive_context = AeronArchiveContext::new()?;
        archive_context.set_aeron(&client)?;
        archive_context.set_control_request_channel(&cformat!("{}", server.control_channel))?;
        archive_context.set_control_response_channel(c"aeron:udp?endpoint=localhost:0")?;
        Ok(Self {
            archive: archive_context.async_connect()?,
            client,
            archive_context,
        })
    }
}
// ANCHOR_END: connect

// ANCHOR: run
/// The publisher or the consumer. It keeps its messages and positions when the connection is lost.
trait Side {
    /// What it creates on a connection.
    type Session;

    /// Asks the Archive where to go on. Waits for the answers.
    fn start(&mut self, connection: Connection) -> Result<Self::Session, Box<dyn Error>>;

    /// Does what is possible now. Returns how much work it did, or `Break` when all is done.
    fn step(&mut self, session: &mut Self::Session) -> Result<ControlFlow<(), i32>, Box<dyn Error>>;
}

enum State<Session> {
    /// No media driver runs.
    WaitingForDriver,
    /// The Archive has not answered yet.
    Connecting(Connecting),
    /// Since this time.
    Working(Session, Instant),
    /// After an error, until this time.
    Pausing(Instant),
    Finished,
}

/// Runs one side until it finishes or `running` turns false. After an error, everything that the session
/// created is dropped and a new session starts. A wrong setting fails every time, so it gives up after
/// a minute without a session that lasted.
fn run(running: &AtomicBool, server: &Server, side: &mut impl Side) -> Result<(), Box<dyn Error>> {
    let mut state = State::WaitingForDriver;
    let mut failing_since = Instant::now();
    let mut last_error: Box<dyn Error> = "no media driver runs".into();
    let mut idle = BackoffIdleStrategy::new();
    while running.load(Ordering::Relaxed) {
        match &state {
            State::Finished => return Ok(()),
            State::Working(_, since) if since.elapsed() > 3 * TIMEOUT => failing_since = Instant::now(),
            State::Working(..) => {}
            _ if failing_since.elapsed() > Duration::from_secs(60) => return Err(last_error),
            _ => {}
        }
        state = match pass(state, server, side) {
            Ok((next, work)) => {
                idle.idle(work);
                next
            }
            Err(error) => {
                println!("{error}. Reconnecting");
                last_error = error;
                State::Pausing(Instant::now() + Duration::from_millis(500))
            }
        };
    }
    Ok(())
}

/// One pass of the loop. Takes the state, and returns the state for the next pass and how much work it
/// did. After an error, the state and everything that it owns are gone.
fn pass<Session>(
    state: State<Session>,
    server: &Server,
    side: &mut impl Side<Session = Session>,
) -> Result<(State<Session>, i32), Box<dyn Error>> {
    let next = match state {
        State::Working(mut session, since) => {
            return Ok(match side.step(&mut session)? {
                ControlFlow::Continue(work) => (State::Working(session, since), work),
                ControlFlow::Break(()) => (State::Finished, 0),
            });
        }
        State::Pausing(until) if Instant::now() >= until => State::WaitingForDriver,
        // Looks once. A driver writes its heartbeat about once a second
        State::WaitingForDriver
            if Aeron::is_driver_active(&cformat!("{}", server.aeron_dir()), Duration::from_secs(3)) =>
        {
            State::Connecting(Connecting::start(server)?)
        }
        State::Connecting(connecting) => {
            connecting.client.check_open()?;
            match connecting.archive.poll()? {
                Some(archive) => {
                    let connection = Connection {
                        client: connecting.client,
                        archive_context: connecting.archive_context,
                        archive,
                    };
                    State::Working(side.start(connection)?, Instant::now())
                }
                None => State::Connecting(connecting),
            }
        }
        // Nothing has changed
        waiting => waiting,
    };
    Ok((next, 0))
}
// ANCHOR_END: run

/// A message that the recording may not hold yet.
struct Message {
    /// The message. Here it is only its sequence number.
    bytes: [u8; 8],
    /// The position that `offer` returned for it.
    end: i64,
}

struct Publisher {
    /// The sequence number of the next new message.
    next: u64,
    /// When there is a next new message.
    next_at: Instant,
    /// Oldest first. If this process can crash too, keep these on disk.
    unrecorded: VecDeque<Message>,
    /// How many of them this session has sent.
    sent: usize,
}

struct PublisherSession {
    output: Output,
    connection: Connection,
}

enum Output {
    /// The driver has not added the publication yet.
    Adding {
        adding: AeronAsyncAddExclusivePublication,
        /// The recording to continue. `None` starts the first one.
        stopped: Option<RecordingDescriptor>,
    },
    Added {
        publication: AeronExclusivePublication,
        /// `None` until the Archive records, which it must do by `deadline`.
        recording: Option<RecordingProgress>,
        deadline: Instant,
    },
}

impl Side for Publisher {
    type Session = PublisherSession;

    // ANCHOR: resume_recording
    /// Adds a publication that continues the recording where it stopped. The session then sends every
    /// message left again.
    fn start(&mut self, connection: Connection) -> Result<PublisherSession, Box<dyn Error>> {
        let stopped = connection.archive.find_recording_for_stream(STREAM)?;
        let channel = AeronUriStringBuilder::ipc()?;
        if let Some(recording) = &stopped {
            // `None`: the Archive still records the old publication. Try again later
            let stop = recording.stop_position.ok_or("the recording is still open")?;
            self.forget_recorded(stop);
            println!("publisher: {} messages were not recorded", self.sent);
            self.sent = 0;
            channel.session_id(SessionId::Id(recording.session_id))?;
            channel.set_initial_position(stop, recording.initial_term_id, recording.term_buffer_length)?;
            channel.mtu_length(recording.mtu_length)?;
        }
        // The publication first: the driver refuses it while the old one still exists
        let adding = connection
            .client
            .async_add_exclusive_publication(&channel.build()?, STREAM)?;
        Ok(PublisherSession {
            output: Output::Adding { adding, stopped },
            connection,
        })
    }
    // ANCHOR_END: resume_recording

    // ANCHOR: publish
    fn step(&mut self, session: &mut PublisherSession) -> Result<ControlFlow<(), i32>, Box<dyn Error>> {
        let Connection { client, archive, .. } = &session.connection;
        client.check_open()?;
        // Returns the error of an Archive that cannot record
        archive.do_work()?;
        match &mut session.output {
            Output::Adding { adding, stopped } => {
                if let Some(publication) = adding.poll()? {
                    record(archive, &publication, stopped.as_ref())?;
                    session.output = Output::Added {
                        publication,
                        recording: None,
                        deadline: Instant::now() + TIMEOUT,
                    };
                }
                Ok(ControlFlow::Continue(0))
            }
            Output::Added {
                publication,
                recording,
                deadline,
            } => {
                let Some(progress) = recording else {
                    // Send nothing until the Archive records. Look once on each pass
                    *recording = archive.poll_for_recording(STREAM, publication.session_id())?;
                    if recording.is_none() && Instant::now() > *deadline {
                        return Err("the Archive does not record".into());
                    }
                    return Ok(ControlFlow::Continue(0));
                };
                // If only the Archive dies, the client stays open and this is the first sign
                let RecordingState::Recording(recorded) = progress.check()? else {
                    return Err("the recording stopped".into());
                };
                self.forget_recorded(recorded);
                // Stop only when the last message is recorded too
                if self.next == MESSAGES && self.unrecorded.is_empty() {
                    return Ok(ControlFlow::Break(()));
                }
                Ok(ControlFlow::Continue(self.send(publication)?))
            }
        }
    }
    // ANCHOR_END: publish
}

// ANCHOR: record
/// Asks the Archive to record `publication`, as the continuation of `stopped` if there is one.
fn record(
    archive: &AeronArchive,
    publication: &AeronExclusivePublication,
    stopped: Option<&RecordingDescriptor>,
) -> Result<(), Box<dyn Error>> {
    let channel = cformat!("aeron:ipc?session-id={}", publication.session_id());
    let (local, auto_stop) = (SourceLocation::Local, AutoStop::Enabled);
    match stopped {
        Some(recording) => archive.extend_recording(recording.recording_id, &channel, STREAM, local, auto_stop)?,
        None => archive.start_recording(&channel, STREAM, local, auto_stop)?,
    };
    Ok(())
}
// ANCHOR_END: record

impl Publisher {
    /// Offers one message. `sent` counts the messages in the queue that this session has sent.
    fn send(&mut self, publication: &AeronExclusivePublication) -> Result<i32, AeronOfferError> {
        let now = Instant::now();
        if self.sent == self.unrecorded.len() && self.next < MESSAGES && now >= self.next_at {
            let bytes = self.next.to_le_bytes();
            self.unrecorded.push_back(Message { bytes, end: 0 });
            self.next += 1;
            self.next_at = now + MESSAGE_INTERVAL;
        }
        let Some(message) = self.unrecorded.get_mut(self.sent) else {
            return Ok(0);
        };
        match publication.offer(&message.bytes) {
            Ok(end) => {
                message.end = end;
                self.sent += 1;
                Ok(1)
            }
            Err(error) if error.is_retryable() => Ok(0),
            Err(error) => Err(error),
        }
    }

    /// Drops the messages that this session has sent and the recording holds.
    fn forget_recorded(&mut self, recorded: i64) {
        while self.sent > 0 && self.unrecorded[0].end <= recorded {
            self.unrecorded.pop_front();
            self.sent -= 1;
        }
    }
}

#[derive(Default)]
struct Consumer {
    /// The end of a message that is processed and recorded. The next session starts there.
    /// Save it to disk to survive a restart of this process.
    stored: Option<i64>,
    /// The next sequence number expected. Save it with the state that the messages change.
    next: u64,
    repeats: u64,
    gap: bool,
    /// `next`, for the thread that causes the crash.
    processed: Arc<AtomicU64>,
}

struct ConsumerSession {
    connection: Connection,
    subscription: AeronArchivePersistentSubscription,
    left_live: Rc<Cell<bool>>,
    recording_id: i64,
    /// `None` while nobody records.
    recording: Option<RecordingProgress>,
    /// How far the recording got, as far as this session knows.
    recorded: i64,
    /// The end of the last processed message.
    last: Option<i64>,
    /// The end of a processed message that waits to be recorded.
    waiting: Option<i64>,
    checked: Instant,
}

/// Notes that the subscription has left the live stream.
struct LeftLive(Rc<Cell<bool>>);
impl PersistentSubscriptionListener for LeftLive {
    fn on_live_left(&self) {
        self.0.set(true);
    }
}

impl Side for Consumer {
    type Session = ConsumerSession;

    // ANCHOR: subscribe
    fn start(&mut self, connection: Connection) -> Result<ConsumerSession, Box<dyn Error>> {
        let descriptor = connection
            .archive
            .find_recording_for_stream(STREAM)?
            .ok_or("nothing is recorded yet")?;
        let recording_id = descriptor.recording_id;
        let recording = connection.archive.poll_for_recording_id(recording_id)?;
        if recording.is_none() && descriptor.stop_position.is_none() {
            return Err("the recording is just starting or stopping".into());
        }
        let left_live = Rc::new(Cell::new(false));
        let subscription =
            PersistentSubscriptionBuilder::new_with_aeron(&connection.archive_context, &connection.client)?
                .live_channel(CHANNEL.to_str()?)?
                .live_stream_id(STREAM)
                .replay_channel("aeron:udp?endpoint=localhost:0")?
                .replay_stream_id(STREAM + 1)
                .recording_id(recording_id)
                .start_position(self.stored.map_or(StartPosition::Beginning, StartPosition::At))
                .listener(LeftLive(left_live.clone()))
                .build()?;
        Ok(ConsumerSession {
            connection,
            subscription,
            left_live,
            recording_id,
            recording,
            recorded: descriptor.stop_position.unwrap_or(0),
            last: self.stored,
            waiting: self.stored,
            checked: Instant::now(),
        })
    }
    // ANCHOR_END: subscribe

    // ANCHOR: consume
    fn step(&mut self, session: &mut ConsumerSession) -> Result<ControlFlow<(), i32>, Box<dyn Error>> {
        let last = &mut session.last;
        let work = session.subscription.poll_messages(
            |message, header| {
                if self.on_message(message) {
                    *last = Some(header.position());
                }
            },
            10,
        )?;
        self.processed.store(self.next, Ordering::Relaxed);
        // A gap ends the session for good: trying again does not bring the message back
        if self.next == MESSAGES || self.gap {
            return Ok(ControlFlow::Break(()));
        }
        // The live stream can be ahead of the recording. Start again from the stored position
        if session.left_live.get() {
            return Err("the live stream was lost".into());
        }
        if session.subscription.has_failed() {
            return Err(format!("{:?}", session.subscription.get_failure_reason_owned()).into());
        }
        if work.is_idle() {
            session.connection.client.check_open()?;
        }
        if session.checked.elapsed() > Duration::from_millis(100) {
            session.checked = Instant::now();
            session.look_at_the_recording()?;
            // Store the end of your own message, never `recorded`: that can be far ahead of you
            if session.waiting <= Some(session.recorded) {
                self.stored = session.waiting;
                session.waiting = session.last;
            }
        }
        Ok(ControlFlow::Continue(work.get()))
    }
    // ANCHOR_END: consume
}

impl ConsumerSession {
    // ANCHOR: look_at_the_recording
    /// Updates `recorded`. Never waits.
    fn look_at_the_recording(&mut self) -> Result<(), Box<dyn Error>> {
        self.connection.archive.do_work()?;
        match &self.recording {
            Some(recording) => match recording.check()? {
                RecordingState::Recording(position) => self.recorded = position,
                _ => return Err("the recording stopped".into()),
            },
            // Nobody records, so `recorded` does not change. See if the publisher is back
            None => self.recording = self.connection.archive.poll_for_recording_id(self.recording_id)?,
        }
        Ok(())
    }
    // ANCHOR_END: look_at_the_recording
}

impl Consumer {
    // ANCHOR: on_message
    /// Returns `false` once a message is missing.
    fn on_message(&mut self, message: &[u8]) -> bool {
        let sequence = message.first_chunk().map_or(0, |bytes| u64::from_le_bytes(*bytes));
        if sequence > self.next && !self.gap {
            eprintln!("consumer: LOST: expected message {}, received {sequence}", self.next);
            self.gap = true;
        }
        if self.gap {
            return false;
        }
        if sequence < self.next {
            self.repeats += 1;
            return true;
        }
        // Process the message here
        self.next += 1;
        true
    }
    // ANCHOR_END: on_message
}

/// Reads the recording from its start, to count what it holds.
#[derive(Default)]
struct Auditor(Consumer);

impl Side for Auditor {
    type Session = ConsumerSession;

    fn start(&mut self, connection: Connection) -> Result<ConsumerSession, Box<dyn Error>> {
        // Afresh each time, or what it reads again after an error would count as recorded twice
        self.0 = Consumer::default();
        self.0.start(connection)
    }

    fn step(&mut self, session: &mut ConsumerSession) -> Result<ControlFlow<(), i32>, Box<dyn Error>> {
        self.0.step(session)
    }
}

/// The media driver and the Archive, in one Java process.
struct Server {
    root: String,
    control_channel: String,
}

impl Server {
    fn aeron_dir(&self) -> String {
        format!("{}/shm", self.root)
    }

    fn errors(&self) -> String {
        format!("{}/java-errors.log", self.root)
    }

    fn start(&self) -> Result<Child, Box<dyn Error>> {
        let child = Command::new("java")
            .args(["--add-opens", "java.base/jdk.internal.misc=ALL-UNNAMED", "-cp"])
            .arg(EmbeddedArchiveMediaDriverProcess::aeron_all_jar()?)
            .arg(format!("-Daeron.dir={}", self.aeron_dir()))
            .arg(format!("-Daeron.archive.dir={}/archive", self.root))
            .arg(format!("-Daeron.archive.control.channel={}", self.control_channel))
            .arg("-Daeron.archive.replication.channel=aeron:udp?endpoint=localhost:0")
            .arg("-Daeron.archive.recording.events.enabled=false")
            .arg("io.aeron.archive.ArchivingMediaDriver")
            .stdout(Stdio::null())
            .stderr(File::options().create(true).append(true).open(self.errors())?)
            .spawn()?;
        Ok(child)
    }
}

/// Keeps the server running until everything is done, as systemd or Kubernetes would.
/// Kills it once.
fn supervise(server: &Server, processed: &AtomicU64, done: impl Fn() -> bool) -> Result<(), Box<dyn Error>> {
    let start = Instant::now();
    let mut child = server.start()?;
    let mut crashed = false;
    while !done() && start.elapsed() < Duration::from_secs(120) {
        sleep(Duration::from_millis(500));
        if !crashed && processed.load(Ordering::Relaxed) > CRASH_AFTER {
            println!("killing the media driver and the Archive");
            child.kill()?;
            crashed = true;
        }
        // A new server refuses the directories of a killed one for about 10 s, so keep trying
        if child.try_wait()?.is_some() {
            child = server.start()?;
        }
    }
    child.kill()?;
    child.wait()?;
    if !done() {
        let errors = fs::read_to_string(server.errors()).unwrap_or_default();
        return Err(format!("not finished after 120 s. Java's errors:\n{errors}").into());
    }
    if !crashed {
        return Err("everything was done before the crash".into());
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let [port] = find_unused_udp_ports(9600).ok_or("no free UDP port")?;
    let server = Server {
        root: format!("target/aeron/{}_reconnect", Aeron::nano_clock()),
        control_channel: format!("aeron:udp?endpoint=localhost:{port}"),
    };
    fs::create_dir_all(&server.root)?;

    let mut publisher = Publisher {
        next: 0,
        next_at: Instant::now(),
        unrecorded: VecDeque::new(),
        sent: 0,
    };
    let (mut consumer, mut auditor) = (Consumer::default(), Auditor::default());
    let processed = consumer.processed.clone();
    // A real program clears this in its signal handler
    let running = AtomicBool::new(true);
    let give_up = |name: &str, result: Result<(), Box<dyn Error>>| {
        if let Err(error) = result {
            eprintln!("{name}: {error}. Giving up");
        }
    };
    thread::scope(|scope| {
        let publishing = scope.spawn(|| give_up("publisher", run(&running, &server, &mut publisher)));
        let consuming = scope.spawn(|| give_up("consumer", run(&running, &server, &mut consumer)));
        // Then read the recording from its start: it must hold every message
        let auditing = scope.spawn(|| {
            let _ = (publishing.join(), consuming.join());
            give_up("auditor", run(&running, &server, &mut auditor));
        });
        if let Err(error) = supervise(&server, &processed, || auditing.is_finished()) {
            eprintln!("{error}");
            std::process::exit(1);
        }
    });
    fs::remove_dir_all(&server.root)?;

    let recorded = &auditor.0;
    println!(
        "processed {} messages, dropped {} repeats, found {} in the recording",
        consumer.next, consumer.repeats, recorded.next
    );
    if (consumer.next, recorded.next, recorded.repeats) != (MESSAGES, MESSAGES, 0) {
        return Err("messages were lost, or recorded twice".into());
    }
    Ok(())
}
