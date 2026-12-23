//! The service: what it keeps, its levels, and what a failure means for them.
//!
//! **Nothing repairs an Aeron handle.** Drop it, and make a new one. The only question is how much to
//! drop, and ownership answers it. Each level owns what is made from it:
//!
//! ```text
//! client                                         gone when its media driver has gone
//!  `-- for each stream
//!       |-- Archive connection                   gone when the Archive has gone
//!       |    `-- publication and its recording   gone when either of the two has ended
//!       `-- persistent subscription              gone when it fails, or loses the live stream
//! ```
//!
//! On each pass, look from the top down:
//!
//! 1. Is this level still there? If not, drop it. Everything below goes with it.
//! 2. Make the next thing that is missing. Look once, and never wait.
//! 3. When nothing is missing, do the same for the level below.
//!
//! So an error never has to say what else has gone. **In the `poll` of a level, `?` on an Aeron error
//! means: make this level again.**

use super::reader::{Inbox, Reader};
use super::retry::Retry;
use super::writer::{ArchiveLevel, Outbox};
use ergo_aeron::*;
use std::error::Error;
use std::ffi::{CStr, CString};
use std::time::{Duration, Instant};

pub const CHANNEL: &CStr = c"aeron:ipc";

pub struct Settings {
    pub aeron_dir: CString,
    /// The stream on which the Archive takes requests from its own host. Its default is 10.
    pub archive_stream: i32,
    /// How long the driver may be silent, or the Archive may take to answer, before it counts as
    /// gone. Aeron's default is 10 seconds. With a short one, a pause of the host counts too.
    pub timeout: Duration,
    /// How long a level may fail or wait without progress before the service stops. A wrong setting fails
    /// every time. Make it longer than a restart of the driver and the Archive takes.
    pub give_up_after: Duration,
}

// ANCHOR: level
/// How far a level has got.
pub enum Step {
    /// This must come, and nothing moves. Look again on the next pass, but not for ever.
    Waiting(&'static str),
    /// Everything is there. With no work, there was nothing to do.
    Up(Work),
}

/// What a level did in one pass.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Work {
    /// Messages that were recorded or delivered for the first time.
    pub new: i32,
    /// All messages that moved, also the repeats of a replay.
    pub moved: i32,
    /// This level, or one below, fails or waits.
    pub trouble: bool,
}

const TROUBLE: Work = Work {
    new: 0,
    moved: 0,
    trouble: true,
};

/// Why a level cannot go on.
pub enum Failure {
    /// Drop the level, and make it again after a pause.
    Again(Box<dyn Error>),
    /// Trying again does not help.
    Stop(Box<dyn Error>),
}

impl<E: Error + 'static> From<E> for Failure {
    fn from(error: E) -> Self {
        Self::Again(error.into())
    }
}

/// One level, and when to make it again.
pub struct Level<S> {
    pub state: S,
    retry: Retry,
    /// The last reason in the log.
    logged: String,
}

impl<S: Default> Level<S> {
    pub fn new(settings: &Settings) -> Self {
        Self {
            state: S::default(),
            retry: Retry::new(Duration::from_millis(100), settings.give_up_after),
            logged: String::new(),
        }
    }

    /// Polls the level. After a failure, this drops it with everything below, and starts it again after
    /// a pause. The only error is `Stop`.
    pub fn run(&mut self, now: Instant, poll: impl FnOnce(&mut S) -> Result<Step, Failure>) -> Result<Work, Failure> {
        if !self.retry.is_due(now) {
            return Ok(TROUBLE);
        }
        match poll(&mut self.state) {
            Ok(Step::Waiting(what)) if self.retry.waiting(now) => {
                let error = format!("waited too long for {what}. The last failure: {:?}", self.logged);
                Err(Failure::Stop(error.into()))
            }
            Ok(Step::Waiting(_)) => Ok(TROUBLE),
            Ok(Step::Up(work)) => {
                self.retry.up(now, work);
                Ok(work)
            }
            Err(Failure::Again(error)) => {
                self.state = S::default();
                log_once(&mut self.logged, &error.to_string());
                if self.retry.failed(now) {
                    return Err(Failure::Stop(error));
                }
                Ok(TROUBLE)
            }
            Err(stop) => Err(stop),
        }
    }
}
// ANCHOR_END: level

/// Use your own logger here. The same reason comes ten times a second, so this logs it once. Its first
/// line stays the same, and the others name a request.
fn log_once(logged: &mut String, reason: &str) {
    let first_line = reason.lines().next().unwrap_or_default();
    if logged != first_line {
        eprintln!("trying again: {reason}");
        *logged = first_line.to_owned();
    }
}

// ANCHOR: service
/// What one stream keeps when everything else has gone.
///
/// **This lives in memory. To go on in a new process, save every public field of the outbox and the
/// inbox, and put them back before the first poll.** Without them, the service refuses a stream that
/// already has a recording: it would give new messages the numbers of old ones, and every reader would
/// drop them as repeats.
pub struct Stream {
    pub id: i32,
    /// Turn one of the two off for a stream that only sends or only reads. A reader without a writer needs
    /// [`Inbox::recording_id`].
    pub sends: bool,
    pub reads: bool,
    pub outbox: Outbox,
    pub inbox: Inbox,
    pub made: Made,
}

