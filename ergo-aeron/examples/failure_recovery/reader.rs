//! The reading side: a persistent subscription, and how far it has got. A service that only sends needs
//! none of this file.
//!
//! The subscription connects to the Archive by itself, and connects again by itself. So it stands on the
//! client, and not on the Archive connection of the writer.

use super::service::{CHANNEL, Failure, Settings, Step, Stream, Work, archive_context};
use ergo_aeron::*;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

// ANCHOR: reader
#[derive(Default)]
pub enum Reader {
    #[default]
    Closed,
    /// The subscription needs four counters. If it had to make them, `build` would wait for the driver.
    AddingCounters {
        ready: Vec<AeronCounter>,
        adding: AeronAsyncAddCounter,
    },
    Reading(Reading),
}

const COUNTERS: [AeronCounterTypeId; 4] = [
    AeronCounterTypeId::ArchivePersistentSubscriptionState,
    AeronCounterTypeId::ArchivePersistentSubscriptionJoinDifference,
    AeronCounterTypeId::ArchivePersistentSubscriptionLiveLeftCount,
    AeronCounterTypeId::ArchivePersistentSubscriptionLiveJoinedCount,
];

impl Reader {
    pub fn poll(
        &mut self,
        now: Instant,
        client: &Aeron,
        settings: &Settings,
        stream: &mut Stream,
        on_message: &mut dyn FnMut(i32, &[u8]),
    ) -> Result<Step, Failure> {
        // The writer sets it. A reader without a writer needs it from you
        let Some(recording_id) = stream.inbox.recording_id else {
            return Ok(Step::Up(Work::default()));
        };
        let add_counter = |index: usize| {
            let kind = COUNTERS[index];
            client.async_add_counter(kind.code(), &[], &format!("{kind:?}: stream {}", stream.id))
        };
        match self {
            Self::Closed => {
                let (ready, adding) = (Vec::new(), add_counter(0)?);
                *self = Self::AddingCounters { ready, adding };
            }
            Self::AddingCounters { ready, adding } => {
                if let Some(counter) = adding.poll()? {
                    ready.push(counter);
                    if ready.len() < COUNTERS.len() {
                        *adding = add_counter(ready.len())?;
                    } else {
                        let reading = Reading::new(now, client, settings, stream, recording_id, ready)?;
                        stream.made.subscriptions += 1;
                        *self = Self::Reading(reading);
                    }
                }
            }
            Self::Reading(reading) => {
                return reading.poll(now, client, stream, recording_id, on_message);
            }
        }
        Ok(Step::Waiting("the driver to add the counters"))
    }
}
// ANCHOR_END: reader

pub struct Reading {
    subscription: AeronArchivePersistentSubscription,
    left_live: Rc<Cell<bool>>,
    /// `None` while nobody records.
    recording: Option<RecordingProgress>,
    look_at: Instant,
    /// The end of the last processed message.
    last: Option<i64>,
    /// The end of a processed message that waits to be recorded.
    waiting: Option<i64>,
}

/// Notes that the subscription has left the live stream.
struct Listener {
    left_live: Rc<Cell<bool>>,
}
impl PersistentSubscriptionListener for Listener {
    fn on_live_left(&self) {
        self.left_live.set(true);
    }

    /// The subscription goes on by itself after most errors, without a limit. So put them in your log:
    /// that is the only sign of an Archive that stays away.
    fn on_error(&self, _error_code: i32, error_message: &str) {
        eprintln!("persistent subscription: {error_message}");
    }
}

impl Reading {
    // ANCHOR: subscribe
    /// Subscribes at the stored position.
    fn new(
        now: Instant,
        client: &Aeron,
        settings: &Settings,
        stream: &Stream,
        recording_id: i64,
        counters: &mut Vec<AeronCounter>,
    ) -> Result<Self, Failure> {
        let mut counters = counters.drain(..);
        let mut counter = || counters.next().ok_or(Failure::Again("a counter is missing".into()));
        let left_live = Rc::new(Cell::new(false));
        let listener = Listener {
            left_live: left_live.clone(),
        };
        let stored = stream.inbox.stored;
        let context = archive_context(client, settings)?;
        let subscription = PersistentSubscriptionBuilder::new_with_aeron(&context, client)?
            .state_counter(counter()?)?
            .join_difference_counter(counter()?)?
            .live_left_counter(counter()?)?
            .live_joined_counter(counter()?)?
            .live_channel(&CHANNEL.to_string_lossy())?
            .live_stream_id(stream.id)
            .replay_channel("aeron:udp?endpoint=localhost:0")?
            .replay_stream_id(stream.id)
            .recording_id(recording_id)
            .start_position(stored.map_or(StartPosition::Beginning, StartPosition::At))
            .listener(listener)
            .build()?;
        Ok(Self {
            subscription,
            left_live,
            recording: None,
            look_at: now,
            last: stored,
            waiting: stored,
        })
    }
    // ANCHOR_END: subscribe

