//! # Reconnect after a driver and Archive crash
//!
//! A publisher sends numbered messages that the Archive records. A consumer reads them with a
//! persistent subscription. Part-way through, the media driver and the Archive are killed and
//! started again. Both sides reconnect by themselves, and every message arrives.
//!
//! The publisher and the consumer share nothing here, so each can move to its own process.
//! Three rules keep every message:
//!
//! - The publisher keeps a copy of each message until it is recorded, and sends the rest again.
//! - The consumer stores the position of a message it has processed, once that is recorded.
//! - The consumer drops the messages it gets twice, by sequence number.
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
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

const CHANNEL: &CStr = c"aeron:ipc";
const STREAM: i32 = 5001;
const MESSAGES: u64 = 20_000;
/// Kill the driver and the Archive after this many. For 10 seconds neither client notices.
const CRASH_AFTER: u64 = 5_000;
const TIMEOUT: Duration = Duration::from_secs(10);

// ANCHOR: connect
/// Creates a client and an Archive connection. Both end with the media driver.
fn connect(server: &Server) -> Result<(Aeron, AeronArchiveContext, AeronArchive), Box<dyn Error>> {
    let client = Aeron::connect_dir(&server.aeron_dir())?;
    let archive_context = AeronArchiveContext::new()?;
    archive_context.set_aeron(&client)?;
    archive_context.set_control_request_channel(&cformat!("{}", server.control_channel))?;
    archive_context.set_control_response_channel(c"aeron:udp?endpoint=localhost:0")?;
    let archive = archive_context.connect(TIMEOUT)?;
    Ok((client, archive_context, archive))
}

/// Runs `session` until it finishes or `running` turns false. After an error, everything it created is
/// dropped and it runs again. A wrong setting fails every time, so it gives up after a minute without a
/// session that lasted.
fn keep_running(
    running: &AtomicBool,
    mut session: impl FnMut() -> Result<(), Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let mut failing_since = Instant::now();
    while running.load(Ordering::Relaxed) {
        let started = Instant::now();
        let Err(error) = session() else { return Ok(()) };
        // Connecting alone takes up to `TIMEOUT` for the driver and again for the Archive
        if started.elapsed() > 3 * TIMEOUT {
            failing_since = Instant::now();
        }
        if failing_since.elapsed() > Duration::from_secs(60) {
            return Err(error);
        }
        println!("{error}. Reconnecting");
        sleep(Duration::from_millis(500));
    }
    Ok(())
}
// ANCHOR_END: connect

/// Follows how far the recording has got. `None` while nothing records it.
fn follow_recording(client: &Aeron, archive: &AeronArchive, recording_id: i64) -> Option<RecordingProgress> {
    let counters = client.counters_reader();
    // The Archive gets a new ID each time it starts, so ask the current connection
    let archive_id = archive.get_archive_id();
    let counter_id = RecordingPos::find_counter_id_by_recording_id(&counters, recording_id, Some(archive_id))?;
    RecordingProgress::new(client, counter_id).ok()
}

/// A message that the recording may not hold yet.
struct Message {
    /// The message. Here it is only its sequence number.
    bytes: [u8; 8],
    /// The position that `offer` returned for it.
    end: i64,
}

#[derive(Default)]
struct Publisher {
    /// The sequence number of the next new message.
    next: u64,
    /// Oldest first. If this process can crash too, keep these on disk.
    unrecorded: VecDeque<Message>,
    /// How many of them this session has sent.
    sent: usize,
}

