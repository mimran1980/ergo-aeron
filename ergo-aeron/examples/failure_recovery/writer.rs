//! The sending side: the Archive connection, the publication with its recording, and the messages
//! that are not recorded yet. A service that only reads needs none of this file.
//!
//! No request waits for its answer. Each stream has an Archive connection of its own, because two of
//! them on one connection would take each other's answers.
//!
//! A stream has one publisher and one recording here.

use super::service::{CHANNEL, Failure, Level, Settings, Step, Stream, Work, archive_context};
use ergo_aeron::*;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

// ANCHOR: archive
#[derive(Default)]
#[expect(clippy::large_enum_variant, reason = "a stream has one of these")]
pub enum ArchiveLevel {
    #[default]
    Closed,
    Connecting(AeronArchiveAsyncConnect),
    Open {
        archive: AeronArchive,
        writer: Level<Writer>,
    },
}

impl ArchiveLevel {
    pub fn poll(
        &mut self,
        now: Instant,
        client: &Aeron,
        settings: &Settings,
        stream: &mut Stream,
    ) -> Result<Step, Failure> {
        match self {
            Self::Closed => *self = Self::Connecting(archive_context(client, settings)?.async_connect()?),
            // Fails when the Archive has not answered in time
            Self::Connecting(connecting) => {
                if let Some(archive) = connecting.poll()? {
                    stream.made.archive_connections += 1;
                    let writer = Level::new(settings);
                    *self = Self::Open { archive, writer };
                }
            }
            Self::Open { archive, writer } => {
                // The Archive has gone. This looks once, for about 2 ns
                archive.check_open()?;
                let work = writer.run(now, |level| level.poll(now, client, archive, settings, stream))?;
                // The request may still have worked. So the new connection begins with a look at what the
                // Archive has done. The old one refuses a new listing while it works on the last
                if writer.state.deadline().is_some_and(|deadline| now > deadline) {
                    return Err(Failure::Again("the Archive does not answer".into()));
                }
                return Ok(Step::Up(work));
            }
        }
        Ok(Step::Waiting("the Archive to connect"))
    }
}
// ANCHOR_END: archive

// ANCHOR: requests
/// The recordings of a stream.
#[derive(Default)]
struct Found {
    /// The one that this stream has made.
    own: Option<RecordingDescriptor>,
    /// The ID of any other one.
    other: Option<i64>,
}

/// Asks the Archive for the recordings of a stream, without waiting for the answer.
pub struct Listing {
    poller: AeronArchiveRecordingDescriptorPoller,
    found: Rc<RefCell<Found>>,
}

impl Listing {
    fn send(archive: &AeronArchive, stream: &Stream) -> Result<Self, Failure> {
        let found = Rc::new(RefCell::new(Found::default()));
        let (listed, own_session) = (found.clone(), stream.outbox.session_id);
        let on_recording = Handler::new(move |recording: &AeronArchiveRecordingDescriptor| {
            if own_session == Some(recording.session_id()) {
                listed.borrow_mut().own = Some(recording.to_owned());
            } else {
                listed.borrow_mut().other = Some(recording.recording_id());
            }
        });
        let poller = AeronArchiveRecordingDescriptorPoller::new(archive, 10, &on_recording)?;
        let (id, all) = (archive.next_correlation_id(), i32::MAX);
        poller.reset(id, all, &on_recording);
        let proxy = archive.proxy();
        check_sent(proxy.list_recordings_for_uri(id, 0, all, CHANNEL, stream.id))?;
        Ok(Self { poller, found })
    }

    /// `None` means no answer yet.
    fn poll(&mut self) -> Result<Option<Found>, Failure> {
        self.poller.poll()?;
        let answered = self.poller.is_dispatch_complete();
        Ok(answered.then(|| self.found.take()))
    }
}

/// Asks the Archive to record `publication`, without waiting for the answer. `do_work` returns a
/// refusal. The sign of success is that the recording runs.
fn request_recording(
    archive: &AeronArchive,
    publication: &AeronExclusivePublication,
    stream_id: i32,
    stopped: Option<&RecordingDescriptor>,
) -> Result<(), Failure> {
    // This publication only, not others on the stream
    let channel = cformat!("aeron:ipc?session-id={}", publication.session_id());
    let (id, local, auto_stop) = (archive.next_correlation_id(), SourceLocation::Local, AutoStop::Enabled);
    let proxy = archive.proxy();
    check_sent(match stopped {
        Some(recording) => proxy.extend_recording(recording.recording_id, &channel, stream_id, local, auto_stop, id),
        None => proxy.start_recording(&channel, stream_id, local, auto_stop, id),
    })
}

