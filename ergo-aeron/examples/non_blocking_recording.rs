//! # Record a stream from a loop that does not wait
//!
//! A state machine that connects to an Aeron Archive, records a publication and follows how far the
//! recording has got. The loop calls [`State::step`] on each pass. A step looks once and returns, so
//! the loop can do other work between two steps.
//!
//! ```text
//! Connecting -> AddingPublication -> FindingRecording -> Publishing -> Finished
//! ```
//!
//! Every step can also end the machine with an error. Nothing is tried again for ever:
//!
//! | What happens | What fails |
//! | --- | --- |
//! | The Archive does not answer | The `poll` of the connection, after the message timeout |
//! | The Archive refuses to record | `start_recording`, or `do_work` if the Archive finds out later |
//! | No recording appears | The deadline of `FindingRecording` |
//! | The recording stops | `RecordingProgress::check` returns `Stopped` |
//! | The Archive goes away | `do_work`, or `check` returns `Stopped`. By default after about 10 seconds |
//! | The media driver goes away | `check_open`. By default after about 10 seconds |
//!
//! **One step blocks: `start_recording` waits for the Archive's answer.** It waits for one round
//! trip, and at most for the message timeout of the Archive context, 10 seconds by default. So
//! start the recording before the loop takes on time-critical work, or run this machine on a thread
//! of its own.
//!
//! Needs `java` on `PATH`. Outside the repository, set `ERGO_AERON_ARCHIVE_JAR` to an `aeron-all` jar.
//!
//! ```bash
//! cargo run --release --features archive,media-driver --example non_blocking_recording
//! ```
//!
//! See [waiting for a recording](https://mimran1980.github.io/ergo-aeron/docs/archive-guide.html#waiting-for-a-recording).

use ergo_aeron::testing::{EmbeddedArchiveMediaDriverProcess, find_unused_udp_ports};
use ergo_aeron::*;
use std::error::Error;
use std::time::{Duration, Instant};

const STREAM_ID: i32 = 4101;
const MESSAGES: u64 = 1_000;
/// How long the Archive may take to answer a request, and then to start the recording.
const TIMEOUT: Duration = Duration::from_secs(20);

// ANCHOR: states
/// Each state owns what exists by then.
pub enum State {
    /// The Archive has not answered yet.
    Connecting(AeronArchiveAsyncConnect),
    /// The media driver has not added the publication yet.
    AddingPublication {
        archive: AeronArchive,
        adding: AeronAsyncAddExclusivePublication,
    },
    /// The Archive has accepted the request, and does not record yet.
    FindingRecording {
        archive: AeronArchive,
        publication: AeronExclusivePublication,
        deadline: Instant,
    },
    /// The Archive records what the publication sends.
    Publishing {
        archive: AeronArchive,
        publication: AeronExclusivePublication,
        recording: RecordingProgress,
        sent: u64,
    },
    /// The recording has every message, up to `position`.
    Finished { recording_id: i64, position: i64 },
}
// ANCHOR_END: states

impl State {
    /// Starts to connect. Waits for one round trip to the media driver, some 30 ms with a default client.
    pub fn connect(archive_context: &AeronArchiveContext) -> Result<Self, AeronCError> {
        Ok(Self::Connecting(archive_context.async_connect()?))
    }