impl Stream {
    /// A new stream. The outbox takes `limit` messages that are not recorded yet, and then refuses more.
    pub fn new(id: i32, limit: usize) -> Self {
        Self {
            id,
            sends: true,
            reads: true,
            outbox: Outbox::new(limit),
            inbox: Inbox::default(),
            made: Made::default(),
        }
    }
}

/// How often each level was made for a stream.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Made {
    pub clients: u32,
    pub archive_connections: u32,
    pub publications: u32,
    pub subscriptions: u32,
}

pub struct Service {
    pub settings: Settings,
    pub streams: Vec<Stream>,
    client: Level<ClientLevel>,
}

impl Service {
    pub fn new(settings: Settings, streams: Vec<Stream>) -> Self {
        Self {
            client: Level::new(&settings),
            streams,
            settings,
        }
    }

    /// Does what is possible now, and waits for no answer. Call it on each pass of your loop. Only the
    /// pass that creates a client takes some milliseconds.
    ///
    /// `on_message` gets a stream ID and a message, each message once and in order. Returns how many
    /// messages moved, for your idle strategy. That includes repeats, which `on_message` does not get.
    ///
    /// # Errors
    ///
    /// The service has given up. Save [`Self::streams`], then end the process. systemd or Kubernetes
    /// starts it again.
    pub fn poll(&mut self, now: Instant, on_message: &mut dyn FnMut(i32, &[u8])) -> Result<i32, Box<dyn Error>> {
        let (settings, streams) = (&self.settings, &mut self.streams);
        self.client
            .run(now, |level| level.poll(now, settings, streams, on_message))
            .map(|work| work.moved)
            .map_err(|(Failure::Again(error) | Failure::Stop(error))| error)
    }
}
// ANCHOR_END: service

// ANCHOR: client
#[derive(Default)]
enum ClientLevel {
    #[default]
    NoDriver,
    Open {
        client: Aeron,
        /// One for each stream.
        streams: Vec<StreamLevels>,
    },
}

/// While one stream is made again, the others go on.
struct StreamLevels {
    archive: Level<ArchiveLevel>,
    reader: Level<Reader>,
}

impl ClientLevel {
    fn poll(
        &mut self,
        now: Instant,
        settings: &Settings,
        streams: &mut [Stream],
        on_message: &mut dyn FnMut(i32, &[u8]),
    ) -> Result<Step, Failure> {
        match self {
            Self::NoDriver => {
                // Creating a client blocks while no driver runs, so look first
                if !Aeron::is_driver_active(&settings.aeron_dir, settings.timeout / 2) {
                    let error = format!("no media driver runs in {:?}", settings.aeron_dir);
                    return Err(Failure::Again(error.into()));
                }
                let context = AeronContext::new()?;
                context.set_dir(&settings.aeron_dir)?;
                context.set_driver_timeout(settings.timeout)?;
                // If the driver removes its files right after the look, this one pass takes the whole timeout
                let client = Aeron::new(&context)?; // blocks: some milliseconds, because a driver runs
                client.start()?;
                let levels = |stream: &mut Stream| {
                    stream.made.clients += 1;
                    StreamLevels {
                        archive: Level::new(settings),
                        reader: Level::new(settings),
                    }
                };
                *self = Self::Open {
                    client,
                    streams: streams.iter_mut().map(levels).collect(),
                };
                Ok(Step::Up(Work::default()))
            }
            Self::Open {
                client,
                streams: levels,
            } => {
                // The media driver has gone, or this whole process stood still for too long.
                // Without this, a poll of a dead client returns 0 for ever. It costs about 1 ns
                client.check_open()?;
                let mut work = Work::default();
                let mut add = |more: Work| {
                    work.new += more.new;
                    work.moved += more.moved;
                    work.trouble |= more.trouble;
                };
                for (levels, stream) in levels.iter_mut().zip(streams) {
                    if stream.sends {
                        let archive = &mut levels.archive;
                        add(archive.run(now, |level| level.poll(now, client, settings, stream))?);
                    }
                    if stream.reads {
                        let reader = &mut levels.reader;
                        add(reader.run(now, |level| level.poll(now, client, settings, stream, on_message))?);
                    }
                }
                Ok(Step::Up(work))
            }
        }
    }
}
// ANCHOR_END: client

// ANCHOR: archive_context
/// The settings for a connection to the Archive on the client's own media driver.
pub fn archive_context(client: &Aeron, settings: &Settings) -> Result<AeronArchiveContext, AeronCError> {
    let context = AeronArchiveContext::new()?;
    context.set_aeron(client)?;
    context.set_control_request_channel(c"aeron:ipc")?;
    context.set_control_request_stream_id(settings.archive_stream)?;
    // With another response channel, `async_connect` waits for an answer of the driver
    context.set_control_response_channel(c"aeron:ipc?control-mode=response")?;
    context.set_message_timeout(settings.timeout)?;
    // Try to send a request once. The default is 3 times, with a pause in between
    context.set_message_retry_attempts(1)?;
    Ok(context)
}
// ANCHOR_END: archive_context