impl Publisher {
    fn session(&mut self, server: &Server) -> Result<(), Box<dyn Error>> {
        let (client, _archive_context, archive) = connect(server)?;
        let publication = match archive.find_recording_for_stream(STREAM)? {
            Some(recording) => self.resume(&client, &archive, &recording)?,
            None => {
                let publication = client.add_exclusive_publication(CHANNEL, STREAM, TIMEOUT)?;
                archive.start_recording(CHANNEL, STREAM, SourceLocation::Local, AutoStop::Enabled)?;
                publication
            }
        };
        // Send nothing until the Archive records
        let start = Instant::now();
        let progress = loop {
            if let Some(recording) = archive.find_recording_for_stream(STREAM)?
                && let Some(progress) = follow_recording(&client, &archive, recording.recording_id)
            {
                break progress;
            }
            if start.elapsed() > TIMEOUT {
                return Err("the recording did not start".into());
            }
            sleep(Duration::from_millis(1));
        };

        // ANCHOR: publish
        // Stop only when the last message is recorded too
        while self.next < MESSAGES || !self.unrecorded.is_empty() {
            client.check_open()?;
            // If only the Archive dies, the client stays open and this is the only sign
            let RecordingState::Recording(recorded) = progress.check()? else {
                return Err("the recording stopped".into());
            };
            self.forget_recorded(recorded);
            if self.sent == self.unrecorded.len() && self.next < MESSAGES {
                let bytes = self.next.to_le_bytes();
                self.unrecorded.push_back(Message { bytes, end: 0 });
                self.next += 1;
            }
            if let Some(message) = self.unrecorded.get_mut(self.sent) {
                match publication.offer(&message.bytes) {
                    Ok(end) => {
                        message.end = end;
                        self.sent += 1;
                    }
                    Err(error) if error.is_retryable() => {}
                    Err(error) => return Err(error.into()),
                }
            }
            sleep(Duration::from_millis(1));
        }
        // ANCHOR_END: publish
        Ok(())
    }

    // ANCHOR: resume_recording
    /// Drops the messages that this session has sent and the recording holds.
    fn forget_recorded(&mut self, recorded: i64) {
        while self.sent > 0 && self.unrecorded[0].end <= recorded {
            self.unrecorded.pop_front();
            self.sent -= 1;
        }
    }

    /// Continues the recording where it stopped. The session then sends every message left again.
    fn resume(
        &mut self,
        client: &Aeron,
        archive: &AeronArchive,
        recording: &RecordingDescriptor,
    ) -> Result<AeronExclusivePublication, Box<dyn Error>> {
        // `None`: the Archive still records the old publication. Try again later
        let stop = recording.stop_position.ok_or("the recording is still open")?;
        self.forget_recorded(stop);
        println!("publisher: {} messages were not recorded", self.sent);
        self.sent = 0;

        let channel = AeronUriStringBuilder::ipc()?;
        channel.session_id(SessionId::Id(recording.session_id))?;
        let recorded_channel = channel.build()?;
        channel.set_initial_position(stop, recording.initial_term_id, recording.term_buffer_length)?;
        channel.mtu_length(recording.mtu_length)?;
        // The publication first: the driver refuses it while the old one still exists
        let publication = client.add_exclusive_publication(&channel.build()?, STREAM, TIMEOUT)?;
        archive.extend_recording(
            recording.recording_id,
            &recorded_channel,
            STREAM,
            SourceLocation::Local,
            AutoStop::Enabled,
        )?;
        Ok(publication)
    }
    // ANCHOR_END: resume_recording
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
}

/// Notes that the subscription has left the live stream.
struct LeftLive(Rc<Cell<bool>>);
impl PersistentSubscriptionListener for LeftLive {
    fn on_live_left(&self) {
        self.0.set(true);
    }
}

