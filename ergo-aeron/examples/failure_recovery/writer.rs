//! The sending side: the Archive connection, the publication with its recording, and the messages
//! that are not recorded yet. A service that only reads needs none of this file.
//!
//! No request waits for its answer. Each stream has an Archive connection of its own, because two of
//! them on one connection would take each other's answers.
//!
//! A stream has one publisher and one recording here. If publishers share a stream, save the ID of your
//! recording and continue that one.

use super::service::{CHANNEL, Failure, Level, Settings, Step, Stream, archive_context};
use ergo_aeron::*;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Instant;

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
                return Ok(Step::Up(work));
            }
        }
        Ok(Step::Waiting)
    }
}
// ANCHOR_END: archive

// ANCHOR: requests
/// Asks the Archive for the recordings of a stream, without waiting for the answer.
pub struct Listing {
    poller: AeronArchiveRecordingDescriptorPoller,
    newest: Rc<RefCell<Option<RecordingDescriptor>>>,
}

impl Listing {
    fn send(archive: &AeronArchive, stream_id: i32) -> Result<Self, Failure> {
        let newest = Rc::new(RefCell::new(None));
        let found = newest.clone();
        // They come in the order of their IDs
        let on_recording = Handler::new(move |recording: &AeronArchiveRecordingDescriptor| {
            *found.borrow_mut() = Some(recording.to_owned());
        });
        let poller = AeronArchiveRecordingDescriptorPoller::new(archive, 10, &on_recording)?;
        let (id, all) = (archive.next_correlation_id(), i32::MAX);
        poller.reset(id, all, &on_recording);
        let proxy = archive.proxy();
        check_sent(proxy.list_recordings_for_uri(id, 0, all, CHANNEL, stream_id))?;
        Ok(Self { poller, newest })
    }

    /// `None` means no answer yet, and `Some(None)` no recording.
    fn poll(&mut self) -> Result<Option<Option<RecordingDescriptor>>, Failure> {
        self.poller.poll()?;
        let answered = self.poller.is_dispatch_complete();
        Ok(answered.then(|| self.newest.take()))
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

/// A request without an answer may have worked. So this starts the writer again, and that begins with a
/// look at what the Archive has done.
fn check_deadline(now: Instant, deadline: Instant) -> Result<Step, Failure> {
    if now > deadline {
        return Err(Failure::Again("the Archive does not answer".into()));
    }
    Ok(Step::Waiting)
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
    },
}

impl Writer {
    fn poll(
        &mut self,
        now: Instant,
        client: &Aeron,
        archive: &AeronArchive,
        settings: &Settings,
        stream: &mut Stream,
    ) -> Result<Step, Failure> {
        // Returns the refusal of an Archive that cannot record. The listing reads its answers itself
        if !matches!(self, Self::Asking { .. }) {
            archive.do_work()?;
        }
        match self {
            Self::Closed => {
                let listing = Listing::send(archive, stream.id)?;
                let deadline = now + settings.timeout;
                *self = Self::Asking { listing, deadline };
            }
            Self::Asking { listing, deadline } => {
                let Some(stopped) = listing.poll()? else {
                    return check_deadline(now, *deadline);
                };
                let adding = add_publication(client, stream, stopped.as_ref())?;
                *self = Self::AddingPublication { adding, stopped };
            }
            Self::AddingPublication { adding, stopped } => {
                // Fails for some seconds after a crash, while the driver still has the old publication
                if let Some(publication) = adding.poll()? {
                    stream.made.publications += 1;
                    request_recording(archive, &publication, stream.id, stopped.as_ref())?;
                    let deadline = now + settings.timeout;
                    *self = Self::FindingRecording { publication, deadline };
                }
            }
            Self::FindingRecording { publication, deadline } => {
                let Some(recording) = archive.poll_for_recording(stream.id, publication.session_id())? else {
                    return check_deadline(now, *deadline);
                };
                stream.inbox.recording_id = Some(recording.recording_id());
                // The clone is a second handle on the same publication
                let publication = publication.clone();
                *self = Self::Sending { publication, recording };
            }
            Self::Sending { publication, recording } => {
                let RecordingState::Recording(recorded) = recording.check()? else {
                    return Err(Failure::Again("the recording stopped".into()));
                };
                let work = stream.outbox.drop_recorded(recorded, 1);
                stream.outbox.send(publication)?;
                return Ok(Step::Up(work));
            }
        }
        Ok(Step::Waiting)
    }
}
// ANCHOR_END: writer

// ANCHOR: add_publication
/// Adds a publication that starts where the recording has stopped.
fn add_publication(
    client: &Aeron,
    stream: &mut Stream,
    stopped: Option<&RecordingDescriptor>,
) -> Result<AeronAsyncAddExclusivePublication, Failure> {
    let channel = AeronUriStringBuilder::ipc()?;
    if let Some(recording) = stopped {
        // `None`: the Archive still records the old publication, but soon sees that it has ended
        let still_open = || Failure::Again("the recording is still open".into());
        let stop = recording.stop_position.ok_or_else(still_open)?;
        stream.outbox.drop_recorded(stop, 0);
        channel.session_id(SessionId::Id(recording.session_id))?;
        channel.set_initial_position(stop, recording.initial_term_id, recording.term_buffer_length)?;
        channel.mtu_length(recording.mtu_length)?;
    }
    // The recording does not have the rest, so all of it goes out again
    stream.outbox.sent = 0;
    Ok(client.async_add_exclusive_publication(&channel.build()?, stream.id)?)
}
// ANCHOR_END: add_publication

// ANCHOR: outbox
/// The messages that the recording may not hold yet, and the last one that it does hold. A crash of the
/// host can cut that one off again.
#[derive(Default)]
pub struct Outbox {
    /// The sequence number of the next new message.
    next: u64,
    /// Oldest first, each with the position that `offer` returned for it.
    messages: VecDeque<(Vec<u8>, i64)>,
    /// How many of them went out on the present publication.
    sent: usize,
    /// How far the recording has got.
    recorded: i64,
}

impl Outbox {
    /// Takes a message to send, and puts a sequence number in front of it.
    pub fn push(&mut self, message: &[u8]) {
        let message = [&self.next.to_le_bytes(), message].concat();
        self.messages.push_back((message, 0));
        self.next += 1;
    }

    /// How many messages may not be recorded yet. This grows while the Archive is away: slow down, or
    /// refuse messages, before they take all the memory.
    pub fn unrecorded(&self) -> usize {
        let first_is_recorded = self.sent > 0 && self.messages[0].1 <= self.recorded;
        self.messages.len() - usize::from(first_is_recorded)
    }

    /// Drops the messages that the recording holds, but keeps the last `keep` of them. Returns how many
    /// it dropped.
    fn drop_recorded(&mut self, recorded: i64, keep: usize) -> i32 {
        self.recorded = recorded;
        let mut dropped = 0;
        while self.sent > keep && self.messages[keep].1 <= recorded {
            self.messages.pop_front();
            self.sent -= 1;
            dropped += 1;
        }
        dropped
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