fn check_sent(sent: bool) -> Result<(), Failure> {
    let not_sent = || Failure::Again("the Archive takes no requests".into());
    sent.then_some(()).ok_or_else(not_sent)
}
// ANCHOR_END: requests

// ANCHOR: writer
/// The publication and its recording. They end together: a stopped recording goes on only with a new
/// publication that starts where the recording ends.
#[derive(Default)]
pub enum Writer {
    #[default]
    Closed,
    /// Is there a recording to continue?
    Asking { listing: Listing, deadline: Instant },
    AddingPublication {
        adding: AeronAsyncAddExclusivePublication,
        /// The recording to continue. `None` starts the first one.
        stopped: Option<RecordingDescriptor>,
    },
    /// The Archive does not record yet.
    FindingRecording {
        publication: AeronExclusivePublication,
        deadline: Instant,
    },
    Sending {
        publication: AeronExclusivePublication,
        recording: RecordingProgress,
        /// When to look for a late error of the Archive.
        look_at: Instant,
    },
}

impl Writer {
    /// When the Archive must have answered the last request.
    fn deadline(&self) -> Option<Instant> {
        match self {
            Self::Asking { deadline, .. } | Self::FindingRecording { deadline, .. } => Some(*deadline),
            _ => None,
        }
    }

    fn poll(
        &mut self,
        now: Instant,
        client: &Aeron,
        archive: &AeronArchive,
        settings: &Settings,
        stream: &mut Stream,
    ) -> Result<Step, Failure> {
        match self {
            Self::Closed => {
                let listing = Listing::send(archive, stream)?;
                let deadline = now + settings.timeout;
                *self = Self::Asking { listing, deadline };
            }
            // The listing reads the answers of the Archive itself, so no `do_work` here
            Self::Asking { listing, .. } => {
                let Some(found) = listing.poll()? else {
                    return Ok(Step::Waiting("the list of recordings"));
                };
                let stopped = recording_to_continue(stream, found)?;
                let adding = add_publication(client, stream, stopped.as_ref())?;
                *self = Self::AddingPublication { adding, stopped };
            }
            Self::AddingPublication { adding, stopped } => {
                // Fails for some seconds after a crash, while the driver still has the old publication
                if let Some(publication) = adding.poll()? {
                    stream.made.publications += 1;
                    stream.outbox.session_id = Some(publication.session_id());
                    request_recording(archive, &publication, stream.id, stopped.as_ref())?;
                    let deadline = now + settings.timeout;
                    *self = Self::FindingRecording { publication, deadline };
                }
            }
            Self::FindingRecording { publication, .. } => {
                // Returns the refusal of an Archive that cannot record
                archive.do_work()?;
                let Some(recording) = archive.poll_for_recording(stream.id, publication.session_id())? else {
                    return Ok(Step::Waiting("the recording to start"));
                };
                stream.inbox.recording_id = Some(recording.recording_id());
                *self = Self::Sending {
                    // The clone is a second handle on the same publication
                    publication: publication.clone(),
                    recording,
                    look_at: now,
                };
            }
            Self::Sending {
                publication,
                recording,
                look_at,
            } => {
                // This takes a lock, so not on each pass. It also reads the pings of the Archive, which ends
                // a connection that nobody reads for some minutes
                if now >= *look_at {
                    archive.do_work()?;
                    *look_at = now + Duration::from_millis(100);
                }
                let RecordingState::Recording(recorded) = recording.check()? else {
                    return Err(Failure::Again("the recording stopped".into()));
                };
                let new = stream.outbox.confirm(recorded);
                stream.outbox.send(publication)?;
                if new == 0 && stream.outbox.unrecorded() > 0 {
                    // Without this, a subscriber that never reads again would hold the stream for ever
                    return Ok(Step::Waiting("the next message to be recorded"));
                }
                return Ok(Step::Up(Work {
                    new,
                    moved: new,
                    trouble: false,
                }));
            }
        }
        Ok(Step::Waiting("a recording"))
    }
}
// ANCHOR_END: writer

// ANCHOR: add_publication
/// Which recording to continue. `None` starts the first one.
///
/// A recording that this stream does not know is a reason to stop. New messages would get the numbers of
/// the ones that it holds, and every reader would drop them as repeats.
fn recording_to_continue(stream: &Stream, found: Found) -> Result<Option<RecordingDescriptor>, Failure> {
    let reason = match (found.own, stream.inbox.recording_id, found.other) {
        (Some(own), ..) => return Ok(Some(own)),
        (None, None, None) => return Ok(None),
        (None, Some(id), _) => format!("the Archive has lost recording {id} of stream {}", stream.id),
        (None, None, Some(other)) => format!(
            "stream {} has recording {other}, and this service does not know what it holds. Restore the saved \
             state of the stream, or use a new stream ID",
            stream.id
        ),
    };
    Err(Failure::Stop(reason.into()))
}