    // ANCHOR: read
    fn poll(
        &mut self,
        now: Instant,
        client: &Aeron,
        stream: &mut Stream,
        recording_id: i64,
        on_message: &mut dyn FnMut(i32, &[u8]),
    ) -> Result<Step, Failure> {
        let (id, inbox, last) = (stream.id, &mut stream.inbox, &mut self.last);
        let first = inbox.next;
        // Count the messages here. The result of the poll also counts a replay that starts again
        let mut moved = 0;
        self.subscription.poll_messages(
            |message, header| {
                moved += 1;
                if inbox.take(message, &mut |message| on_message(id, message)) {
                    *last = Some(header.position());
                }
            },
            10,
        )?;
        if let Some(found) = inbox.gap {
            // Trying again does not bring the message back
            let error = format!("message {} is missing: number {found} came next", inbox.next);
            return Err(Failure::Stop(error.into()));
        }
        // The live stream can be ahead of the recording. Start again from the stored position
        if self.left_live.get() {
            return Err(Failure::Again("the live stream ended".into()));
        }
        if self.subscription.has_failed() {
            let reason = self.subscription.get_failure_reason_owned();
            return Err(Failure::Again(format!("the subscription failed: {reason:?}").into()));
        }
        if now >= self.look_at {
            self.look_at = now + Duration::from_millis(100);
            self.store_position(client, recording_id, inbox)?;
        }
        if moved == 0 && self.subscription.is_replaying() {
            // A replay that does not arrive starts again by itself, for ever
            return Ok(Step::Waiting("the next message of the replay"));
        }
        // With nothing moved, it is live, or at the end of the recording until a publisher comes
        let new = (inbox.next - first) as i32;
        Ok(Step::Up(Work {
            new,
            moved,
            trouble: false,
        }))
    }
    // ANCHOR_END: read

    // ANCHOR: store_position
    /// Stores the end of your last message, once that is recorded. Never store the recording's own
    /// position: it can be far ahead of you.
    fn store_position(&mut self, client: &Aeron, recording_id: i64, inbox: &mut Inbox) -> Result<(), Failure> {
        let Some(recording) = &self.recording else {
            // This finds an Archive on the client's own media driver only
            let id = RecordingPos::find_counter_id_by_recording_id(&client.counters_reader(), recording_id, None);
            // An error means that the counter has just gone. Look again next time
            self.recording = id.and_then(|id| RecordingProgress::new(client, id).ok());
            return Ok(());
        };
        match recording.check()? {
            RecordingState::Recording(recorded) if self.waiting <= Some(recorded) => {
                inbox.stored = self.waiting;
                self.waiting = self.last;
            }
            RecordingState::Recording(_) => {}
            // The writer continues it
            RecordingState::Stopped | RecordingState::CounterReplaced => self.recording = None,
        }
        Ok(())
    }
    // ANCHOR_END: store_position
}

// ANCHOR: inbox
/// How far the reader has got.
#[derive(Default)]
pub struct Inbox {
    pub recording_id: Option<i64>,
    /// The end of a message that is processed and recorded. The next subscription starts there.
    pub stored: Option<i64>,
    /// The sequence number of the next message.
    pub next: u64,
    pub repeats: u64,
    /// The number of a message that came too early.
    gap: Option<u64>,
}

impl Inbox {
    /// Passes a new message on, and drops one that it has seen. Returns `false` after a gap.
    fn take(&mut self, message: &[u8], on_message: &mut dyn FnMut(&[u8])) -> bool {
        let (number, message) = message.split_first_chunk().unwrap_or((&[0; 8], &[]));
        let number = u64::from_le_bytes(*number);
        if number > self.next {
            self.gap.get_or_insert(number);
        }
        if self.gap.is_some() {
            return false;
        }
        if number < self.next {
            self.repeats += 1;
        } else {
            on_message(message);
            self.next += 1;
        }
        true
    }
}
// ANCHOR_END: inbox