    /// Does what is possible now. Takes the state, and returns the state for the next pass and how much
    /// work it did. When there is nothing to do yet, that is the same state.
    ///
    /// After an error, the state and everything that it owns are gone.
    pub fn step(self, client: &Aeron) -> Result<(Self, i32), Box<dyn Error>> {
        // The media driver has gone
        client.check_open()?;
        match self {
            Self::Connecting(connecting) => {
                let Some(archive) = connecting.poll()? else {
                    return Ok((Self::Connecting(connecting), 0));
                };
                let adding = client.async_add_exclusive_publication(c"aeron:ipc", STREAM_ID)?;
                Ok((Self::AddingPublication { archive, adding }, 1))
            }
            Self::AddingPublication { archive, adding } => {
                let work = archive.do_work()?;
                let Some(publication) = adding.poll()? else {
                    return Ok((Self::AddingPublication { archive, adding }, work));
                };
                // Record this publication only, not others on the stream
                let channel = cformat!("aeron:ipc?session-id={}", publication.session_id());
                // The one call that blocks
                archive.start_recording(&channel, STREAM_ID, SourceLocation::Local, AutoStop::Enabled)?;
                let next = Self::FindingRecording {
                    archive,
                    publication,
                    deadline: Instant::now() + TIMEOUT,
                };
                Ok((next, work + 1))
            }
            // ANCHOR: find
            Self::FindingRecording {
                archive,
                publication,
                deadline,
            } => {
                // Returns the error of an Archive that accepted the request and then could not record
                let work = archive.do_work()?;
                let next = match archive.poll_for_recording(STREAM_ID, publication.session_id())? {
                    Some(recording) => Self::Publishing {
                        archive,
                        publication,
                        recording,
                        sent: 0,
                    },
                    None if Instant::now() > deadline => {
                        return Err("the Archive did not start to record in time".into());
                    }
                    // Look again on the next pass
                    None => Self::FindingRecording {
                        archive,
                        publication,
                        deadline,
                    },
                };
                Ok((next, work))
            }
            // ANCHOR_END: find
            Self::Publishing {
                archive,
                publication,
                recording,
                mut sent,
            } => {
                let mut work = archive.do_work()?;
                let recording_id = recording.recording_id();
                let RecordingState::Recording(recorded) = recording.check()? else {
                    return Err(format!("recording {recording_id} stopped").into());
                };
                if sent < MESSAGES {
                    match publication.offer(&sent.to_le_bytes()) {
                        Ok(_) => {
                            sent += 1;
                            work += 1;
                        }
                        // Offer it again on the next pass
                        Err(error) if error.is_retryable() => {}
                        Err(error) => return Err(error.into()),
                    }
                } else if recorded >= publication.position() {
                    let position = recorded;
                    return Ok((Self::Finished { recording_id, position }, work));
                }
                let next = Self::Publishing {
                    archive,
                    publication,
                    recording,
                    sent,
                };
                Ok((next, work))
            }
            finished @ Self::Finished { .. } => Ok((finished, 0)),
        }
    }
}

/// The rest of your service. Returns how much work it did.
fn do_other_work() -> i32 {
    0
}

fn main() -> Result<(), Box<dyn Error>> {
    let [request, events] = find_unused_udp_ports(9800).ok_or("no free UDP ports")?;
    let process = EmbeddedArchiveMediaDriverProcess::start_in(
        "target/aeron",
        "target/aeron",
        &format!("aeron:udp?endpoint=localhost:{request}"),
        "aeron:udp?endpoint=localhost:0",
        &format!("aeron:udp?endpoint=localhost:{events}"),
    )?;
    // Waits for the media driver, up to 10 seconds. Do it before the loop starts
    let client = Aeron::connect_dir(process.aeron_dir())?;
    let archive_context = process.archive_context(&client)?;
    // The limit for connecting, and then for each request
    archive_context.set_message_timeout(TIMEOUT)?;

    // ANCHOR: run
    let mut state = State::connect(&archive_context)?;
    let mut idle = BackoffIdleStrategy::new();
    let (recording_id, position) = loop {
        // An error ends this program. A service goes on with its other work and connects again in the
        // same loop, as the `failure_recovery` example does
        let (next, work) = state.step(&client)?;
        if let State::Finished { recording_id, position } = next {
            break (recording_id, position);
        }
        state = next;
        idle.idle(work + do_other_work());
    };
    // ANCHOR_END: run
    println!("recording {recording_id} has all {MESSAGES} messages, up to position {position}");
    Ok(())
}