/// Adds a publication that starts where the recording has stopped.
fn add_publication(
    client: &Aeron,
    stream: &mut Stream,
    stopped: Option<&RecordingDescriptor>,
) -> Result<AeronAsyncAddExclusivePublication, Failure> {
    let channel = AeronUriStringBuilder::ipc()?;
    let mut start = 0;
    if let Some(recording) = stopped {
        // `None`: the Archive still records the old publication, but soon sees that it has ended
        let still_open = || Failure::Again("the recording is still open".into());
        start = recording.stop_position.ok_or_else(still_open)?;
        channel.session_id(SessionId::Id(recording.session_id))?;
        channel.set_initial_position(start, recording.initial_term_id, recording.term_buffer_length)?;
        channel.mtu_length(recording.mtu_length)?;
    }
    stream.outbox.send_again_from(start);
    Ok(client.async_add_exclusive_publication(&channel.build()?, stream.id)?)
}
// ANCHOR_END: add_publication

// ANCHOR: outbox
/// The messages that the recording may not hold yet, and the last one that it does hold. A crash of the
/// host can cut that one off again.
pub struct Outbox {
    /// The sequence number of the next new message.
    pub next: u64,
    /// Oldest first, each with the position that `offer` returned for it, or 0.
    pub messages: VecDeque<(Vec<u8>, i64)>,
    /// The session of the publication. The recording has it too.
    pub session_id: Option<i32>,
    /// How many messages went out on the present publication.
    sent: usize,
    /// How far the recording has got.
    recorded: i64,
    limit: usize,
}

/// The outbox takes no more messages until some are recorded. Keep the message, and try again on a later
/// pass, or refuse it to whoever sent it to you.
#[derive(Debug)]
pub struct OutboxFull;

impl Outbox {
    pub fn new(limit: usize) -> Self {
        Self {
            next: 0,
            messages: VecDeque::new(),
            session_id: None,
            sent: 0,
            recorded: 0,
            limit,
        }
    }

    /// Takes a message to send, and puts a sequence number in front of it.
    pub fn push(&mut self, message: &[u8]) -> Result<(), OutboxFull> {
        if self.unrecorded() >= self.limit {
            return Err(OutboxFull);
        }
        let message = [&self.next.to_le_bytes(), message].concat();
        self.messages.push_back((message, 0));
        self.next += 1;
        Ok(())
    }

    /// How many messages may not be recorded yet.
    pub fn unrecorded(&self) -> usize {
        let first_is_recorded = self.sent > 0 && self.messages[0].1 <= self.recorded;
        self.messages.len() - usize::from(first_is_recorded)
    }

    /// Notes how far the recording has got, and drops what it holds, except for the last message. Returns
    /// how many messages are recorded now that were not before.
    fn confirm(&mut self, recorded: i64) -> i32 {
        let before = self.unrecorded();
        self.recorded = recorded;
        while self.sent > 1 && self.messages[1].1 <= recorded {
            self.messages.pop_front();
            self.sent -= 1;
        }
        (before - self.unrecorded()) as i32
    }

    /// Drops what the recording holds up to its end at `stop`. The rest goes out again.
    fn send_again_from(&mut self, stop: i64) {
        while self.messages.front().is_some_and(|(_, end)| (1..=stop).contains(end)) {
            self.messages.pop_front();
        }
        // The next publication gives the others new positions
        self.messages.iter_mut().for_each(|(_, end)| *end = 0);
        self.sent = 0;
    }

    /// Offers one message.
    fn send(&mut self, publication: &AeronExclusivePublication) -> Result<(), Failure> {
        let Some((message, end)) = self.messages.get_mut(self.sent) else {
            return Ok(());
        };
        match publication.offer(message) {
            Ok(position) => {
                *end = position;
                self.sent += 1;
                Ok(())
            }
            Err(error) => after_offer(error),
        }
    }
}
// ANCHOR_END: outbox

// ANCHOR: after_offer
pub fn after_offer(error: AeronOfferError) -> Result<(), Failure> {
    match error {
        // Nobody listens, or a subscriber is slow. For some seconds, a dead Archive or driver looks the
        // same. Offer the message again on the next pass
        AeronOfferError::NotConnected | AeronOfferError::BackPressured | AeronOfferError::AdminAction => Ok(()),
        AeronOfferError::Closed => Err(Failure::Again(error.into())),
        // The message is too long, or the stream has reached its last position
        _ => Err(Failure::Stop(error.into())),
    }
}
// ANCHOR_END: after_offer
