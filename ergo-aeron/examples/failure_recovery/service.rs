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
    /// How long a level may fail in a row before the service stops. A wrong setting fails every time.
    /// Make it longer than a restart of the driver and the Archive takes.
    pub give_up_after: Duration,
}

// ANCHOR: level
/// How far a level has got.
pub enum Step {
    /// Something is still missing. Look again on the next pass.
    Waiting,
    /// Everything is there. The number says how many messages were recorded or delivered.
    Up(i32),
}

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
    state: S,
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
    /// a pause. Returns how many messages were recorded or delivered. The only error is `Stop`.
    pub fn run(&mut self, now: Instant, poll: impl FnOnce(&mut S) -> Result<Step, Failure>) -> Result<i32, Failure> {
        if !self.retry.is_due(now) {
            return Ok(0);
        }
        match poll(&mut self.state) {
            Ok(Step::Waiting) => Ok(0),
            Ok(Step::Up(0)) => {
                self.retry.standing(now);
                Ok(0)
            }
            Ok(Step::Up(work)) => {
                self.retry.working();
                Ok(work)
            }
            Err(Failure::Again(error)) => {
                self.state = S::default();
                log_once(&mut self.logged, &error.to_string());
                self.retry.failed(now, error).map_err(Failure::Stop)?;
                Ok(0)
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
/// What one stream keeps when everything else has gone. To survive a restart of this process too, save
/// the messages of the outbox and the numbers of the inbox to disk.
#[derive(Default)]
pub struct Stream {
    pub id: i32,
    pub outbox: Outbox,
    pub inbox: Inbox,
    pub made: Made,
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
    pub fn new(settings: Settings, stream_ids: &[i32]) -> Self {
        let stream = |id: &i32| Stream {
            id: *id,
            ..Stream::default()
        };
        Self {
            client: Level::new(&settings),
            streams: stream_ids.iter().map(stream).collect(),
            settings,
        }
    }

    /// Does what is possible now, and waits for no answer. Call it on each pass of your loop. Only the
    /// pass that creates a client takes some milliseconds.
    ///
    /// `on_message` gets a stream ID and a message, each message once and in order. Returns how many
    /// messages were recorded or delivered.
    ///
    /// # Errors
    ///
    /// The service has given up. End the process, and let systemd or Kubernetes start it again.
    pub fn poll(&mut self, now: Instant, on_message: &mut dyn FnMut(i32, &[u8])) -> Result<i32, Box<dyn Error>> {
        let (settings, streams) = (&self.settings, &mut self.streams);
        self.client
            .run(now, |level| level.poll(now, settings, streams, on_message))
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

/// A failure of one stream does not touch the others. If a stream only sends or only reads, give it one
/// of the two.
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
                let client = Aeron::new(&context)?; // blocks: only for some milliseconds, because a driver runs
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
                Ok(Step::Waiting)
            }
            Self::Open {
                client,
                streams: levels,
            } => {
                // The media driver has gone, or this whole process stood still for too long.
                // Without this, a poll of a dead client returns 0 for ever. It costs about 1 ns
                client.check_open()?;
                let mut work = 0;
                for (levels, stream) in levels.iter_mut().zip(streams) {
                    work += levels
                        .archive
                        .run(now, |level| level.poll(now, client, settings, stream))?;
                    work += levels
                        .reader
                        .run(now, |level| level.poll(now, client, settings, stream, on_message))?;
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
    Ok(context)
}
// ANCHOR_END: archive_context