impl Consumer {
    fn session(&mut self, server: &Server, processed: &AtomicU64) -> Result<(), Box<dyn Error>> {
        let (client, archive_context, archive) = connect(server)?;
        let recording = archive
            .find_recording_for_stream(STREAM)?
            .ok_or("nothing is recorded yet")?;
        let recording_id = recording.recording_id;
        let left_live = Rc::new(Cell::new(false));
        let subscription = PersistentSubscriptionBuilder::new_with_aeron(&archive_context, &client)?
            .live_channel(CHANNEL.to_str()?)?
            .live_stream_id(STREAM)
            .replay_channel("aeron:udp?endpoint=localhost:0")?
            .replay_stream_id(STREAM + 1)
            .recording_id(recording_id)
            .start_position(self.stored.map_or(StartPosition::Beginning, StartPosition::At))
            .listener(LeftLive(left_live.clone()))
            .build()?;

        // ANCHOR: consume
        // The ends of two processed messages: the last one, and one that waits to be recorded
        let (mut last, mut waiting) = (self.stored, self.stored);
        let mut progress: Option<RecordingProgress> = None;
        let mut checked = Instant::now();
        // A gap ends the loop: trying again does not bring the message back
        while self.next < MESSAGES && !self.gap {
            let work = subscription.poll_messages(
                |message, header| {
                    if self.on_message(message) {
                        last = Some(header.position());
                    }
                },
                10,
            )?;
            processed.store(self.next, Ordering::Relaxed);

            // The live stream can be ahead of the recording. Start again from the stored position
            if left_live.get() {
                return Err("the live stream was lost".into());
            }
            if subscription.has_failed() {
                return Err(format!("{:?}", subscription.get_failure_reason_owned()).into());
            }
            if checked.elapsed() > Duration::from_millis(100) {
                checked = Instant::now();
                let recorded = match &progress {
                    Some(progress) => match progress.check()? {
                        RecordingState::Recording(position) => position,
                        _ => return Err("the recording stopped".into()),
                    },
                    // Nobody records at the moment, so ask the Archive
                    None => {
                        progress = follow_recording(&client, &archive, recording_id);
                        archive.get_max_recorded_position(recording_id)?
                    }
                };
                // Store the end of your own message, never `recorded`: that can be far ahead of you
                if waiting <= Some(recorded) {
                    self.stored = waiting;
                    waiting = last;
                }
            }
            if work.is_idle() {
                client.check_open()?;
                sleep(Duration::from_millis(1));
            }
        }
        // ANCHOR_END: consume
        Ok(())
    }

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
    if done() {
        Ok(())
    } else {
        let errors = fs::read_to_string(server.errors()).unwrap_or_default();
        Err(format!("not finished after 120 s. Java's errors:\n{errors}").into())
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let [port] = find_unused_udp_ports(9600).ok_or("no free UDP port")?;
    let server = Server {
        root: format!("target/aeron/{}_reconnect", Aeron::nano_clock()),
        control_channel: format!("aeron:udp?endpoint=localhost:{port}"),
    };
    fs::create_dir_all(&server.root)?;

    let (mut publisher, mut consumer, mut auditor) = (Publisher::default(), Consumer::default(), Consumer::default());
    let processed = AtomicU64::new(0);
    // A real program clears this in its signal handler
    let running = AtomicBool::new(true);
    let keep = |name: &str, session: &mut dyn FnMut() -> Result<(), Box<dyn Error>>| {
        if let Err(error) = keep_running(&running, || {
            session().map_err(|error| format!("{name}: {error}").into())
        }) {
            eprintln!("{error}. Giving up");
        }
    };
    thread::scope(|scope| {
        let publishing = scope.spawn(|| keep("publisher", &mut || publisher.session(&server)));
        let consuming = scope.spawn(|| keep("consumer", &mut || consumer.session(&server, &processed)));
        // Then read the recording from its start: it must hold every message
        let auditing = scope.spawn(|| {
            let _ = (publishing.join(), consuming.join());
            // Afresh each time, or what it reads again after an error would count as recorded twice
            keep("auditor", &mut || {
                auditor = Consumer::default();
                auditor.session(&server, &AtomicU64::new(0))
            });
        });
        if let Err(error) = supervise(&server, &processed, || auditing.is_finished()) {
            eprintln!("{error}");
            std::process::exit(1);
        }
    });
    fs::remove_dir_all(&server.root)?;

    println!(
        "processed {} messages, dropped {} repeats, found {} in the recording",
        consumer.next, consumer.repeats, auditor.next
    );
    if (consumer.next, auditor.next, auditor.repeats) != (MESSAGES, MESSAGES, 0) {
        return Err("messages were lost, or recorded twice".into());
    }
    Ok(())
}
