//! The archive client's hand-written API and its tests; the crate root re-exports every public item.

use crate::*;

#[cfg(test)]
mod descriptor_poller_tests;
#[cfg(test)]
mod replaceable_error_handler_tests;

#[cfg(doctest)]
#[doc = include_str!("../../docs/archive.md")]
mod readme_doctests {}

#[cfg(doctest)]
mod ownership_contracts;

// The migration guide covers client and archive code
#[cfg(doctest)]
#[doc = include_str!("../../docs/migrating_from_rusteron.md")]
mod migration_guide_doctests {}

#[cfg(doctest)]
#[doc = include_str!("../../docs/archive-guide.md")]
mod archive_guide_doctests {}

/// Compile-time and doctest contracts for the public API.
///
/// The data header flags are exported:
/// ```
/// use ergo_aeron::bindings::*;
/// assert_eq!(AERON_DATA_HEADER_BEGIN_FLAG, 0x80);
/// assert_eq!(AERON_DATA_HEADER_END_FLAG, 0x40);
/// assert_eq!(AERON_DATA_HEADER_EOS_FLAG, 0x20);
/// assert_eq!(AERON_DATA_HEADER_REVOKED_FLAG, 0x10);
/// assert_eq!(AERON_DATA_HEADER_UNFRAGMENTED, 0xC0);
/// ```
///
/// A recording descriptor borrows the callback's stack frame, so it cannot leave the closure
/// ```compile_fail,E0521
/// use ergo_aeron::*;
/// fn escape(archive: &AeronArchive) {
///     let mut kept = None;
///     let _ = archive.list_recordings_fn(0, 1, |d| kept = Some(d));
///     drop(kept);
/// }
/// ```
///
/// C keeps a retained handler after this call, so it must not borrow locals
/// ```compile_fail,E0373
/// use ergo_aeron::*;
/// let label = String::from("my archive");
/// let ctx = AeronArchiveContext::new().unwrap();
/// let _ = ctx.set_error_handler(Some(|code: i32, message: &str| {
///     eprintln!("{label}: {code}: {message}");
/// }));
/// ```
///
/// The archive owns its context, so the borrowed context cannot be cloned out of it
/// ```compile_fail,E0599
/// use ergo_aeron::*;
/// fn escape(archive: AeronArchive) -> Result<(), AeronCError> {
///     let context = (*archive.get_archive_context()).clone();
///     drop(archive);
///     context.set_control_request_channel(c"aeron:ipc")?;
///     Ok(())
/// }
/// ```
///
/// Nor can the borrow outlive the archive
/// ```compile_fail,E0505
/// use ergo_aeron::*;
/// fn escape(archive: AeronArchive) -> Result<(), AeronCError> {
///     let context = archive.get_archive_context();
///     drop(archive);
///     context.set_control_request_channel(c"aeron:ipc")?;
///     Ok(())
/// }
/// ```
#[cfg(doctest)]
mod issue_regressions {}

#[cfg(test)]
mod credentials_tests;
#[cfg(test)]
mod custom_tests;
#[cfg(test)]
mod recovery_tests;

#[cfg(test)]
use std::cell::Cell;
use std::os::raw::c_int;
use std::sync::atomic::Ordering;
#[cfg(test)]
use std::time::Duration;

pub mod testing;

/// A recording descriptor is borrowed from a C stack local that Aeron frees once the callback
/// returns, so it cannot be kept, nor cloned or rewrapped and kept. Copying a field out is fine:
///
/// ```no_run
/// # use ergo_aeron::*;
/// # fn f(archive: &AeronArchive) -> Result<(), AeronArchiveError> {
/// let mut id = None;
/// let found = archive.list_recordings_fn(0, 10, |d| id = Some(d.recording_id()))?;
/// # Ok(()) }
/// ```
///
/// ```compile_fail,E0521
/// # use ergo_aeron::*;
/// # fn f(archive: &AeronArchive) -> Result<(), AeronArchiveError> {
/// let mut kept = None;
/// archive.list_recordings_fn(0, 10, |d| kept = Some(d))?;
/// # Ok(()) }
/// ```
///
/// ```compile_fail,E0521
/// # use ergo_aeron::*;
/// # fn f(archive: &AeronArchive) -> Result<(), AeronArchiveError> {
/// let mut kept = None;
/// archive.list_recordings_fn(0, 10, |d| kept = Some(d.clone()))?;
/// # Ok(()) }
/// ```
///
/// ```compile_fail,E0308
/// # use ergo_aeron::*;
/// # fn f(archive: &AeronArchive) -> Result<(), AeronArchiveError> {
/// let mut kept = None;
/// archive.list_recordings_fn(0, 10, |d| kept = Some(AeronArchiveRecordingDescriptor::from(d.get_inner())))?;
/// # Ok(()) }
/// ```
///
/// ```compile_fail,E0614
/// # use ergo_aeron::*;
/// # fn f(archive: &AeronArchive) -> Result<(), AeronArchiveError> {
/// let mut kept = None;
/// archive.list_recordings_fn(0, 10, |d| kept = Some(AeronArchiveRecordingDescriptor::from(**d)))?;
/// # Ok(()) }
/// ```
#[allow(dead_code)]
mod callback_args_cannot_escape {}

#[cfg(test)]
pub mod persistent_subscription_integration;
#[cfg(test)]
pub mod persistent_subscription_tests;
#[cfg(test)]
mod test_support;

pub struct RecordingPos;
impl RecordingPos {
    /// Finds the position counter of the recording that session `session_id` feeds.
    ///
    /// Several Archives can share one media driver, and each can record the same session. Pass the
    /// `archive_id` ([`AeronArchive::get_archive_id`]) to look in one Archive, or `None` for the
    /// first counter in any of them. `None` comes back until the Archive has created the counter
    /// and after the recording stops.
    ///
    /// The Archive must use the driver of `counter_reader`. Archives on two drivers can have the same
    /// ID, unless you set `aeron.archive.id`, so the ID of a remote Archive can find a local one.
    ///
    /// If you choose session IDs yourself, several recorded streams can have the same one, and this
    /// returns the counter of any of them. Then use [`Self::find_counter_id_by_stream`].
    pub fn find_counter_id_by_session(
        counter_reader: &AeronCountersReader<impl ResourceStorage<aeron_counters_reader_t>>,
        session_id: i32,
        archive_id: Option<i64>,
    ) -> Option<i32> {
        match archive_id {
            Some(archive_id) => {
                counter_reader.aeron_archive_recording_pos_find_counter_id_by_session_id(session_id, archive_id)
            }
            None => Self::find_counter_id_matching(counter_reader, |key| key[8..12] == session_id.to_ne_bytes()),
        }
    }

    /// Finds the position counter of the recording that session `session_id` on stream `stream_id`
    /// feeds. `archive_id` and `None` mean what they do in [`Self::find_counter_id_by_session`].
    ///
    /// Cost: it scans every counter on the driver. If the stream is UDP, it also copies the address of
    /// the match into a new string.
    ///
    /// # Errors
    ///
    /// Recordings of two channels match, so the IDs do not say which one you mean. Use
    /// [`Self::find_counter_id_by_recording_id`].
    pub fn find_counter_id_by_stream(
        counter_reader: &AeronCountersReader<impl ResourceStorage<aeron_counters_reader_t>>,
        stream_id: i32,
        session_id: i32,
        archive_id: Option<i64>,
    ) -> Result<Option<i32>, AeronCError> {
        // The counter ID, recording ID and address of the first match
        let mut first: Option<(i32, i64, Option<String>)> = None;
        let mut other_recording = None;
        counter_reader.foreach_counter_fn(|_, counter_id, type_id, _, label| {
            if type_id != AERON_COUNTER_ARCHIVE_RECORDING_POSITION_TYPE_ID {
                return;
            }
            let Some(recording) = RecordingLabel::parse(label) else {
                return;
            };
            if (recording.stream_id, recording.session_id) != (stream_id, session_id)
                || (archive_id.is_some() && archive_id != recording.archive_id)
            {
                return;
            }
            let address = recording.address();
            match &first {
                None => first = Some((counter_id, recording.recording_id, address.map(str::to_owned))),
                Some((_, _, first_address)) if first_address.as_deref() != address => {
                    other_recording = Some(recording.recording_id);
                }
                Some(_) => {}
            }
        });
        match (first, other_recording) {
            (Some((_, recording_id, _)), Some(other)) => Err(AeronCError::with_message(
                -1,
                format!(
                    "recordings {recording_id} and {other} both have session {session_id} on stream {stream_id}, \
                     on different channels: look the counter up by recording id"
                ),
            )),
            (first, _) => Ok(first.map(|(counter_id, ..)| counter_id)),
        }
    }

    /// Finds the position counter of recording `recording_id`, as
    /// [`Self::find_counter_id_by_session`] does for a session.
    pub fn find_counter_id_by_recording_id(
        counter_reader: &AeronCountersReader<impl ResourceStorage<aeron_counters_reader_t>>,
        recording_id: i64,
        archive_id: Option<i64>,
    ) -> Option<i32> {
        match archive_id {
            Some(archive_id) => {
                counter_reader.aeron_archive_recording_pos_find_counter_id_by_recording_id(recording_id, archive_id)
            }
            None => Self::find_counter_id_matching(counter_reader, |key| key[..8] == recording_id.to_ne_bytes()),
        }
    }

    fn find_counter_id_matching(
        counter_reader: &AeronCountersReader<impl ResourceStorage<aeron_counters_reader_t>>,
        mut matches: impl FnMut(&[u8]) -> bool,
    ) -> Option<i32> {
        let mut result = None;
        counter_reader.foreach_counter_fn(|_, counter_id, type_id, key, _| {
            if result.is_none()
                && type_id == AERON_COUNTER_ARCHIVE_RECORDING_POSITION_TYPE_ID
                && key.len() >= 12
                && matches(key)
            {
                result = Some(counter_id);
            }
        });
        result
    }

    /// Copies the recording's source identity, reserving one byte for C's NUL terminator.
    /// Returns the number of identity bytes copied, excluding the terminator.
    pub fn get_source_identity(
        counter_reader: &AeronCountersReader<impl ResourceStorage<aeron_counters_reader_t>>,
        counter_id: i32,
        destination: &mut [u8],
    ) -> Result<usize, AeronCError> {
        counter_reader.aeron_archive_recording_pos_get_source_identity(counter_id, destination)
    }

    /// Whether `counter_id` is still the position counter of `recording_id`. It turns false
    /// once the recording stops: its counter is freed, and the id may later be reused. Check
    /// it while waiting for a recording to reach a position, which a stopped one never does.
    ///
    /// # Errors
    ///
    /// Aeron could not read the counter.
    pub fn is_active(
        counters_reader: &AeronCountersReader<impl ResourceStorage<aeron_counters_reader_t>>,
        counter_id: i32,
        recording_id: i64,
    ) -> Result<bool, AeronCError> {
        counters_reader.aeron_archive_recording_pos_is_active(counter_id, recording_id)
    }

    /// The recording id in the key of `counter_id`, a recording position counter.
    ///
    /// # Errors
    ///
    /// The counter is not an allocated recording position counter.
    #[inline]
    pub fn get_recording_id(
        counters_reader: &AeronCountersReader<impl ResourceStorage<aeron_counters_reader_t>>,
        counter_id: i32,
    ) -> Result<i64, AeronCError> {
        // Aeron validates the id, state and type, then reads this counter's key.
        // No need to scan the counter list for an id we already have.
        counters_reader
            .aeron_archive_recording_pos_get_recording_id(counter_id)
            .ok_or_else(|| AeronCError::with_message(-1, "the counter is not a recording position counter"))
    }
}

/// The label of a recording position counter. The counter's key has no stream ID, so this is the only
/// place that has it. The Archive writes
/// `rec-pos: <recording ID> <session ID> <stream ID> <channel> - archiveId=<Archive ID>`.
struct RecordingLabel<'a> {
    recording_id: i64,
    session_id: i32,
    stream_id: i32,
    channel: &'a str,
    /// Archives before 1.44 do not write it
    archive_id: Option<i64>,
}

impl<'a> RecordingLabel<'a> {
    fn parse(label: &'a str) -> Option<Self> {
        let mut fields = label.strip_prefix("rec-pos: ")?.splitn(4, ' ');
        let recording_id = fields.next()?.parse().ok()?;
        let session_id = fields.next()?.parse().ok()?;
        let stream_id = fields.next()?.parse().ok()?;
        let rest = fields.next()?;
        let (channel, archive_id) = match rest.rsplit_once(" - archiveId=") {
            Some((channel, id)) => (channel, id.parse().ok()),
            None => (rest, None),
        };
        Some(Self {
            recording_id,
            session_id,
            stream_id,
            channel,
            archive_id,
        })
    }

    /// What tells two publishers' channels apart: the control address, or else the endpoint. `None`
    /// for IPC. Two recordings of one publication can differ in the rest of the channel, such as the
    /// alias, and in the endpoint if there is a control address.
    fn address(&self) -> Option<&'a str> {
        let part = |name| self.channel.split(['?', '|']).find(|part| part.starts_with(name));
        part("control=").or_else(|| part("endpoint="))
    }
}

/// What [`RecordingProgress::check`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingState {
    /// Recording; the position is the bytes the Archive has recorded so far.
    Recording(i64),
    /// The recording stopped and Aeron freed its counter. Its final position is
    /// [`AeronArchive::get_stop_position`].
    Stopped,
    /// The counter now belongs to another recording: this one stopped, and Aeron reused the
    /// counter id.
    CounterReplaced,
}

/// A recording's progress, read from its position counter.
///
/// Get it once from [`AeronArchive::poll_for_recording`], then call [`Self::check`] to read the
/// position. Each check also confirms that the counter still belongs to this recording. Aeron
/// frees the counter when a recording stops and may give its id to another recording, so a plain
/// counter read can return the old position forever, or another recording's position.
#[derive(Debug, Clone)]
pub struct RecordingProgress {
    aeron: Aeron,
    counter_id: i32,
    registration_id: i64,
    recording_id: i64,
}

impl RecordingProgress {
    /// Follows the recording that owns position counter `counter_id`. Never blocks.
    ///
    /// If you have an [`AeronArchive`], call [`AeronArchive::poll_for_recording`] instead. Without one,
    /// look the id up with [`RecordingPos::find_counter_id_by_session`]. When publications choose
    /// their own session ids, two recordings can share one, so use
    /// [`RecordingPos::find_counter_id_by_recording_id`] then. The Archive creates the counter a
    /// moment after a recording starts: while the lookup returns `None`, try it again on a later
    /// cycle.
    ///
    /// # Errors
    ///
    /// `counter_id` is not a recording position counter.
    pub fn new(aeron: &Aeron, counter_id: i32) -> Result<Self, AeronCError> {
        let counters = aeron.counters_reader();
        // Aeron may hand the counter id to another recording once this one stops, even one
        // with the same recording id (another Archive on the driver): the registration id
        // is unique to each allocation.
        let registration_id = counters.counter_registration_id(counter_id)?;
        // The driver marks a counter allocated before it writes the registration id
        if registration_id == 0 {
            return Err(AeronCError::with_message(
                -1,
                "the recording position counter is not ready",
            ));
        }
        let recording_id = RecordingPos::get_recording_id(&counters, counter_id)?;
        Ok(Self {
            aeron: aeron.clone(),
            counter_id,
            registration_id,
            recording_id,
        })
    }

    /// The recording this handle follows.
    pub fn recording_id(&self) -> i64 {
        self.recording_id
    }

    /// The recording's position, or why there is none. Never blocks.
    ///
    /// # Errors
    ///
    /// Aeron could not read the counter.
    pub fn check(&self) -> Result<RecordingState, AeronCError> {
        let counters = self.aeron.counters_reader();
        // Validate after the read: a counter still held by this recording afterwards was
        // held by it during the read.
        let position = counters.get_counter_value(self.counter_id)?;
        if counters.counter_record_state(self.counter_id)? != AeronCounterState::Allocated {
            return Ok(RecordingState::Stopped);
        }
        // Compare only the registration id, which changes when the counter is reused. The key,
        // with the recording id, is already cleared when the counter is freed.
        if counters.counter_registration_id(self.counter_id)? != self.registration_id {
            return Ok(RecordingState::CounterReplaced);
        }
        Ok(RecordingState::Recording(position))
    }
}

/// # Exclusive use of the archive client
///
/// The merge reads its replay and recording-position responses from the archive client's
/// shared control response stream. Until it has merged or failed, poll only the merge and use
/// that archive client for nothing else: `do_work`, `poll_for_error`, signal polls, blocking
/// calls such as `get_max_recorded_position` or `start_replay` all read the same stream and
/// skip responses that are not theirs, stalling the merge until its progress timeout. Archive errors reach the caller as `Err` from the merge's
/// own poll, and [`Self::has_failed`] reports a failed merge.
///
/// The merge also reads this connection's recording signals and drops them. If you use a recording
/// signal consumer, start recordings on one [`AeronArchive`] and give the merge another.
///
/// # When a merge never ends
///
/// The progress timeout does not end these merges, so set two deadlines of your own:
///
/// - One from the start of the merge. A subscriber that is slower than the publisher keeps making
///   progress and never catches up.
/// - A shorter one from the moment [`Self::is_live_added`] turns true. If the publisher has stopped,
///   the live stream never arrives. Each answer from the Archive still counts as progress.
///
/// If [`Self::is_merged`] is still false when a deadline passes, drop the merge and its clones.
/// After the publisher is back, start a new merge: from the last position you processed if it
/// extends the same recording, or from the start of its new recording.
impl AeronArchiveReplayMerge {}

impl AeronArchive {
    /// The client this archive uses. Getters chain without binding each step:
    ///
    /// ```
    /// # use ergo_aeron::{AeronArchive, Aeron, Ref};
    /// fn client(archive: &AeronArchive) -> Option<Ref<'_, Aeron>> {
    ///     archive.get_archive_context().get_aeron()
    /// }
    /// ```
    ///
    /// Like every getter returning a [`Ref`], the result cannot outlive the archive:
    ///
    /// ```compile_fail,E0505
    /// fn use_after_drop(archive: ergo_aeron::AeronArchive) {
    ///     let context = archive.get_archive_context();
    ///     drop(archive);
    ///     context.get_control_request_stream_id();
    /// }
    /// ```
    ///
    /// `close()` takes the archive by value, so it is rejected the same way:
    ///
    /// ```compile_fail,E0505
    /// fn use_after_close(archive: ergo_aeron::AeronArchive) {
    ///     let context = archive.get_archive_context();
    ///     let _ = archive.close();
    ///     context.get_control_request_stream_id();
    /// }
    /// ```
    ///
    /// Borrowed views do not implement `Clone`:
    ///
    /// ```compile_fail,E0599
    /// fn use_clone_after_drop(archive: ergo_aeron::AeronArchive) {
    ///     let context = archive.get_archive_context().clone();
    ///     drop(archive);
    ///     context.get_control_request_stream_id();
    /// }
    /// ```
    ///
    /// Cloning the dereferenced context cannot create an owned context:
    ///
    /// ```compile_fail
    /// use ergo_aeron::{AeronArchive, AeronArchiveContext};
    /// fn escape(archive: &AeronArchive) -> AeronArchiveContext {
    ///     (*archive.get_archive_context()).clone()
    /// }
    /// ```
    ///
    /// A raw pointer or copied native struct cannot create a safe wrapper either:
    ///
    /// ```compile_fail
    /// use ergo_aeron::{AeronArchive, AeronArchiveContext};
    /// fn escape(archive: &AeronArchive) -> AeronArchiveContext {
    ///     archive.get_archive_context().get_inner().into()
    /// }
    /// ```
    ///
    /// ```compile_fail
    /// use ergo_aeron::{AeronArchive, AeronArchiveContext};
    /// fn escape(archive: &AeronArchive) -> AeronArchiveContext {
    ///     AeronArchiveContext::from(**archive.get_archive_context())
    /// }
    /// ```
    pub fn aeron(&self) -> Ref<'_, Aeron> {
        self.get_archive_context()
            .get_aeron()
            .expect("an archive connects through a client")
    }

    /// A clone of the Aeron client this archive was connected with. `None` for an archive
    /// wrapped from a raw pointer, which holds no Rust client
    pub fn aeron_owned(&self) -> Option<Aeron> {
        self.inner
            .get_handle_dependency_matching::<Aeron>(self.aeron().get_inner())
    }

    /// One duty-cycle step for this archive and its Aeron client: runs the client's
    /// conductor when it uses the agent invoker, then hands one recording signal to the
    /// context's consumer, or one archive error to its error handler. Call it once a cycle,
    /// and poll each persistent subscription on its own. Do not call it while an
    /// [`AeronArchiveReplayMerge`] on this archive is in progress: the merge reads the same
    /// responses, and one taken here stalls it until its progress timeout.
    ///
    /// Every persistent subscription poll also runs an agent-invoker client's conductor,
    /// so with many persistent subscriptions on one client, give it its conductor thread.
    ///
    /// Cost: every call takes a mutex in Aeron C and polls the control response subscription,
    /// even when nothing arrived. Call it from the thread that sends your archive requests, not
    /// from a latency-critical poll loop.
    ///
    /// # Errors
    ///
    /// - The connection to the archive is lost. Every later call on this archive fails too, so
    ///   drop it and connect again.
    /// - The archive sent an error and the context has no error handler.
    /// - A response could not be read, for example one from an incompatible Archive version.
    /// - The conductor of an agent-invoker client failed. With a conductor thread, client faults go
    ///   to the client's error handler and [`Aeron::last_error`].
    ///
    /// To ask only whether the connection still lives, call [`Self::check_open`]. It takes no lock and
    /// no response.
    #[inline]
    pub fn do_work(&self) -> Result<i32, AeronCError> {
        let aeron = self.aeron();
        let conductor = if aeron.context().get_use_conductor_agent_invoker() {
            aeron.main_do_work()?
        } else {
            0
        };
        Ok(conductor + self.poll_for_recording_signals()?)
    }

    /// Whether the connection to the Archive still lives. Looks once and never waits, so call it on each
    /// pass of your loop, as you call [`Aeron::check_open`] for the client.
    ///
    /// It takes no response off the connection, so you can call it while a listing or an
    /// [`AeronArchiveReplayMerge`] runs.
    ///
    /// It does not replace [`Self::do_work`], which returns the late refusals of an Archive that is still
    /// there. Call that now and then: the Archive ends a connection that nobody reads for some minutes.
    ///
    /// ```no_run
    /// # use ergo_aeron::*;
    /// # fn pass(connection: &mut Option<AeronArchive>) {
    /// if connection.as_ref().is_some_and(|archive| archive.check_open().is_err()) {
    ///     // Drop it with everything that needs it, and connect again
    ///     *connection = None;
    /// }
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The Archive or the client has gone: [`AeronArchiveErrorCode::NotConnected`]. The connection does
    /// not come back, so drop this handle and connect again. By default this shows about 10 seconds after
    /// a crash of the Archive, and within a second after a clean stop. Until then, a request can fail
    /// first.
    #[inline]
    pub fn check_open(&self) -> Result<(), AeronCError> {
        if self.get_control_response_subscription().is_connected() {
            Ok(())
        } else {
            Err(Self::not_connected())
        }
    }

    #[cold]
    #[inline(never)]
    fn not_connected() -> AeronCError {
        AeronArchiveError {
            code: AeronArchiveErrorCode::NotConnected,
            message: "the connection to the Archive has ended: drop it and connect again".into(),
        }
        .into()
    }

    /// Looks once for this Archive's recording of session `session_id` on stream `stream_id`. Never
    /// waits.
    ///
    /// After [`Self::start_recording`] or [`Self::extend_recording`], call it on each pass of your loop
    /// until it returns the recording's progress. The Archive starts to record a moment after either
    /// call returns. Then stop looking, and call [`RecordingProgress::check`].
    ///
    /// `None` means that the Archive does not record this session now: not yet, or no longer. Set a
    /// deadline of your own. While you look, also call [`Self::do_work`] on each pass. Neither call
    /// waits, and `do_work` tells you what went wrong:
    ///
    /// - An Archive that accepted the request and then could not record sends an error. `do_work`
    ///   returns it, or passes it to the error handler of the Archive context.
    /// - A recording that started and stopped between two looks sends its start and stop signals.
    ///   `do_work` passes them to the consumer that you set with
    ///   [`AeronArchiveContext::set_recording_signal_consumer`].
    ///
    /// If neither says anything, the channel or the stream ID of [`Self::start_recording`] is probably
    /// not the publication's. Only the Archive knows for sure. Asking it blocks for one round trip a
    /// request, so do it after you have given up: [`Self::find_last_matching_recording`], then
    /// [`Self::get_stop_position`].
    ///
    /// Your client must use the Archive's own media driver, and the Archive must be 1.49 or later.
    ///
    /// Cost: each look scans every counter on the driver twice. If other work in the loop cannot wait
    /// for that, look once a millisecond.
    ///
    /// ```no_run
    /// # use ergo_aeron::*;
    /// # use std::time::{Duration, Instant};
    /// # fn do_other_work() -> i32 { 0 }
    /// # fn f(archive: &AeronArchive, publication: &AeronPublication) -> Result<(), Box<dyn std::error::Error>> {
    /// let deadline = Instant::now() + Duration::from_secs(5);
    /// let mut idle = BackoffIdleStrategy::new();
    /// let recording = loop {
    ///     let work = archive.do_work()?;
    ///     if let Some(recording) = archive.poll_for_recording(7, publication.session_id())? {
    ///         break recording;
    ///     }
    ///     if Instant::now() > deadline {
    ///         return Err("the Archive does not record".into());
    ///     }
    ///     idle.idle(work + do_other_work());
    /// };
    /// println!("recording {}: {:?}", recording.recording_id(), recording.check()?);
    /// # Ok(()) }
    /// ```
    ///
    /// The [`non_blocking_recording`] example does this in a state machine, from the connection to the
    /// Archive onwards.
    ///
    /// [`non_blocking_recording`]: https://github.com/mimran1980/ergo-aeron/blob/main/ergo-aeron/examples/non_blocking_recording.rs
    ///
    /// # Errors
    ///
    /// Looking again does not help:
    ///
    /// - The Archive is not on your client's media driver, or it is older than 1.49.
    /// - The connection to the Archive has ended.
    /// - Recordings of two channels match. Then use [`Self::poll_for_recording_id`].
    pub fn poll_for_recording(
        &self,
        stream_id: i32,
        session_id: i32,
    ) -> Result<Option<RecordingProgress>, AeronCError> {
        let archive_id = Some(self.get_archive_id());
        self.poll_for_counter(|aeron| {
            RecordingPos::find_counter_id_by_stream(&aeron.counters_reader(), stream_id, session_id, archive_id)
        })
    }

    /// [`Self::poll_for_recording`] for a recording whose ID you know, such as one that you continue
    /// with [`Self::extend_recording`].
    ///
    /// # Errors
    ///
    /// As for [`Self::poll_for_recording`], but an ID always matches one recording.
    pub fn poll_for_recording_id(&self, recording_id: i64) -> Result<Option<RecordingProgress>, AeronCError> {
        let archive_id = Some(self.get_archive_id());
        self.poll_for_counter(|aeron| {
            Ok(RecordingPos::find_counter_id_by_recording_id(
                &aeron.counters_reader(),
                recording_id,
                archive_id,
            ))
        })
    }

    fn poll_for_counter(
        &self,
        find: impl FnOnce(&Aeron) -> Result<Option<i32>, AeronCError>,
    ) -> Result<Option<RecordingProgress>, AeronCError> {
        let aeron = self.aeron_owned().ok_or_else(|| {
            AeronCError::with_message(-1, "the archive was made from a raw pointer, without a client")
        })?;
        // The Archive makes this counter before it answers the connection, so it cannot appear later
        if !self.is_on_the_driver_of(&aeron) {
            return Err(AeronCError::with_message(
                -1,
                "the Archive is not on this client's media driver, it is older than 1.49, or the connection to it has \
                 ended",
            ));
        }
        let counter_id = find(&aeron)?;
        // An error here means that the driver still writes the counter, or has just freed it
        Ok(counter_id.and_then(|counter_id| RecordingProgress::new(&aeron, counter_id).ok()))
    }

    /// Whether this connection's Archive uses the media driver of `aeron`, where it shows each
    /// connection in a counter. The Archive ID does not tell: Archives on two drivers can have the same.
    fn is_on_the_driver_of(&self, aeron: &Aeron) -> bool {
        let mut key = [0; 16];
        key[..8].copy_from_slice(&self.get_archive_id().to_ne_bytes());
        key[8..].copy_from_slice(&self.control_session_id().to_ne_bytes());
        let mut found = false;
        aeron
            .counters_reader()
            .foreach_counter_fn(|_, _, type_id, counter_key, _| {
                found |= type_id == AERON_COUNTER_ARCHIVE_CONTROL_SESSION_TYPE_ID && counter_key.starts_with(&key);
            });
        found
    }

    /// Find the matching recording with the highest recording id. The predicate sees the borrowed
    /// descriptor, so only matches are copied into a [`RecordingDescriptor`].
    ///
    /// Blocks the thread while the Archive lists every recording it has. In a loop, send the request with
    /// [`Self::proxy`] and poll an [`AeronArchiveRecordingDescriptorPoller`].
    ///
    /// Cost: each match that is newer than the last is copied, which allocates three strings. When you
    /// know the channel, use [`Self::find_last_matching_recording`], which the Archive answers with one id.
    pub fn find_recording<F>(&self, mut predicate: F) -> Result<Option<RecordingDescriptor>, AeronCError>
    where
        F: FnMut(&AeronArchiveRecordingDescriptorRef) -> bool,
    {
        let mut result: Option<RecordingDescriptor> = None;
        self.list_recordings_fn(0, i32::MAX, |desc| {
            let newer = result.as_ref().is_none_or(|r| r.recording_id < desc.recording_id());
            if newer && predicate(desc) {
                result = Some(desc.to_owned());
            }
        })?;
        Ok(result)
    }

    /// Find the latest recording for a given stream ID.
    ///
    /// Blocks the thread and costs as much as [`Self::find_recording`].
    pub fn find_recording_for_stream(&self, stream_id: i32) -> Result<Option<RecordingDescriptor>, AeronCError> {
        self.find_recording(|desc| desc.stream_id() == stream_id)
    }

    /// Collect all recordings matching a predicate. Only matches are copied.
    ///
    /// Blocks the thread, as [`Self::find_recording`] does.
    pub fn collect_recordings<F>(&self, mut predicate: F) -> Result<Vec<RecordingDescriptor>, AeronCError>
    where
        F: FnMut(&AeronArchiveRecordingDescriptorRef) -> bool,
    {
        let mut recordings = Vec::new();
        self.list_recordings_fn(0, i32::MAX, |desc| {
            if predicate(desc) {
                recordings.push(desc.to_owned());
            }
        })?;
        Ok(recordings)
    }
}

impl<S: ResourceStorage<aeron_archive_recording_descriptor_t>> AeronArchiveRecordingDescriptor<S> {
    /// Copy this callback-scoped descriptor into an owned one that can be kept or sent to
    /// another thread. This allocates its three channel strings
    pub fn to_owned(&self) -> RecordingDescriptor {
        let start_position = self.start_position();
        // An unfinished recording reports -1 (the null position and timestamp)
        let stop_position = Some(self.stop_position()).filter(|position| *position >= 0);
        RecordingDescriptor {
            recording_id: self.recording_id(),
            start_position,
            stop_position,
            start_timestamp: self.start_timestamp(),
            stop_timestamp: Some(self.stop_timestamp()).filter(|timestamp| *timestamp >= 0),
            recording_length: stop_position.map(|stop| stop.saturating_sub(start_position)),
            control_session_id: self.control_session_id(),
            correlation_id: self.correlation_id(),
            session_id: self.session_id(),
            stream_id: self.stream_id(),
            initial_term_id: self.initial_term_id(),
            segment_file_length: self.segment_file_length(),
            term_buffer_length: self.term_buffer_length(),
            mtu_length: self.mtu_length(),
            channel: self.stripped_channel().to_string(),
            source_identity: self.source_identity().to_string(),
            original_channel: self.original_channel().to_string(),
        }
    }
}

macro_rules! impl_archive_position_methods {
    ($pub_type:ty) => {
        impl $pub_type {
            /// How far an Archive has recorded this publication, read from the Archive's counter.
            ///
            /// If several Archives record it, this reads the first counter. To choose the Archive, use
            /// [`RecordingPos::find_counter_id_by_stream`].
            ///
            /// # Errors
            ///
            /// - Nothing records this publication now.
            /// - Another channel has a recorded publication with the same stream ID and session ID, which can
            ///   happen if you choose session IDs yourself. Then follow the recording by its ID, with
            ///   [`AeronArchive::poll_for_recording_id`].
            ///
            /// Cost: every call takes a mutex, clones the client handle and scans every counter on
            /// the driver. For a UDP publication it also allocates a string. To read the position more than once, use [`RecordingProgress`]: it
            /// keeps the counter id and also reports a recording that stopped.
            pub fn get_archive_position(&self) -> Result<i64, AeronCError> {
                if let Some(aeron) = self.inner.get_handle_dependency::<Aeron>() {
                    let counter_reader = &aeron.counters_reader();
                    self.get_archive_position_with(counter_reader)
                } else {
                    Err(AeronCError::with_message(-1, "the publication has no client"))
                }
            }

            /// [`Self::get_archive_position`] with a counters reader that you already have.
            ///
            /// Cost: every call scans every counter on the driver. For a UDP publication it also
            /// allocates a string. To read the position more than once, use [`RecordingProgress::check`].
            ///
            /// # Errors
            ///
            /// As for [`Self::get_archive_position`].
            pub fn get_archive_position_with(
                &self,
                counters: &AeronCountersReader<impl ResourceStorage<aeron_counters_reader_t>>,
            ) -> Result<i64, AeronCError> {
                let constants = self.get_constants()?;
                let (stream_id, session_id) = (constants.stream_id(), constants.session_id());
                let counter_id = RecordingPos::find_counter_id_by_stream(counters, stream_id, session_id, None)?
                    .ok_or_else(|| {
                        AeronCError::with_message(-1, "no recording position counter for this publication")
                    })?;
                let position = counters.get_counter_value(counter_id)?;
                if position < 0 {
                    return Err(AeronCError::with_message(-1, "the recording has no position yet"));
                }
                Ok(position)
            }
        }
    };
}

impl_archive_position_methods!(AeronPublication);
impl_archive_position_methods!(AeronExclusivePublication);

/// Recording descriptor for owned recording data. The stop fields are `None` while the
/// recording is still open; the raw [`AeronArchiveRecordingDescriptor`] keeps Aeron's `-1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingDescriptor {
    pub recording_id: i64,
    pub start_position: i64,
    /// The recording's final position; `None` while it is open.
    pub stop_position: Option<i64>,
    pub start_timestamp: i64,
    /// When the recording stopped, in epoch milliseconds; `None` while it is open.
    pub stop_timestamp: Option<i64>,
    /// Bytes recorded, `stop_position - start_position`; `None` while the recording is open.
    pub recording_length: Option<i64>,
    pub control_session_id: i64,
    pub correlation_id: i64,
    pub session_id: i32,
    pub stream_id: i32,
    pub initial_term_id: i32,
    pub segment_file_length: i32,
    pub term_buffer_length: i32,
    pub mtu_length: i32,
    pub channel: String,
    pub source_identity: String,
    pub original_channel: String,
}

/// Wrapper for `Box<dyn PersistentSubscriptionListener>` that provides a stable
/// thin pointer for C FFI callbacks.
struct ListenerHolder {
    listener: Box<dyn PersistentSubscriptionListener>,
}

// Hand-written trampolines: the code generator only generates single-callback arguments,
// but this listener has 3 callbacks sharing one clientd. They fire inside the persistent
// poll, so a panic is caught (unwinding through C would break its state) and the poll
// raises it on return
//
// SAFETY, for all three: `create` passes the ListenerHolder as clientd, and the subscription
// keeps it alive as a dependency
unsafe extern "C" fn persistent_subscription_on_live_joined(clientd: *mut std::ffi::c_void) {
    let holder = &*(clientd as *const ListenerHolder);
    catch_panic((), || holder.listener.on_live_joined());
}

unsafe extern "C" fn persistent_subscription_on_live_left(clientd: *mut std::ffi::c_void) {
    let holder = &*(clientd as *const ListenerHolder);
    catch_panic((), || holder.listener.on_live_left());
}

#[cold]
unsafe extern "C" fn persistent_subscription_on_error(
    clientd: *mut std::ffi::c_void,
    error_code: c_int,
    error_message: *const std::os::raw::c_char,
) {
    let holder = &*(clientd as *const ListenerHolder);
    let msg = if !error_message.is_null() {
        std::ffi::CStr::from_ptr(error_message).to_string_lossy()
    } else {
        std::borrow::Cow::Borrowed("")
    };
    catch_panic((), || holder.listener.on_error(error_code, &msg));
}

/// Safe creation method for AeronArchivePersistentSubscription
impl AeronArchivePersistentSubscription {
    /// Create a persistent subscription from a context.
    ///
    /// The subscription retains the context, its client, archive context and listener
    /// until native cleanup finishes. Set every option on the context first: do not rely on a
    /// later change reaching this subscription. A context creates one subscription, so a second
    /// call with a clone of it returns an error.
    /// Set a Rust-owned client on the context or on its archive context before creating.
    ///
    /// It blocks as long as [`PersistentSubscriptionBuilder::build`] does.
    pub fn create(
        ctx: AeronArchivePersistentSubscriptionContext,
        listener: Option<Box<dyn PersistentSubscriptionListener>>,
    ) -> Result<Self, AeronCError> {
        use std::os::raw::c_void;

        let owner = ctx
            .inner
            .as_owned()
            .ok_or_else(|| AeronCError::with_message(-1, "persistent subscription requires an owning context"))?;
        // First, so that a context in use keeps its listener, which C has copied
        let reservation = owner.reserve_context()?;
        let archive = ctx
            .inner
            .get_handle_dependency::<AeronArchiveContext>()
            .ok_or_else(|| {
                AeronCError::with_message(-1, "set an owned archive context before creating the subscription")
            })?;
        let client = if let Some(client) = ctx.inner.get_handle_dependency::<Aeron>() {
            client
        } else {
            let client = archive.retained_aeron()?;
            ctx.set_aeron(&client)?;
            client
        };
        if unsafe { aeron_archive_context_get_aeron(archive.get_inner()) }.is_null() {
            archive.set_aeron(&client)?;
        }

        // Native reconnects read this archive context again, so no other subscription may use it
        // until this one has finished closing.
        let archive_owner = archive
            .inner
            .as_owned()
            .ok_or_else(|| AeronCError::with_message(-1, "persistent subscription requires an owning archive context"))?
            .clone();
        let archive_reservation = archive_owner.reserve_context()?;
        if let Some(listener) = listener {
            let mut holder = Box::new(ListenerHolder { listener });
            let holder_ptr: *mut ListenerHolder = &mut *holder;
            // SAFETY: C copies this listener. The context retains the heap allocation
            // before creation, including when creation fails and a context alias survives.
            unsafe {
                let c_listener = AeronArchivePersistentSubscriptionListener::new(
                    Some(persistent_subscription_on_live_joined),
                    Some(persistent_subscription_on_live_left),
                    Some(persistent_subscription_on_error),
                    holder_ptr as *mut c_void,
                )?;
                ctx.set_listener(c_listener.get_inner())?;
            }
            owner.replace_callback_dependency("persistent_subscription_listener", Some(holder));
        }

        let mut raw_ptr: *mut aeron_archive_persistent_subscription_t = std::ptr::null_mut();
        unsafe {
            let result = aeron_archive_persistent_subscription_create(&mut raw_ptr, ctx.get_inner());
            if result < 0 {
                return Err(AeronCError::from_status(result));
            }
            // Keep ownership in Rust so context aliases remain valid after closing the
            // subscription. Its dependency keeps the context alive during native close.
            aeron_archive_persistent_subscription_get_and_own_persistent_subscription_context(raw_ptr);
        }
        reservation.commit();
        archive_reservation.commit();

        let resource = ManagedCResource::<aeron_archive_persistent_subscription_t>::new(
            move |ctx_field| unsafe {
                *ctx_field = raw_ptr;
                0
            },
            Some(Box::new(move |ctx_field| unsafe {
                let result = aeron_archive_persistent_subscription_close(*ctx_field);
                if result >= 0 {
                    archive_owner.in_use.store(false, Ordering::Release);
                }
                result
            })),
            false,
        )?;
        resource.add_handle_dependency(&ctx);
        Ok(Self {
            inner: CResource::new(ResourceRef::new(resource)),
        })
    }

    /// Copy the terminal error code and message. Return `None` until the subscription fails.
    /// Invalid UTF-8 becomes the replacement character.
    ///
    /// Cost: a nonempty message allocates.
    pub fn get_failure_reason_owned(&self) -> Option<(i32, String)> {
        let mut message = String::new();
        let code = self.failure_reason(&mut message)?;
        Some((code, message))
    }

    /// Read the failure message without allocating. Invalid UTF-8 gives an empty string.
    /// Return the error code and the closure's result. Before failure, return `None` without calling the closure.
    /// Do not close the subscription through any handle inside the closure.
    pub fn with_failure_reason<R>(&self, f: impl FnOnce(&str) -> R) -> Option<(i32, R)> {
        // SAFETY: Aeron keeps the terminal message unchanged until the subscription closes.
        let (code, message) = unsafe { self.get_failure_reason() }?;
        Some((code, f(message)))
    }

    /// Read the terminal error code and borrow the message. Invalid UTF-8 gives an empty string.
    /// Return `None` until the subscription fails.
    ///
    /// # Safety
    /// Keep the subscription open until you finish reading the message.
    /// Do not call `close()` through another handle during the borrow.
    pub unsafe fn get_failure_reason(&self) -> Option<(i32, &str)> {
        let mut code = 0;
        let mut message = std::ptr::null();
        // SAFETY: the subscription is live and both output pointers are writable.
        let failed = unsafe {
            bindings::aeron_archive_persistent_subscription_failure_reason(self.get_inner(), &mut code, &mut message)
        };
        // SAFETY: on failure C returns a NUL-terminated message in the subscription.
        // The caller keeps that subscription open for the borrow.
        let reason = failed.then(|| (code, unsafe { native_text_from_ptr(message) }))?;
        Some(if reason == (0, "") { LIVE_PAST_RECORDING } else { reason })
    }
}

/// Where a persistent subscription starts, for [`PersistentSubscriptionBuilder::start_position`].
/// It converts from and to the number that Aeron uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StartPosition {
    /// Replay the recording from its start, then join the live stream
    Beginning,
    /// Join the live stream with no replay
    Live,
    /// Replay from this position, then join the live stream. Give the end of a message that you have
    /// processed and that is recorded.
    ///
    /// A live message can arrive before the Archive has recorded it. Store its end position only
    /// when [`RecordingProgress::check`] has reached it. Otherwise, after an Archive crash, the
    /// subscription can fail or skip new messages. See [resume without losing messages].
    ///
    /// [resume without losing messages]: https://mimran1980.github.io/ergo-aeron/docs/client-guide.html#resume-without-losing-messages
    At(i64),
}

impl From<i64> for StartPosition {
    fn from(position: i64) -> Self {
        match position {
            AERON_ARCHIVE_PERSISTENT_SUBSCRIPTION_FROM_START => Self::Beginning,
            AERON_ARCHIVE_PERSISTENT_SUBSCRIPTION_FROM_LIVE => Self::Live,
            position => Self::At(position),
        }
    }
}

impl From<StartPosition> for i64 {
    fn from(start: StartPosition) -> Self {
        match start {
            StartPosition::Beginning => AERON_ARCHIVE_PERSISTENT_SUBSCRIPTION_FROM_START,
            StartPosition::Live => AERON_ARCHIVE_PERSISTENT_SUBSCRIPTION_FROM_LIVE,
            StartPosition::At(position) => position,
        }
    }
}

/// Trait for persistent subscription event listeners.
/// This provides a safe Rust alternative to using raw C function pointers.
///
/// In the poll loop, prefer the state queries `is_live()` / `is_replaying()` /
/// `has_failed()` for control flow and treat this listener as observational
/// (logging/metrics). See Aeron's `PersistentSubscriptionListener`.
///
/// Callbacks run on the thread that polls the subscription, so a listener may hold
/// thread-local state such as `Rc`.
pub trait PersistentSubscriptionListener: 'static {
    /// Called when the persistent subscription transitions to consuming from the
    /// live stream. Can fire more than once: if the live image is lost the
    /// subscription falls back to replay and this fires again on rejoin.
    fn on_live_joined(&self) {}

    /// Called when the subscription loses the live stream, for example because the publisher
    /// closed. The subscription replays the recording from its position and joins the live
    /// stream again by itself. Can run more than once.
    ///
    /// If the Archive or its media driver crashed, the recording may not hold the last live
    /// messages, and new messages can take their positions. The subscription then skips those
    /// new messages. To be safe, close it and create a new one. Start it at the end of the last
    /// message that you have processed and that is recorded. See [resume without losing messages].
    ///
    /// [resume without losing messages]: https://mimran1980.github.io/ergo-aeron/docs/client-guide.html#resume-without-losing-messages
    fn on_live_left(&self) {}

    /// Called for **both** non-terminal and terminal errors. Non-terminal errors
    /// (timeouts, transient resource unavailability) are retried automatically.
    /// A terminal failure flips [`AeronArchivePersistentSubscription::has_failed`]
    /// to true. Check it in the poll loop and read the reason with
    /// [`AeronArchivePersistentSubscription::get_failure_reason_owned`].
    fn on_error(&self, error_code: i32, error_message: &str) {}
}

/// Builder for configuring and creating a persistent subscription.
/// This provides a fluent interface for setting up a persistent subscription
/// with proper CString handling.
///
/// The subscription keeps the Aeron client and archive context given here open until it
/// closes. Use [`Self::new_with_aeron`] to set the same Rust-owned client on both
/// contexts. The subscription copies the archive context, so later changes to yours do not
/// reach it.
///
/// # Examples
///
/// ```no_run
/// use ergo_aeron::*;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let context = AeronContext::new()?;
/// let aeron = Aeron::new(&context)?;
/// aeron.start()?;
/// let archive_context = AeronArchiveContext::new()?;
///
/// let mut subscription = PersistentSubscriptionBuilder::new_with_aeron(&archive_context, &aeron)?
///     .recording_id(0)
///     .live_channel("aeron:ipc")?
///     .live_stream_id(1001)
///     .replay_channel("aeron:udp?endpoint=localhost:0")?
///     .replay_stream_id(1002)
///     .build()?;
/// while !subscription.is_live() && !subscription.has_failed() {
///     subscription.poll_messages(|message, _header| println!("{} bytes", message.len()), 10)?;
/// }
///
/// subscription.close()?;
/// # Ok(())
/// # }
/// ```
#[must_use]
pub struct PersistentSubscriptionBuilder {
    ctx: AeronArchivePersistentSubscriptionContext,
    listener: Option<Box<dyn PersistentSubscriptionListener>>,
    aeron: Option<Aeron>,
}

fn channel_text(channel: &str) -> Result<std::ffi::CString, AeronCError> {
    std::ffi::CString::new(channel).map_err(|_| AeronCError::with_message(-1, "the channel contains a NUL byte"))
}

impl PersistentSubscriptionBuilder {
    /// Create a builder with a default configuration. It does not create a client,
    /// so call [`Self::archive_context`] and [`Self::aeron`] before `build`, or use
    /// [`Self::new_with_aeron`]
    pub fn new() -> Result<Self, AeronCError> {
        Ok(Self {
            ctx: AeronArchivePersistentSubscriptionContext::new()?,
            listener: None,
            aeron: None,
        })
    }

    /// A builder whose subscription and `archive_context` both use `aeron`, which it sets on
    /// the context too, so neither is left pointing at another client. The built
    /// subscription keeps both open until it closes.
    ///
    /// # Errors
    ///
    /// Returns the Aeron error if the context cannot be created or either setter fails.
    pub fn new_with_aeron(archive_context: &AeronArchiveContext, aeron: &Aeron) -> Result<Self, AeronCError> {
        archive_context.set_aeron(aeron)?;
        Self::new()?.aeron(aeron)?.archive_context(archive_context)
    }

    /// Set the Aeron client to use.
    ///
    /// # Errors
    ///
    /// Returns the Aeron error if the context rejects the client.
    pub fn aeron(mut self, aeron: &Aeron) -> Result<Self, AeronCError> {
        self.ctx.set_aeron(aeron)?;
        self.aeron = Some(aeron.clone());
        Ok(self)
    }

    /// Set the archive context to use.
    ///
    /// # Errors
    ///
    /// Returns the Aeron error if the context rejects the archive context.
    pub fn archive_context(self, ctx: &AeronArchiveContext) -> Result<Self, AeronCError> {
        self.ctx.set_archive_context(ctx)?;
        Ok(self)
    }

    /// Set the live channel.
    ///
    /// # Errors
    ///
    /// The text contains a NUL byte, or Aeron cannot copy it.
    pub fn live_channel(self, channel: &str) -> Result<Self, AeronCError> {
        self.ctx.set_live_channel(&channel_text(channel)?)?;
        Ok(self)
    }

    /// Set the live stream ID.
    pub fn live_stream_id(self, id: i32) -> Self {
        // The C setters of the plain numbers only store them, and always return 0
        let _ = self.ctx.set_live_stream_id(id);
        self
    }

    /// Set the replay channel.
    ///
    /// # Errors
    ///
    /// The text contains a NUL byte, or Aeron cannot copy it.
    pub fn replay_channel(self, channel: &str) -> Result<Self, AeronCError> {
        self.ctx.set_replay_channel(&channel_text(channel)?)?;
        Ok(self)
    }

    /// Set the replay stream ID.
    pub fn replay_stream_id(self, id: i32) -> Self {
        let _ = self.ctx.set_replay_stream_id(id);
        self
    }

    /// Where to start. The default is [`StartPosition::Live`].
    pub fn start_position(self, start: StartPosition) -> Self {
        let _ = self.ctx.set_start_position(start.into());
        self
    }

    /// Set the recording ID.
    pub fn recording_id(self, id: i64) -> Self {
        let _ = self.ctx.set_recording_id(id);
        self
    }

    /// Set the listener for events.
    pub fn listener<L: PersistentSubscriptionListener>(mut self, listener: L) -> Self {
        self.listener = Some(Box::new(listener));
        self
    }

    /// Pre-allocate the state counter so an external observer can read the PS state-machine
    /// state. If unset the PS allocates one itself. Maps to Aeron's `Context.stateCounter`.
    /// The subscription takes the counter over: it closes it, as does setting the slot again.
    /// The builder keeps the counter's client open as long as the subscription needs it.
    ///
    /// ```no_run
    /// # use ergo_aeron::*;
    /// fn hand_over(
    ///     builder: PersistentSubscriptionBuilder,
    ///     counter: AeronCounter,
    /// ) -> Result<PersistentSubscriptionBuilder, AeronCError> {
    ///     builder.state_counter(counter)
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Refuses a borrowed counter, or one with another live clone, because C will close it.
    pub fn state_counter(self, counter: AeronCounter) -> Result<Self, AeronCError> {
        self.transfer_counter(
            counter,
            AeronArchivePersistentSubscriptionContext::get_state_counter,
            AeronArchivePersistentSubscriptionContext::set_state_counter,
        )
    }

    /// Counter holding the byte gap between replay and live when the live image is added.
    /// Maps to Aeron's `Context.joinDifferenceCounter`. Taken over as in [`Self::state_counter`].
    ///
    /// # Errors
    ///
    /// As [`Self::state_counter`].
    pub fn join_difference_counter(self, counter: AeronCounter) -> Result<Self, AeronCError> {
        self.transfer_counter(
            counter,
            AeronArchivePersistentSubscriptionContext::get_join_difference_counter,
            AeronArchivePersistentSubscriptionContext::set_join_difference_counter,
        )
    }

    /// Counter holding the number of times the PS has dropped off the live stream.
    /// Maps to Aeron's `Context.liveLeftCounter`. Taken over as in [`Self::state_counter`].
    ///
    /// # Errors
    ///
    /// As [`Self::state_counter`].
    pub fn live_left_counter(self, counter: AeronCounter) -> Result<Self, AeronCError> {
        self.transfer_counter(
            counter,
            AeronArchivePersistentSubscriptionContext::get_live_left_counter,
            AeronArchivePersistentSubscriptionContext::set_live_left_counter,
        )
    }

    /// Counter holding the number of times the PS has switched to the live stream.
    /// Maps to Aeron's `Context.liveJoinedCounter`. Taken over as in [`Self::state_counter`].
    ///
    /// # Errors
    ///
    /// As [`Self::state_counter`].
    pub fn live_joined_counter(self, counter: AeronCounter) -> Result<Self, AeronCError> {
        self.transfer_counter(
            counter,
            AeronArchivePersistentSubscriptionContext::get_live_joined_counter,
            AeronArchivePersistentSubscriptionContext::set_live_joined_counter,
        )
    }

    fn transfer_counter(
        self,
        counter: AeronCounter,
        get: fn(&AeronArchivePersistentSubscriptionContext) -> Option<Ref<'_, AeronCounter>>,
        set: unsafe fn(&AeronArchivePersistentSubscriptionContext, &AeronCounter) -> Result<i32, AeronCError>,
    ) -> Result<Self, AeronCError> {
        let Some(owner) = counter.inner.as_owned() else {
            return Err(AeronCError::with_message(
                -1,
                "a borrowed counter cannot be handed over",
            ));
        };
        if ResourceRef::strong_count(owner) > 1 {
            return Err(AeronCError::with_message(-1, "the counter has other live clones"));
        }
        let previous = get(&self.ctx).map_or(std::ptr::null_mut(), |view| view.get_inner());
        // SAFETY: this is the counter's only Rust handle, and it is consumed here: the context
        // keeps its owner, with its client, while Rust cleanup is turned off below, so C's
        // close is the only one
        unsafe { set(&self.ctx, &counter)? };
        if !previous.is_null() && previous != counter.get_inner() {
            // The context owned the old counter but no longer holds it.
            // SAFETY: the context held `previous`, and no Rust cleanup will close it
            unsafe { aeron_counter_close(previous, None, std::ptr::null_mut()) };
        }
        owner.close_already_called.store(true, Ordering::SeqCst);
        self.ctx.inner.add_handle_dependency(&counter);
        Ok(self)
    }

    /// Build the persistent subscription, which keeps its Aeron client and archive context
    /// open until it closes.
    ///
    /// Cost: it blocks until the media driver has added four counters, some 140 ms with a default client.
    /// If the driver is frozen, that takes the driver timeout. In a loop that must not wait, add the
    /// counters with [`Aeron::async_add_counter`] first, and pass all of them: [`Self::state_counter`],
    /// [`Self::join_difference_counter`], [`Self::live_left_counter`] and [`Self::live_joined_counter`].
    ///
    /// Each time the subscription connects to the Archive, its poll waits for an answer of the driver too,
    /// some 30 ms. It does not if the Archive context has the response channel
    /// `aeron:ipc?control-mode=response`, for an Archive on your host.
    pub fn build(mut self) -> Result<AeronArchivePersistentSubscription, AeronCError> {
        let subscription = AeronArchivePersistentSubscription::create(self.ctx, self.listener.take())?;
        if let Some(inner) = subscription.inner.as_owned() {
            if let Some(aeron) = self.aeron.take() {
                inner.add_handle_dependency(&aeron);
            }
        }
        Ok(subscription)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use log::info;

    use super::test_support::*;
    use crate::testing::{
        EmbeddedArchiveMediaDriverProcess, find_unused_udp_port, find_unused_udp_ports, valgrind_timeout,
    };

    #[test]
    fn archive_message_timeout_duration_preserves_units_and_saturates() -> Result<(), AeronCError> {
        let context = AeronArchiveContext::new()?;
        let timeout = Duration::from_nanos(123_456_789);
        context.set_message_timeout(timeout)?;
        assert_eq!(context.get_message_timeout_ns(), 123_456_789);
        assert_eq!(context.get_message_timeout(), timeout);
        context.set_message_timeout(Duration::MAX)?;
        assert_eq!(context.get_message_timeout_ns(), (i64::MAX / 2) as u64);
        Ok(())
    }

    /// The first connection keeps the default strategy that C allocated. A second one uses the
    /// replacement, which the context frees once.
    #[test]
    #[serial_test::serial]
    fn replacing_the_idle_strategy_after_connect_keeps_the_handler() -> Result<(), Box<dyn std::error::Error>> {
        let (driver, root) = start_archive_driver()?;
        let (ready_archive, aeron) = driver.archive_connect()?;
        drop(ready_archive);
        let context = driver.archive_context(&aeron)?;
        let archive = context.async_connect()?.poll_blocking(valgrind_timeout(5))?;
        let calls = Arc::new(AtomicUsize::new(0));
        let lifetime = Arc::downgrade(&calls);
        let capture = calls.clone();
        drop(calls);
        context.set_idle_strategy(Some(move |_: i32| {
            capture.fetch_add(1, Ordering::SeqCst);
        }))?;
        // Whether one idle of the connection calls the replacement.
        let idles_on_replacement = |archive: &AeronArchive| {
            let calls = || lifetime.upgrade().unwrap().load(Ordering::SeqCst);
            let before = calls();
            archive.idle();
            calls() - before == 1
        };
        assert!(!idles_on_replacement(&archive));
        let second = context.connect(valgrind_timeout(5))?;
        assert!(idles_on_replacement(&second));
        drop(context);
        assert!(!idles_on_replacement(&archive));
        assert!(idles_on_replacement(&second));
        drop(archive);
        drop(second);
        assert!(lifetime.upgrade().is_none());
        drop(driver);
        drop(root);
        Ok(())
    }

    // Uses a real archive because Aeron copies the callback pointers inside async connect.
    #[test]
    #[serial_test::serial]
    fn connected_archive_keeps_its_handler_snapshot_until_it_closes() -> Result<(), Box<dyn std::error::Error>> {
        let (driver, root) = start_archive_driver()?;
        // Wait for archive startup.
        let (ready_archive, aeron) = driver.archive_connect()?;

        for use_helper in [true, false] {
            let context = driver.archive_context(&aeron)?;
            let old_calls = Arc::new(AtomicUsize::new(0));
            let new_calls = Arc::new(AtomicUsize::new(0));
            let old_lifetime = Arc::downgrade(&old_calls);
            let new_lifetime = Arc::downgrade(&new_calls);

            let old_capture = old_calls.clone();
            // Ignore the returned Handler. The context must retain the closure itself.
            context.set_error_handler(Some(move |_, _: &str| {
                old_capture.fetch_add(1, Ordering::SeqCst);
            }))?;

            // C copies the context and its old callback pointer here, before polling.
            let connecting = if use_helper {
                context.async_connect()?
            } else {
                context.async_connect()?
            };
            let unused = Arc::new(());
            let unused_lifetime = Arc::downgrade(&unused);
            context.set_error_handler(Some(move |_, _: &str| {
                std::hint::black_box(&unused);
            }))?;
            let new_capture = new_calls.clone();
            context.set_error_handler(Some(move |_, _: &str| {
                new_capture.fetch_add(1, Ordering::SeqCst);
            }))?;

            assert!(unused_lifetime.upgrade().is_none());
            let archive = connecting.poll_blocking(valgrind_timeout(5))?;
            let borrowed = archive.get_archive_context();
            let same_borrow = borrowed.as_ref();
            assert_eq!(borrowed.get_inner(), same_borrow.get_inner());
            let retained = archive.retain_archive_context()?;
            let retained_clone = retained.clone();
            assert_eq!(borrowed.get_inner(), retained.as_ref().get_inner());
            assert_eq!(retained.as_ref().get_inner(), retained_clone.as_ref().get_inner());
            drop(same_borrow);
            drop(borrowed);
            assert!(archive.get_archive_id() > 0);
            assert_eq!(old_calls.load(Ordering::SeqCst), 0);
            assert_eq!(new_calls.load(Ordering::SeqCst), 0);

            // Invoke directly to check which callback each context stored.
            use super::replaceable_error_handler_tests::run_error_handler;
            run_error_handler(&*archive.get_archive_context());
            assert_eq!(old_calls.load(Ordering::SeqCst), 1);
            assert_eq!(new_calls.load(Ordering::SeqCst), 0);
            run_error_handler(&context);
            assert_eq!(old_calls.load(Ordering::SeqCst), 1);
            assert_eq!(new_calls.load(Ordering::SeqCst), 1);

            drop(old_calls);
            drop(new_calls);
            assert!(old_lifetime.upgrade().is_some());
            archive.close()?;
            // The retained context keeps the archive's native allocation and
            // callback snapshot alive after the original archive is closed.
            assert!(old_lifetime.upgrade().is_some());
            run_error_handler(&*retained.as_ref());
            assert_eq!(old_lifetime.upgrade().unwrap().load(Ordering::SeqCst), 2);
            drop(retained);
            assert!(old_lifetime.upgrade().is_some());
            assert_eq!(
                retained_clone.as_ref().get_control_request_stream_id(),
                context.get_control_request_stream_id()
            );
            drop(retained_clone);
            assert!(old_lifetime.upgrade().is_none());
            drop(connecting);
            // Keeping the original context alive must not keep the old snapshot alive.
            assert!(old_lifetime.upgrade().is_none());
            assert!(new_lifetime.upgrade().is_some());
            drop(context);
            assert!(new_lifetime.upgrade().is_none());
        }
        drop(ready_archive);
        drop(aeron);
        drop(driver);
        std::fs::remove_dir(root)?;
        Ok(())
    }

    fn start_archive_driver()
    -> Result<(EmbeddedArchiveMediaDriverProcess, std::path::PathBuf), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!(
            "ergo-aeron-context-{}-{}",
            std::process::id(),
            Aeron::nano_clock()
        ));
        let [request, events] = find_unused_udp_ports(19000).ok_or("no free UDP ports")?;
        let driver = EmbeddedArchiveMediaDriverProcess::start_in(
            &root,
            &root,
            &format!("aeron:udp?endpoint=localhost:{request}"),
            "aeron:udp?endpoint=localhost:0",
            &format!("aeron:udp?endpoint=localhost:{events}"),
        )?;
        Ok((driver, root))
    }

    // a pointer-free struct gets a safe `clone_struct` whose copy is independent of the source
    #[test]
    fn clone_struct_of_pointer_free_struct_is_independent() {
        let signal = AeronArchiveRecordingSignal::default();
        unsafe { signal.get_inner_mut().recording_id = 7 };
        let copy = signal.clone_struct();
        unsafe { signal.get_inner_mut().recording_id = 8 };
        assert_eq!(copy.recording_id(), 7);
        assert_ne!(copy.get_inner(), signal.get_inner());
    }

    // Borrowing shares the native struct without cloning its owner.
    #[test]
    fn borrowed_view_shares_the_struct() {
        let signal = AeronArchiveRecordingSignal::default();
        let shared = signal.as_ref();
        unsafe { signal.get_inner_mut().recording_id = 7 };
        assert_eq!(shared.recording_id(), 7);
        assert_eq!(shared.get_inner(), signal.get_inner());
    }

    #[test]
    fn archive_error_uses_native_code_without_a_message_marker() {
        for code in [
            AERON_ARCHIVE_ERROR_CODE_GENERIC,
            AERON_ARCHIVE_ERROR_CODE_UNKNOWN_RECORDING,
            AERON_ARCHIVE_ERROR_CODE_STORAGE_SPACE,
            AERON_ARCHIVE_CLIENT_ERROR_NOT_CONNECTED,
        ] {
            let native_code = -code;
            let error = capture_native_archive_error(native_code, c"plain error text");
            assert_eq!(error.code, AeronArchiveErrorCode::from_code(code));
            assert!(error.message.contains("plain error text"));
        }
    }

    #[test]
    fn archive_error_ignores_error_code_text_in_the_message() {
        let error = capture_native_archive_error(
            -AERON_ARCHIVE_ERROR_CODE_UNKNOWN_RECORDING,
            c"errorCode=11 is part of the message",
        );
        assert_eq!(error.code, AeronArchiveErrorCode::UnknownRecording);
        assert!(error.message.contains("errorCode=11"));
    }

    #[test]
    fn archive_error_preserves_unknown_native_codes_and_errno() {
        for code in [-217, -2003, -11, 5, 13, 22, 110] {
            let error = capture_native_archive_error(code, c"plain error text");
            assert_eq!(error.code, AeronArchiveErrorCode::Unknown(code));
        }
    }

    fn capture_native_archive_error(code: i32, message: &std::ffi::CStr) -> AeronArchiveError {
        // SAFETY: the format and message are NUL-terminated. Aeron copies them
        // into this thread's error buffer before returning.
        unsafe {
            aeron_err_set(
                code,
                c"test".as_ptr(),
                c"test".as_ptr(),
                0,
                c"%s".as_ptr(),
                message.as_ptr(),
            );
        }
        let error = AeronArchiveError::from_code(-1);
        unsafe { aeron_err_clear() };
        error
    }

    #[test]
    fn archive_errors_preserve_native_codes_when_converted_to_c_errors() {
        for code in (200..=216)
            .map(|code| -code)
            .chain([-2000, -2001, -2002, -217, 5, 13, 22, 110])
        {
            let error = capture_native_archive_error(code, c"captured error text");
            let expected = error.code;
            let error: AeronCError = error.into();
            assert_eq!(error.code, code);
            assert_eq!(AeronArchiveErrorCode::from_native_code(error.code), expected);
            assert!(error.message().unwrap().contains("captured error text"));
        }
    }

    #[test]
    fn archive_native_codes_do_not_use_the_wire_code_namespace() {
        for code in [0, 5, -5, 13, -13, 16, -16, i32::MIN, i32::MAX] {
            let typed = AeronArchiveErrorCode::from_native_code(code);
            assert_eq!(typed, AeronArchiveErrorCode::Unknown(code));
            assert_eq!(typed.as_native_code(), code);
        }
        assert_eq!(
            AeronArchiveErrorCode::from_code(5),
            AeronArchiveErrorCode::UnknownRecording
        );
    }

    #[test]
    fn archive_error_uses_the_return_value_when_no_native_code_was_set() {
        unsafe { aeron_err_clear() };
        assert_eq!(
            AeronArchiveError::from_code(-4321).code,
            AeronArchiveErrorCode::Unknown(-4321)
        );
    }

    #[test]
    fn archive_error_codes_round_trip() {
        for code in 0..=16 {
            let parsed = AeronArchiveErrorCode::from_code(code);
            assert_ne!(
                parsed,
                AeronArchiveErrorCode::Unknown(code),
                "code {code} must map to a named variant"
            );
            assert_eq!(AeronArchiveErrorCode::from_code(code + 200), parsed);
            assert_eq!(AeronArchiveErrorCode::from_code(-(code + 200)), parsed);
            // SAFETY: this native function maps an integer and has no pointer arguments.
            let native = unsafe { aeron_archive_client_map_archive_to_client_error_code(code) };
            assert_eq!(parsed.as_native_code(), -native);
        }
    }

    #[test]
    #[serial]
    fn archive_errors_use_native_codes_for_blocking_and_unsolicited_responses() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        let (aeron, context, driver, publication_errors, errors) = start_aeron_archive()?;
        let result = (|| -> Result<(), Box<dyn Error>> {
            let archive = context.connect(valgrind_timeout(30))?;
            let error = archive.get_start_position(i64::MAX).unwrap_err();
            assert_eq!(error.code, AeronArchiveErrorCode::UnknownRecording);
            let error: AeronCError = error.into();
            assert_eq!(error.code, -AERON_ARCHIVE_ERROR_CODE_UNKNOWN_RECORDING);

            // Leave the previous error in TLS. The unsolicited response has a
            // different code, which must come from the response poller.
            let correlation = aeron.next_correlation_id();
            let proxy = archive.proxy();
            let deadline = Instant::now() + valgrind_timeout(60);
            while !proxy.stop_recording_subscription(correlation, i64::MAX.into()) {
                assert!(Instant::now() < deadline, "could not publish the Archive request");
                sleep(Duration::from_millis(1));
            }
            let error = loop {
                if let Some(error) = archive.poll_for_error()? {
                    break error;
                }
                assert!(Instant::now() < deadline, "Archive error response did not arrive");
                sleep(Duration::from_millis(1));
            };
            assert_eq!(error.code, AeronArchiveErrorCode::UnknownSubscription);
            assert!(!error.message.is_empty());
            assert!(!error.message.contains("errorCode="));
            assert!(archive.poll_for_error()?.is_none());

            Ok(())
        })();
        drop(context);
        drop(aeron);
        drop(driver);
        drop(publication_errors);
        drop(errors);
        result
    }

    #[test]
    fn archive_client_error_codes_match_bindings() {
        for (code, variant) in [
            (
                AERON_ARCHIVE_CLIENT_ERROR_REENTRANT_CALL,
                AeronArchiveErrorCode::ReentrantCall,
            ),
            (
                AERON_ARCHIVE_CLIENT_ERROR_NOT_CONNECTED,
                AeronArchiveErrorCode::NotConnected,
            ),
            (
                AERON_ARCHIVE_CLIENT_ERROR_ILLEGAL_STATE,
                AeronArchiveErrorCode::IllegalState,
            ),
        ] {
            assert_eq!(AeronArchiveErrorCode::from_code(code), variant);
            assert_eq!(AeronArchiveErrorCode::from_code(-code), variant);
            // FFI functions return -1; the actual local client code lives in TLS.
            unsafe {
                aeron_err_set(
                    -code,
                    c"test".as_ptr(),
                    c"test".as_ptr(),
                    0,
                    c"local client failure".as_ptr(),
                );
            }
            assert_eq!(AeronArchiveError::from_code(-1).code, variant);
        }
        unsafe { aeron_err_clear() };
    }

    #[test]
    fn recording_position_key_layout_matches_wire_format() {
        use std::mem::{align_of, offset_of, size_of};
        assert_eq!(size_of::<aeron_archive_recording_position_key_layout_t>(), 16);
        assert_eq!(align_of::<aeron_archive_recording_position_key_layout_t>(), 4);
        assert_eq!(
            offset_of!(aeron_archive_recording_position_key_layout_t, recording_id),
            0
        );
        assert_eq!(offset_of!(aeron_archive_recording_position_key_layout_t, session_id), 8);
        assert_eq!(
            offset_of!(aeron_archive_recording_position_key_layout_t, source_identity_length),
            12
        );
    }

    #[test]
    fn archive_context_configuration_round_trips() -> Result<(), AeronCError> {
        let context = AeronArchiveContext::new()?;
        context.set_client_name(c"archive-review")?;
        context.set_recording_events_stream_id(1540)?;
        context.set_control_term_buffer_length(128 * 1024)?;
        context.set_control_mtu_length(4096)?;
        assert_eq!(context.get_client_name_owned(), "archive-review");
        assert_eq!(context.get_recording_events_stream_id(), 1540);
        assert_eq!(context.get_control_term_buffer_length(), 128 * 1024);
        assert_eq!(context.get_control_mtu_length(), 4096);
        for sparse in [true, false] {
            context.set_control_term_buffer_sparse(sparse)?;
            assert_eq!(context.get_control_term_buffer_sparse(), sparse);
        }
        Ok(())
    }

    #[test]
    fn archive_context_text_getter_variants() -> Result<(), AeronCError> {
        let context = AeronArchiveContext::new()?;
        context.set_control_response_channel(c"aeron:ipc")?;

        assert_eq!(context.get_control_response_channel_owned(), "aeron:ipc");
        crate::test_alloc::assert_no_heap_allocation(|| {
            context.with_control_response_channel(|text| assert_eq!(text, "aeron:ipc"));
        });
        // SAFETY: the context remains alive and unchanged while the text is read.
        assert_eq!(unsafe { context.get_control_response_channel() }, "aeron:ipc");
        Ok(())
    }

    /// The challenge is binary, so it is read by its native byte count and never as text.
    #[test]
    fn poller_challenge_is_read_as_bytes_by_its_length() {
        // SAFETY: a zeroed poller owns no native resource; the test points its buffer at its own bytes.
        let poller = unsafe { AeronArchiveControlResponsePoller::new_zeroed_on_stack() };
        assert!(poller.encoded_challenge_buffer_owned().is_empty());
        poller.with_encoded_challenge_buffer(|bytes| assert!(bytes.is_empty()));

        // Zero padded past the challenge, with a zero byte inside it
        let mut buffer = *b"ab\0cd\0\0\0";
        // SAFETY: the poller is a local value and the buffer outlives every read below.
        unsafe {
            let native = poller.get_inner();
            (*native).encoded_challenge_buffer = buffer.as_mut_ptr().cast();
            (*native).encoded_challenge.length = 5;
        }
        assert_eq!(poller.encoded_challenge_buffer_owned(), b"ab\0cd");
        crate::test_alloc::assert_no_heap_allocation(|| {
            poller.with_encoded_challenge_buffer(|bytes| assert_eq!(bytes, b"ab\0cd"));
        });
    }

    #[test]
    fn archive_client_name_enforces_the_byte_limit() -> Result<(), Box<dyn std::error::Error>> {
        let context = AeronArchiveContext::new()?;
        let limit = AERON_COUNTER_MAX_CLIENT_NAME_LENGTH;
        for name in [String::new(), "a".repeat(limit), "é".repeat(limit / 2)] {
            context.set_client_name(&name.as_str().into_c_string())?;
            assert_eq!(context.get_client_name_owned(), name);
        }
        let previous = context.get_client_name_owned();
        for name in ["a".repeat(limit + 1), "é".repeat(limit / 2 + 1)] {
            let error = context.set_client_name(&name.into_c_string()).unwrap_err();
            assert_eq!(error.code, -1);
            Aeron::with_errmsg(|message| assert!(message.contains("client_name length")));
            assert_eq!(context.get_client_name_owned(), previous);
        }
        Ok(())
    }

    #[test]
    #[serial_test::serial]
    fn archive_propagates_its_client_name_and_control_session_info() -> Result<(), Box<dyn std::error::Error>> {
        let (client, original_context, _driver, _publication_errors, _errors) = start_aeron_archive()?;
        let request = original_context.get_control_request_channel_owned().into_c_string();
        let response = original_context.get_control_response_channel_owned().into_c_string();

        // Without a Rust-owned client the connect fails at once instead of timing out
        let context = AeronArchiveContext::new()?;
        context.set_control_request_channel(&request)?;
        context.set_control_response_channel(&response)?;
        let start = std::time::Instant::now();
        let error = context
            .connect(valgrind_timeout(30))
            .err()
            .ok_or("connect needs a client")?;
        assert!(error.to_string().contains("Rust-owned Aeron client"), "{error}");
        // The 30 s connect timeout is not waited out. A loaded host can stall a thread for seconds.
        assert!(start.elapsed() < valgrind_timeout(15));

        for name in [None, Some(c"upstream-port")] {
            let context = AeronArchiveContext::new()?;
            context.set_aeron(&client)?;
            context.set_control_request_channel(&request)?;
            context.set_control_response_channel(&response)?;
            if let Some(name) = name {
                context.set_client_name(name)?;
            }
            let archive = context.connect(valgrind_timeout(30))?;
            let reader = client.counters_reader();
            // The Archive allocates the counter on its own thread; on a loaded host it can come
            // after the connect returns
            let start = Instant::now();
            let label = loop {
                let mut label = None;
                reader.foreach_typed_counter_fn(|_, _, counter_type, key, text| {
                    if counter_type == AeronCounterTypeId::ArchiveControlSession
                        && key[..8] == archive.get_archive_id().to_ne_bytes()
                        && key[8..16] == archive.control_session_id().to_ne_bytes()
                    {
                        label = Some(text.to_owned());
                    }
                });
                if let Some(label) = label {
                    break label;
                }
                if start.elapsed() > valgrind_timeout(60) {
                    return Err("Archive control session counter is missing".into());
                }
                thread::yield_now();
            };
            assert!(
                label.contains(&format!("name={} version=", context.get_client_name_owned())),
                "{label}"
            );
            assert!(
                label.contains(&format!("archiveId={}", archive.get_archive_id())),
                "{label}"
            );
        }
        Ok(())
    }

    #[test]
    #[serial_test::serial]
    fn persistent_subscription_context_closes_and_the_archive_context_builds_again()
    -> Result<(), Box<dyn std::error::Error>> {
        let (aeron, archive_context, media_driver, publication_errors, errors) = start_aeron_archive()?;
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            // Rust owns the context after `build`, so closing the first subscription must leave
            // the archive context free for a second build
            for _ in 0..2 {
                let subscription = PersistentSubscriptionBuilder::new_with_aeron(&archive_context, &aeron)?
                    .recording_id(42)
                    .live_channel("aeron:ipc")?
                    .live_stream_id(7)
                    .replay_channel("aeron:ipc")?
                    .replay_stream_id(8)
                    .build()?;
                let borrowed = subscription.get_persistent_subscription_context();
                assert!(!borrowed.is_null());
                subscription.close()?;
            }
            Ok(())
        })();
        drop(aeron);
        drop(archive_context);
        drop(media_driver);
        drop(publication_errors);
        drop(errors);
        result
    }

    #[test]
    #[serial_test::serial]
    fn recording_counter_lookup_isolates_archives_and_copies_source_identity() -> Result<(), Box<dyn std::error::Error>>
    {
        let (aeron, archive_context, media_driver, publication_errors, errors) = start_aeron_archive()?;
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let make_key = |archive_id: i64| {
                let mut key = Vec::from(42_i64.to_ne_bytes());
                key.extend_from_slice(&7_i32.to_ne_bytes());
                key.extend_from_slice(&3_i32.to_ne_bytes());
                key.extend_from_slice(b"ipc");
                key.extend_from_slice(&archive_id.to_ne_bytes());
                key
            };
            let first = aeron.add_counter(
                AeronCounterTypeId::ArchiveRecordingPosition.code(),
                &make_key(10),
                "first archive",
                valgrind_timeout(60),
            )?;
            let second = aeron.add_counter(
                AeronCounterTypeId::ArchiveRecordingPosition.code(),
                &make_key(20),
                "second archive",
                valgrind_timeout(60),
            )?;
            let reader = aeron.counters_reader();
            let first_id = first.get_constants()?.counter_id();
            let second_id = second.get_constants()?.counter_id();
            for (archive_id, expected) in [
                (Some(10), Some(first_id)),
                (Some(20), Some(second_id)),
                (None, Some(first_id)),
                (Some(30), None),
            ] {
                assert_eq!(
                    RecordingPos::find_counter_id_by_session(&reader, 7, archive_id),
                    expected
                );
                assert_eq!(
                    RecordingPos::find_counter_id_by_recording_id(&reader, 42, archive_id),
                    expected
                );
                let found = testing::find_counter_id_by_session_blocking(&reader, 7, archive_id, Duration::ZERO);
                match expected {
                    Some(expected) => assert_eq!(found?, expected),
                    None => assert_eq!(found.unwrap_err().kind(), AeronErrorType::TimedOut),
                }
            }
            assert_eq!(RecordingPos::find_counter_id_by_session(&reader, 99, None), None);
            assert_eq!(RecordingPos::find_counter_id_by_recording_id(&reader, 99, None), None);
            for (capacity, expected) in [(0, &b""[..]), (1, &b"\0"[..]), (3, &b"ip\0"[..]), (4, &b"ipc\0"[..])] {
                let mut buffer = vec![0xff; capacity];
                let copied = RecordingPos::get_source_identity(&reader, second_id, &mut buffer)?;
                assert_eq!(copied, capacity.saturating_sub(1).min(3));
                assert_eq!(buffer, expected);
            }
            assert!(RecordingPos::get_source_identity(&reader, -1, &mut [0; 4]).is_err());
            // Upstream rejects negative lengths and clamps corrupt positive lengths
            // before copying bytes from the fixed-size counter key.
            for length in [-13_i32, 1_000_000] {
                let mut key = [b'x'; AERON_COUNTER_MAX_KEY_LENGTH];
                key[..8].copy_from_slice(&43_i64.to_ne_bytes());
                key[8..12].copy_from_slice(&8_i32.to_ne_bytes());
                key[12..16].copy_from_slice(&length.to_ne_bytes());
                let counter = aeron.add_counter(
                    AeronCounterTypeId::ArchiveRecordingPosition.code(),
                    &key,
                    "malformed source identity",
                    valgrind_timeout(60),
                )?;
                let mut destination = [0x5a; 128];
                let result =
                    RecordingPos::get_source_identity(&reader, counter.get_constants()?.counter_id(), &mut destination);
                if length < 0 {
                    assert!(result.is_err());
                    assert_eq!(destination, [0x5a; 128]);
                } else {
                    let maximum = key.len() - 16 - std::mem::size_of::<i64>();
                    assert_eq!(result?, maximum);
                    assert_eq!(&destination[..maximum], vec![b'x'; maximum]);
                    assert_eq!(destination[maximum], 0);
                    assert!(destination[maximum + 1..].iter().all(|byte| *byte == 0x5a));
                }
            }
            Ok(())
        })();
        drop(aeron);
        drop(archive_context);
        drop(media_driver);
        drop(publication_errors);
        drop(errors);
        result
    }

    /// Pins the enum to the aeron C source: every `ARCHIVE_ERROR_CODE_*` define the
    /// submodule has must map to a named variant. When `just update-aeron-version`
    /// pulls a release that adds or renumbers codes, this fails and points at the gap.
    #[test]
    fn archive_error_codes_match_the_c_source() {
        let source = ergo_aeron_src::source_dir().join("aeron-archive/src/main/c/client/aeron_archive_client.c");
        let header = std::fs::read_to_string(source).expect("aeron submodule source missing");
        let mut found = 0;
        for line in header.lines() {
            let Some(rest) = line.trim().strip_prefix("#define ARCHIVE_ERROR_CODE_") else {
                continue;
            };
            let mut parts = rest.split_whitespace();
            let name = parts.next().unwrap_or_default();
            let value: i32 = parts
                .next()
                .unwrap_or_default()
                .trim_matches(|c| c == '(' || c == ')')
                .parse()
                .unwrap_or_else(|_| panic!("unparseable value for ARCHIVE_ERROR_CODE_{name}"));
            let parsed = AeronArchiveErrorCode::from_code(value);
            assert_ne!(
                parsed,
                AeronArchiveErrorCode::Unknown(value),
                "C source defines ARCHIVE_ERROR_CODE_{name} = {value} but AeronArchiveErrorCode has no variant for it"
            );
            assert_eq!(
                format!("{parsed:?}").to_lowercase(),
                name.replace('_', "").to_lowercase(),
                "ARCHIVE_ERROR_CODE_{name} = {value} maps to the wrong AeronArchiveErrorCode variant"
            );
            found += 1;
        }
        assert!(
            found >= 17,
            "expected at least 17 ARCHIVE_ERROR_CODE_* defines, found {found}"
        );
    }
    use serial_test::serial;
    use std::cell::Cell;
    use std::error;
    use std::error::Error;
    use std::rc::Rc;
    use std::str::FromStr;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    #[test]
    fn test_uri_string_builder() -> Result<(), AeronCError> {
        let builder = AeronUriStringBuilder::default();
        builder
            .media(Media::Udp)? // must set media, else set_initial_position will give an error of -1
            .mtu_length(1024 * 64)?
            .set_initial_position(127424949617280, 1182294755, 65536)?;
        let uri = builder.build()?.to_string_lossy().into_owned();
        assert_eq!(
            "aeron:udp?term-id=-1168322114|term-length=65536|mtu=65536|init-term-id=1182294755|term-offset=33408",
            uri
        );

        builder.init_new()?;
        let uri = builder
            .media(Media::Udp)?
            .control_mode(ControlMode::Dynamic)?
            .reliable(false)?
            .ttl(2)?
            .endpoint("localhost:1235")?
            .control("localhost:1234")?
            .build()?
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            "aeron:udp?ttl=2|control-mode=dynamic|endpoint=localhost:1235|control=localhost:1234|reliable=false",
            uri
        );

        let uri = AeronUriStringBuilder::from_str("aeron:udp?endpoint=localhost:8010")?
            .ttl(5)?
            .build()?
            .to_string_lossy()
            .into_owned();

        assert_eq!("aeron:udp?ttl=5|endpoint=localhost:8010", uri);

        let uri = uri
            .parse::<AeronUriStringBuilder>()?
            .ttl(6)?
            .build()?
            .to_string_lossy()
            .into_owned();

        assert_eq!("aeron:udp?ttl=6|endpoint=localhost:8010", uri);

        Ok(())
    }

    pub const STREAM_ID: i32 = 1033;

    /// A `ReplayMerge` that starts a full recording behind moves to the live stream while the
    /// publisher keeps sending. It must deliver every message once and in order, before the merge
    /// and after it.
    #[test]
    #[serial]
    fn test_simple_replay_merge() -> Result<(), Box<dyn Error>> {
        const BACKLOG: u64 = 10_001;
        const AFTER_MERGE: u64 = 1_000;
        crate::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().expect("failed to kill all java processes");

        let (aeron, context, _driver, _publication_errors, _errors) = start_aeron_archive()?;
        let archive = context.connect(valgrind_timeout(60))?;
        let [control, recording, live] = find_unused_udp_ports(23_300).ok_or("no free UDP ports")?;
        let aeron_dir = aeron.context().get_dir_owned();
        let progress = Progress::default();
        thread::scope(|scope| {
            let _stop = StopOnDrop(&progress);
            let (session_tx, session_rx) = std::sync::mpsc::channel();
            let (total_tx, total_rx) = std::sync::mpsc::channel();
            let progress = &progress;
            scope.spawn(move || {
                let _stop = StopOnDrop(progress);
                let client = Aeron::connect_dir(&aeron_dir).unwrap();
                let channel = format!("aeron:udp?control=localhost:{control}|control-mode=dynamic|term-length=64k");
                let publication = client
                    .add_publication(&channel.into_c_string(), STREAM_ID, valgrind_timeout(30))
                    .unwrap();
                assert_eq!(publication.channel_status(), ChannelStatus::Active);
                let _ = session_tx.send(publication.session_id());
                let publisher = Publisher {
                    publication: &publication,
                    message: numbered,
                    progress,
                };
                publisher.send_to(BACKLOG, u64::MAX);
                publisher.send_through_join(AFTER_MERGE, &total_tx);
            });

            let session_id = session_rx.recv_timeout(valgrind_timeout(60))?;
            archive.start_recording(
                &format!(
                    "aeron:udp?endpoint=localhost:{recording}|control=localhost:{control}|session-id={session_id}"
                )
                .into_c_string(),
                STREAM_ID,
                SourceLocation::Remote,
                AutoStop::Enabled,
            )?;
            let recording_id = recording_of(&aeron, &archive, session_id)?;
            wait_recorded(&archive, recording_id, BACKLOG as i64 * 64);

            let channel = format!("aeron:udp?control-mode=manual|session-id={session_id}").into_c_string();
            let mut subscription = aeron.add_subscription(&channel, STREAM_ID, valgrind_timeout(30))?;
            let replay_merge = AeronArchiveReplayMerge::new(
                &mut subscription,
                archive.clone(),
                &format!("aeron:udp?session-id={session_id}").into_c_string(),
                c"aeron:udp?endpoint=localhost:0",
                &format!("aeron:udp?endpoint=localhost:{live}|control=localhost:{control}").into_c_string(),
                recording_id,
                0,
                Duration::from_secs(60),
            )?;
            let mut messages = InOrder::starting_at(0, numbered);
            let received_at_merge = receive_through_join(progress, &total_rx, &mut messages, |messages| {
                let fragments = replay_merge
                    .poll_fragments(|message, _| messages.take(message), 100)
                    .unwrap();
                assert!(!replay_merge.has_failed());
                if fragments == 0 {
                    Aeron::with_errmsg(|message| {
                        if !message.is_empty() && message != "no error" {
                            panic!("{message}");
                        }
                    });
                }
                replay_merge.is_merged()
            });
            assert!(replay_merge.is_live_added());
            assert!(replay_merge.image().is_some_and(|image| image.position() > 0));
            assert!(received_at_merge > 10_000, "merged before the end of the backlog");
            Ok(())
        })
    }

    #[test]
    #[serial]
    fn a_refused_replay_merge_gives_the_archive_error_code() -> Result<(), Box<dyn std::error::Error>> {
        let (aeron, context, _process, _publication_errors, _errors) = start_aeron_archive()?;
        let archive = context.connect(valgrind_timeout(60))?;
        let [live] = find_unused_udp_ports(23_400).ok_or("no free UDP port")?;
        let live = format!("aeron:udp?endpoint=localhost:{live}").into_c_string();
        for with_fragments in [false, true] {
            let channel = c"aeron:udp?control-mode=manual|session-id=5";
            let mut subscription = aeron.add_subscription(channel, STREAM_ID, valgrind_timeout(30))?;
            let merge = AeronArchiveReplayMerge::new(
                &mut subscription,
                archive.clone(),
                c"aeron:udp?session-id=5",
                c"aeron:udp?endpoint=localhost:0",
                &live,
                4242, // no such recording
                0,
                valgrind_timeout(60),
            )?;
            let error = wait_for("the refusal", || {
                if with_fragments {
                    merge.poll_fragments(|_, _| {}, 10).err()
                } else {
                    merge.do_work().err()
                }
            });
            let code = error.native_code().map(AeronArchiveErrorCode::from_native_code);
            assert_eq!(code, Some(AeronArchiveErrorCode::UnknownRecording), "{error}");
        }
        Ok(())
    }

    #[test]
    fn version_check() {
        crate::assert_bundled_aeron_version();
    }

    use std::thread;

    fn start_aeron_archive() -> Result<
        (
            Aeron,
            AeronArchiveContext,
            EmbeddedArchiveMediaDriverProcess,
            SharedHandler<AeronPublicationErrorFrameHandlerLogger>,
            SharedHandler<ErrorCount>,
        ),
        Box<dyn Error>,
    > {
        start_aeron_archive_with(&[])
    }

    fn start_aeron_archive_with(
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
        start_archive("archive", 8000, properties)
    }

    /// Deep-graph close: closing a *clone* of the archive client defers the C close.
    /// The original stays usable (control session intact, error polling clean).
    #[test]
    #[serial]
    pub fn archive_clone_close_defers_and_original_remains_usable() -> Result<(), Box<dyn error::Error>> {
        crate::test_logger::init(log::LevelFilter::Info);
        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().expect("failed to kill all java processes");

        let (aeron, archive_context, media_driver, pub_error_frame_handler, error_handler) = start_aeron_archive()?;

        let test_result: Result<(), Box<dyn error::Error>> = (|| {
            let archive = archive_context
                .async_connect()?
                .poll_blocking(Duration::from_secs(30))
                .expect("failed to connect to aeron archive media driver");

            let session_id = archive.control_session_id();
            let clone = archive.clone();
            assert!(clone.close().is_ok());

            // original remains usable after the clone's close
            assert_eq!(session_id, archive.control_session_id());
            assert!(archive.poll_for_error()?.is_none());
            let subscription_id =
                archive.start_recording(AERON_IPC_STREAM, 42, SourceLocation::Local, AutoStop::Enabled)?;
            assert!(subscription_id.get() >= 0);
            archive.stop_recording_subscription(subscription_id)?;

            assert!(archive.close().is_ok());
            Ok(())
        })();

        drop(aeron);
        drop(archive_context);
        drop(media_driver);
        drop(pub_error_frame_handler);
        drop(error_handler);
        test_result
    }

    /// A listener may hold thread-local state: its callbacks run on the polling thread.
    #[test]
    fn persistent_subscription_listener_may_hold_rc_state() -> Result<(), AeronCError> {
        struct Joins(std::rc::Rc<Cell<u32>>);
        impl PersistentSubscriptionListener for Joins {
            fn on_live_joined(&self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let joins = std::rc::Rc::new(Cell::new(0));
        let _ = PersistentSubscriptionBuilder::new()?.listener(Joins(std::rc::Rc::clone(&joins)));
        assert_eq!(
            std::rc::Rc::strong_count(&joins),
            1,
            "the unbuilt builder drops its listener"
        );
        Ok(())
    }

    /// `do_work` runs an agent-invoker client's conductor and hands the archive's recording
    /// signals to the context's consumer, and needs nothing from a client with its own
    /// conductor thread.
    #[test]
    #[serial]
    pub fn do_work_drives_the_client_conductor_and_recording_signals() -> Result<(), Box<dyn error::Error>> {
        use std::sync::atomic::AtomicUsize;

        crate::test_logger::init(log::LevelFilter::Info);
        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().expect("failed to kill all java processes");
        let (aeron, archive_context, media_driver, pub_error_frame_handler, error_handler) = start_aeron_archive()?;

        let test_result: Result<(), Box<dyn error::Error>> = (|| {
            let threaded = archive_context
                .async_connect()?
                .poll_blocking(Duration::from_secs(30))
                .expect("failed to connect to aeron archive media driver");
            threaded.do_work()?;

            let client_context = AeronContext::new()?;
            client_context.set_dir(&aeron.context().get_dir_owned().into_c_string())?;
            // SAFETY: this thread makes all client and archive calls and drops their resources.
            unsafe { client_context.set_use_conductor_agent_invoker(true)? };
            let client = Aeron::new(&client_context)?;
            client.start()?;
            let signals = Arc::new(AtomicUsize::new(0));
            let counted = Arc::clone(&signals);
            let context = AeronArchiveContext::new()?;
            context.set_aeron(&client)?;
            context
                .set_control_request_channel(&archive_context.get_control_request_channel_owned().into_c_string())?;
            context
                .set_control_response_channel(&archive_context.get_control_response_channel_owned().into_c_string())?;
            context.set_recording_signal_consumer(Some(move |_signal: &AeronArchiveRecordingSignal| {
                counted.fetch_add(1, Ordering::SeqCst);
            }))?;
            // the blocking connect drives the client's conductor itself
            let archive = context.async_connect()?.poll_blocking(Duration::from_secs(30))?;
            archive.start_recording(AERON_IPC_STREAM, 7401, SourceLocation::Local, AutoStop::Enabled)?;

            // nothing else runs this client's conductor, so the publication arrives through do_work
            let adding = client.async_add_exclusive_publication(AERON_IPC_STREAM, 7401)?;
            let start = Instant::now();
            let publication = loop {
                archive.do_work()?;
                if let Some(publication) = adding.poll()? {
                    break publication;
                }
                assert!(start.elapsed() < valgrind_timeout(60), "the publication never arrived");
                thread::yield_now();
            };
            let start = Instant::now();
            while signals.load(Ordering::SeqCst) == 0 {
                archive.do_work()?;
                let _ = publication.offer(b"do-work");
                assert!(start.elapsed() < valgrind_timeout(60), "no recording signal arrived");
                thread::yield_now();
            }
            Ok(())
        })();

        drop(aeron);
        drop(archive_context);
        drop(media_driver);
        drop(pub_error_frame_handler);
        drop(error_handler);
        test_result
    }

    /// The context's blocking connects drive an agent-invoker client given only through
    /// `set_aeron`, as nothing else runs its conductor.
    #[test]
    #[serial]
    pub fn context_connect_drives_an_agent_invoker_client() -> Result<(), Box<dyn error::Error>> {
        crate::test_logger::init(log::LevelFilter::Info);
        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().expect("failed to kill all java processes");
        let (aeron, archive_context, media_driver, pub_error_frame_handler, error_handler) = start_aeron_archive()?;

        let test_result: Result<(), Box<dyn error::Error>> = (|| {
            let client_context = AeronContext::new()?;
            client_context.set_dir(&aeron.context().get_dir_owned().into_c_string())?;
            // SAFETY: this thread makes all client and archive calls and drops their resources.
            unsafe { client_context.set_use_conductor_agent_invoker(true)? };
            let client = Aeron::new(&client_context)?;
            client.start()?;
            let context = AeronArchiveContext::new()?;
            context.set_aeron(&client)?;
            context
                .set_control_request_channel(&archive_context.get_control_request_channel_owned().into_c_string())?;
            context
                .set_control_response_channel(&archive_context.get_control_response_channel_owned().into_c_string())?;

            let connected = context.connect(Duration::from_secs(10))?;
            let polled = context.async_connect()?.poll_blocking(Duration::from_secs(10))?;
            drop(polled);
            drop(connected);
            Ok(())
        })();

        drop(aeron);
        drop(archive_context);
        drop(media_driver);
        drop(pub_error_frame_handler);
        drop(error_handler);
        test_result
    }

    /// A connect on a reused context drives the client that the context has when the connect
    /// starts: not an earlier one, as after a driver restart, and not one set while it waits.
    /// Only a connect through the right one ends, because nothing else drives an invoker client.
    #[test]
    #[serial]
    fn a_reused_context_connects_through_its_new_agent_invoker_client() -> Result<(), Box<dyn Error>> {
        let (aeron, archive_context, _driver, _publication_errors, _errors) = start_aeron_archive()?;
        let invoker_client = || -> Result<Aeron, AeronCError> {
            let context = AeronContext::new()?;
            context.set_dir(&aeron.context().get_dir_owned().into_c_string())?;
            // SAFETY: this thread makes all client and archive calls and drops their resources.
            unsafe { context.set_use_conductor_agent_invoker(true)? };
            let client = Aeron::new(&context)?;
            client.start()?;
            Ok(client)
        };
        let context = AeronArchiveContext::new()?;
        context.set_control_request_channel(&archive_context.get_control_request_channel_owned().into_c_string())?;
        context.set_control_response_channel(&archive_context.get_control_response_channel_owned().into_c_string())?;
        // A client with its own conductor thread comes first
        context.set_aeron(&aeron)?;
        for _ in 0..2 {
            context.set_aeron(&invoker_client()?)?;
            let archive = context.async_connect()?.poll_blocking(valgrind_timeout(10))?;
            assert_eq!(archive.aeron().get_inner(), context.get_aeron().unwrap().get_inner());
        }
        let client = invoker_client()?;
        context.set_aeron(&client)?;
        let connect = context.async_connect()?;
        context.set_aeron(&aeron)?;
        let archive = connect.poll_blocking(valgrind_timeout(10))?;
        assert_eq!(archive.aeron().get_inner(), client.get_inner());
        Ok(())
    }

    #[test]
    #[serial]
    fn recording_counters_isolate_two_live_archives_on_one_driver() -> Result<(), Box<dyn Error>> {
        let (aeron, context, driver, _publication_errors, _errors) = start_aeron_archive()?;
        let first = context.connect(valgrind_timeout(30))?;
        let [request, events] = find_unused_udp_ports(18000).ok_or("no free UDP ports")?;
        let second_process = driver.start_on_existing_driver(
            SCRATCH,
            [
                &format!("aeron:udp?endpoint=localhost:{request}"),
                "aeron:udp?endpoint=localhost:0",
                &format!("aeron:udp?endpoint=localhost:{events}"),
            ],
            first.get_archive_id() + 1,
        )?;
        // Both clients and both Archives use the very same driver's counter buffers.
        let second = second_process.archive_context(&aeron)?.connect(valgrind_timeout(30))?;
        assert_ne!(first.get_archive_id(), second.get_archive_id());
        let channel = c"aeron:ipc?term-length=64k";
        let first_registration = first.start_recording(channel, 1541, SourceLocation::Local, AutoStop::Enabled)?;
        let second_registration = second.start_recording(channel, 1541, SourceLocation::Local, AutoStop::Enabled)?;
        let publication = aeron.add_exclusive_publication(channel, 1541, valgrind_timeout(60))?;
        let session_id = publication.get_constants()?.session_id();
        let reader = aeron.counters_reader();
        let first_counter = testing::find_counter_id_by_session_blocking(
            &reader,
            session_id,
            Some(first.get_archive_id()),
            valgrind_timeout(60),
        )?;
        let second_counter = testing::find_counter_id_by_session_blocking(
            &reader,
            session_id,
            Some(second.get_archive_id()),
            valgrind_timeout(60),
        )?;
        assert_ne!(first_counter, second_counter);
        let recording_id = RecordingPos::get_recording_id(&reader, first_counter)?;
        assert_eq!(RecordingPos::get_recording_id(&reader, second_counter)?, recording_id);
        for (archive, counter) in [(&first, first_counter), (&second, second_counter)] {
            assert_eq!(
                RecordingPos::find_counter_id_by_recording_id(&reader, recording_id, Some(archive.get_archive_id())),
                Some(counter)
            );
            assert!(RecordingPos::is_active(&reader, counter, recording_id)?);
        }
        assert_eq!(
            RecordingPos::find_counter_id_by_session(&reader, session_id, Some(i64::MAX)),
            None
        );

        let deadline = Instant::now() + valgrind_timeout(60);
        loop {
            match publication.offer(b"shared-session") {
                Ok(_) => break,
                Err(e) if e.is_retryable() => (),
                Err(e) => return Err(e.into()),
            }
            assert!(Instant::now() < deadline, "recording publication did not connect");
            sleep(Duration::from_millis(1));
        }
        let position = publication.position();
        while reader.get_counter_value(first_counter)? < position
            || reader.get_counter_value(second_counter)? < position
        {
            assert!(Instant::now() < deadline, "both Archives must record the same message");
            sleep(Duration::from_millis(1));
        }
        first.stop_recording_subscription(first_registration)?;
        // Stopping the first Archive must leave the second Archive's lookup and recording intact.
        assert_eq!(
            RecordingPos::find_counter_id_by_session(&reader, session_id, Some(second.get_archive_id())),
            Some(second_counter)
        );
        assert!(RecordingPos::is_active(&reader, second_counter, recording_id)?);
        publication.offer(b"second Archive still records")?;
        let deadline = Instant::now() + valgrind_timeout(60);
        while reader.get_counter_value(second_counter)? < publication.position() {
            assert!(Instant::now() < deadline, "second Archive stopped with the first");
            sleep(Duration::from_millis(1));
        }
        second.stop_recording_subscription(second_registration)?;
        drop(second);
        drop(second_process);
        assert!(std::path::Path::new(driver.aeron_dir()).join("cnc.dat").exists());
        first.get_max_recorded_position(recording_id)?;
        Ok(())
    }

    /// An Archive on another Archive's driver, so that it can restart while the driver keeps
    /// running. The driver drops a dead client after 2 s. Returns the client, the driver's
    /// process and the Archive.
    #[allow(clippy::type_complexity)]
    fn start_restartable_archive() -> Result<
        (
            Aeron,
            EmbeddedArchiveMediaDriverProcess,
            EmbeddedArchiveMediaDriverProcess,
        ),
        Box<dyn Error>,
    > {
        let client_timeout = format!("-Daeron.client.liveness.timeout={}", valgrind_timeout(2).as_nanos());
        let (aeron, _context, driver, _publication_errors, _errors) = start_aeron_archive_with(&[client_timeout])?;
        let request = find_unused_udp_port(18_000).ok_or("no request port")?;
        let events = find_unused_udp_port(request + 1).ok_or("no events port")?;
        let archive = driver.start_on_existing_driver(
            SCRATCH,
            [
                &format!("aeron:udp?endpoint=localhost:{request}"),
                "aeron:udp?endpoint=localhost:0",
                &format!("aeron:udp?endpoint=localhost:{events}"),
            ],
            1_560,
        )?;
        Ok((aeron, driver, archive))
    }

    /// An Archive that has died answers no request, and its message timeout is 60 s here
    #[test]
    #[serial]
    fn waiting_for_a_recording_ends_on_time_without_an_answer() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        let (aeron, _driver, process) = start_restartable_archive()?;
        let archive = process.archive_context(&aeron)?.connect(valgrind_timeout(60))?;
        drop(process);
        let timeout = Duration::from_millis(300);
        for by_id in [false, true] {
            let start = Instant::now();
            let result = if by_id {
                testing::wait_for_recording_id(&archive, 0, timeout)
            } else {
                testing::wait_for_recording(&archive, 1, 1, timeout)
            };
            let elapsed = start.elapsed();
            assert!(result.is_err());
            assert!(
                elapsed < timeout + valgrind_timeout(1) / 2,
                "by_id {by_id}: {elapsed:?}: {result:?}"
            );
        }
        assert_eq!(
            archive.get_archive_context().get_message_timeout(),
            valgrind_timeout(60),
            "the message timeout must be as before"
        );
        Ok(())
    }

    /// A recording that starts just when the time is up must not be blamed on the media driver
    #[test]
    #[serial]
    fn a_recording_that_starts_too_late_is_not_on_a_wrong_driver() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        let (aeron, context, _driver, _publication_errors, _errors) = start_aeron_archive()?;
        let archive = context.connect(valgrind_timeout(30))?;
        let channel = c"aeron:ipc?session-id=17|term-length=64k";
        for round in 0..100 {
            let stream_id = 1600 + round;
            archive.start_recording(channel, stream_id, SourceLocation::Local, AutoStop::Enabled)?;
            // The publication appears while the wait runs
            let publication = aeron.async_add_exclusive_publication(channel, stream_id)?;
            let timeout = Duration::from_micros(round as u64 * 200);
            if let Err(error) = testing::wait_for_recording(&archive, stream_id, 17, timeout) {
                assert!(!error.to_string().contains("media driver"), "round {round}: {error}");
            }
            publication.poll_blocking(valgrind_timeout(30))?;
        }
        Ok(())
    }

    /// An Archive takes its ID from its own driver, so Archives on two hosts often have the same one
    #[test]
    #[serial]
    fn waiting_for_a_recording_ignores_another_archive_with_the_same_id() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        let id = ["-Daeron.archive.id=7".to_string()];
        let (aeron, context, _driver, _publication_errors, _errors) = start_aeron_archive_with(&id)?;
        let (other_aeron, other_context, _other_driver, _other_publication_errors, _other_errors) =
            start_aeron_archive_with(&id)?;
        let local = context.connect(valgrind_timeout(30))?;
        // The Archive of the other driver, over UDP from a client of this one
        let remote_context = AeronArchiveContext::new()?;
        remote_context.set_aeron(&aeron)?;
        remote_context
            .set_control_request_channel(&other_context.get_control_request_channel_owned().into_c_string())?;
        remote_context.set_control_response_channel(c"aeron:udp?endpoint=localhost:0")?;
        let remote = remote_context.connect(valgrind_timeout(30))?;
        assert_eq!(local.get_archive_id(), remote.get_archive_id());

        let channel = c"aeron:ipc?session-id=17|term-length=64k";
        local.start_recording(channel, 1650, SourceLocation::Local, AutoStop::Enabled)?;
        remote.start_recording(channel, 1650, SourceLocation::Local, AutoStop::Enabled)?;
        let _publications = [&aeron, &other_aeron].map(|client| {
            client
                .add_exclusive_publication(channel, 1650, valgrind_timeout(30))
                .unwrap()
        });
        let recording = testing::wait_for_recording(&local, 1650, 17, valgrind_timeout(30))?;

        let timeout = Duration::from_millis(500);
        for result in [
            testing::wait_for_recording(&remote, 1650, 17, timeout),
            testing::wait_for_recording_id(&remote, recording.recording_id(), timeout),
        ] {
            let error = result.expect_err("this is the progress of the local Archive");
            assert!(
                error.to_string().contains("not on this client's media driver"),
                "{error}"
            );
        }
        Ok(())
    }

    /// An Archive is killed halfway through a replay and restarted on its recordings. The
    /// persistent subscription must reconnect and carry on from the next message.
    ///
    /// Takes longer than 5 s because it starts Java three times and the driver waits 2 s before
    /// it drops the killed Archive.
    #[test]
    #[serial]
    fn a_replay_resumes_after_the_archive_restarts() -> Result<(), Box<dyn Error>> {
        const TOTAL: u64 = 20_000;
        crate::skip_unless_java!();
        let (aeron, _driver, mut process) = start_restartable_archive()?;
        let archive = process.archive_context(&aeron)?.connect(valgrind_timeout(60))?;
        let live_channel = "aeron:ipc?term-length=64k";
        let channel = live_channel.into_c_string();
        archive.start_recording(&channel, 1561, SourceLocation::Local, AutoStop::Enabled)?;
        let publication = aeron.add_exclusive_publication(&channel, 1561, valgrind_timeout(30))?;
        let recording_id = recording_of(&aeron, &archive, publication.get_constants()?.session_id())?;
        for number in 0..TOTAL {
            publish(&publication, &numbered(number));
        }
        let end = publication.position();
        drop(publication);
        wait_stopped(&archive, recording_id, end);
        drop(archive);

        let context = process.archive_context(&aeron)?;
        context.set_message_timeout(valgrind_timeout(5))?;
        let events = Rc::new(Events::default());
        let ps = PersistentSubscriptionBuilder::new_with_aeron(&context, &aeron)?
            .live_channel(live_channel)?
            .live_stream_id(1561)
            .replay_channel("aeron:udp?endpoint=127.0.0.1:0")?
            .replay_stream_id(1562)
            .start_position(StartPosition::Beginning)
            .recording_id(recording_id)
            .listener(events.clone())
            .build()?;
        let mut messages = InOrder::starting_at(0, numbered);
        wait_for("part of the replay", || {
            poll_in_order(&ps, &mut messages);
            (messages.next >= 5_000).then_some(())
        });

        // The replay window is 32 KiB, so the Archive still has most of the recording to send
        process.kill_and_restart(&aeron)?;
        let resumed_from = messages.next;
        wait_for("the rest of the replay", || {
            poll_in_order(&ps, &mut messages);
            (messages.next == TOTAL).then_some(())
        });
        println!(
            "the restart came after {resumed_from} messages; reported: {:?}",
            events.errors.borrow()
        );
        ps.close()?;
        Ok(())
    }

    /// An Archive is killed while it records and restarted while the publisher keeps sending to a
    /// live subscriber. The subscriber gets every message, everything the Archive confirmed still
    /// replays, and the two recordings' positions show exactly which messages nobody recorded.
    ///
    /// Takes longer than 5 s because it starts Java three times and the driver waits 2 s before
    /// it drops the killed Archive.
    #[test]
    #[serial]
    fn a_recording_survives_an_archive_restart_and_the_hole_is_exact() -> Result<(), Box<dyn Error>> {
        /// Bytes that 2,000 numbered messages take in the log
        const BATCH: i64 = 2_000 * 64;
        crate::skip_unless_java!();
        let (aeron, _driver, mut process) = start_restartable_archive()?;
        let archive = process.archive_context(&aeron)?.connect(valgrind_timeout(60))?;
        let channel = c"aeron:ipc?term-length=64k";
        archive.start_recording(channel, 1571, SourceLocation::Local, AutoStop::Enabled)?;

        let aeron_dir = aeron.context().get_dir_owned();
        let progress = Progress::default();
        let (session_tx, session_rx) = std::sync::mpsc::channel();
        thread::scope(|scope| {
            let stop = StopOnDrop(&progress);
            let publisher = scope.spawn(|| {
                let client = Aeron::connect_dir(&aeron_dir).unwrap();
                let publication = client
                    .add_exclusive_publication(channel, 1571, valgrind_timeout(30))
                    .unwrap();
                // Keeps the stream moving while the Archive is down. Without it the publisher stops,
                // and the new recording starts where the old one ended
                let live = client.add_subscription(channel, 1571, valgrind_timeout(30)).unwrap();
                let mut live_messages = InOrder::starting_at(0, numbered);
                wait_for("the live subscriber", || live.is_connected().then_some(()));
                session_tx
                    .send(publication.get_constants().unwrap().session_id())
                    .unwrap();
                let mut sent = 0;
                while !progress.stop.load(Ordering::Acquire) {
                    if try_publish(&publication, &numbered(sent)) {
                        sent += 1;
                        progress.sent.store(sent, Ordering::Release);
                    }
                    live.poll_fragments(|message, _| live_messages.take(message), 10)
                        .unwrap();
                    // Keeps the recordings short
                    thread::park_timeout(Duration::from_micros(50));
                }
                wait_for("the last live messages", || {
                    live.poll_fragments(|message, _| live_messages.take(message), 100)
                        .unwrap();
                    (live_messages.next == sent).then_some(())
                });
                (sent, publication.position())
            });

            let session_id = session_rx.recv_timeout(valgrind_timeout(60))?;
            let first_id = recording_of(&aeron, &archive, session_id)?;
            wait_recorded(&archive, first_id, BATCH);
            let confirmed = archive.get_max_recorded_position(first_id)?;
            drop(archive);
            process.kill_and_restart(&aeron)?;

            let archive = process.archive_context(&aeron)?.connect(valgrind_timeout(60))?;
            let first_stop = archive
                .get_stop_position(first_id)?
                .ok_or("the first recording is still open")?;
            assert!(
                first_stop >= confirmed,
                "lost {} confirmed bytes",
                confirmed - first_stop
            );
            // Record again only once there is a hole to find
            wait_for("messages that nobody records", || {
                (progress.sent.load(Ordering::Acquire) as i64 * 64 > first_stop + BATCH).then_some(())
            });
            archive.start_recording(channel, 1571, SourceLocation::Local, AutoStop::Enabled)?;
            let second_id = recording_of(&aeron, &archive, session_id)?;
            assert_ne!(second_id, first_id);
            let second_start = archive.get_start_position(second_id)?;
            wait_recorded(&archive, second_id, second_start + BATCH);
            drop(stop);
            let (sent, end) = publisher.join().map_err(|_| "the publisher failed")?;
            wait_stopped(&archive, second_id, end);

            let mut first = InOrder::starting_at(0, numbered);
            for message in replay_all(&aeron, &archive, first_id, first_stop, 1572)? {
                first.take(&message);
            }
            assert_eq!(first.next as i64 * 64, first_stop);

            let recorded = replay_all(&aeron, &archive, second_id, end, 1573)?;
            let resumed_at = recorded.first().and_then(|message| message.first_chunk());
            let resumed_at = u64::from_le_bytes(*resumed_at.ok_or("the second recording is empty")?);
            let mut second = InOrder::starting_at(resumed_at, numbered);
            for message in recorded {
                second.take(&message);
            }
            assert_eq!(second.next, sent);
            assert_eq!(resumed_at as i64 * 64, second_start);

            assert!(resumed_at > first.next, "every message was recorded");
            println!("{} of {sent} messages went unrecorded", resumed_at - first.next);
            Ok(())
        })
    }

    #[test]
    #[serial]
    fn an_archive_low_on_disk_refuses_new_recordings() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        // More free space than any disk has, so the Archive always counts itself as low
        let threshold = format!("-Daeron.archive.low.storage.space.threshold={}", i64::MAX);
        let (_aeron, context, _driver, _publication_errors, _errors) = start_aeron_archive_with(&[threshold])?;
        let archive = context.connect(valgrind_timeout(30))?;
        let error = archive
            .start_recording(
                c"aeron:ipc?term-length=64k",
                1581,
                SourceLocation::Local,
                AutoStop::Enabled,
            )
            .unwrap_err();
        assert_eq!(error.code, AeronArchiveErrorCode::StorageSpace, "{error}");
        assert!(error.code.is_resource_exhausted());
        // The control session still answers
        assert_eq!(archive.list_recordings_fn(0, 10, |_| ())?, 0);
        Ok(())
    }

    // Ported from the empty-recording replay cases in aeron_archive_test.cpp.
    fn with_empty_recording(
        check: impl FnOnce(
            &AeronArchive,
            &Aeron,
            &AeronPublication,
            i64,
            RecordingSubscriptionId,
        ) -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        with_empty_recording_on(&[], check)
    }

    fn with_empty_recording_on(
        properties: &[String],
        check: impl FnOnce(
            &AeronArchive,
            &Aeron,
            &AeronPublication,
            i64,
            RecordingSubscriptionId,
        ) -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        let (aeron, context, _driver, _publication_errors, _errors) = start_aeron_archive_with(properties)?;
        let archive = context.connect(valgrind_timeout(30))?;
        let channel = c"aeron:ipc?term-length=64k";
        let registration = archive.start_recording(channel, 1552, SourceLocation::Local, AutoStop::Enabled)?;
        let publication = aeron.add_publication(channel, 1552, valgrind_timeout(60))?;
        let reader = aeron.counters_reader();
        let counter = testing::find_counter_id_by_session_blocking(
            &reader,
            publication.session_id(),
            Some(archive.get_archive_id()),
            valgrind_timeout(60),
        )?;
        let recording_id = RecordingPos::get_recording_id(&reader, counter)?;
        assert_eq!(reader.get_counter_value(counter)?, 0);
        check(&archive, &aeron, &publication, recording_id, registration)
    }

    fn empty_recording_replay_is_rejected(stopped: bool) -> Result<(), Box<dyn Error>> {
        with_empty_recording(|archive, _, _, recording_id, registration| {
            if stopped {
                archive.stop_recording_subscription(registration)?;
                let deadline = Instant::now() + valgrind_timeout(60);
                while archive.get_stop_position(recording_id)? != Some(0) {
                    assert!(Instant::now() < deadline, "empty recording did not stop");
                    sleep(Duration::from_millis(1));
                }
            }
            let params = AeronArchiveReplayParams::builder().build()?;
            let error = archive
                .start_replay(recording_id, c"aeron:ipc?term-length=64k", 1553, &params)
                .unwrap_err();
            assert_eq!(error.code, AeronArchiveErrorCode::EmptyRecording, "{error}");
            assert_eq!(archive.get_start_position(recording_id)?, 0);
            if !stopped {
                archive.stop_recording_subscription(registration)?;
            }
            Ok(())
        })
    }

    #[test]
    #[serial]
    fn replay_all_and_stop_rejects_an_empty_stopped_recording() -> Result<(), Box<dyn Error>> {
        empty_recording_replay_is_rejected(true)
    }

    #[test]
    #[serial]
    fn replay_all_and_stop_rejects_an_empty_live_recording() -> Result<(), Box<dyn Error>> {
        empty_recording_replay_is_rejected(false)
    }

    #[test]
    #[serial]
    fn replay_all_and_follow_waits_for_the_first_recorded_message() -> Result<(), Box<dyn Error>> {
        with_empty_recording(|archive, aeron, publication, recording_id, registration| {
            let params = AeronArchiveReplayParams::builder()
                .limit(ReplayLimit::FollowLive)
                .build()?;
            let replay = archive.start_replay(recording_id, c"aeron:ipc?term-length=64k", 1553, &params)?;
            let channel = format!("aeron:ipc?session-id={}", replay.image_session_id()).into_c_string();
            let subscription = aeron.add_subscription(&channel, 1553, valgrind_timeout(60))?;
            let deadline = Instant::now() + valgrind_timeout(60);
            while !subscription.is_connected() {
                assert!(Instant::now() < deadline, "live replay did not connect");
                sleep(Duration::from_millis(1));
            }
            let image = subscription.image_at_index(0).ok_or("live replay image is missing")?;
            assert!(!image.is_end_of_stream());
            assert_eq!(
                subscription.poll_fragments(|_, _| panic!("empty recording produced a fragment"), 10)?,
                0
            );
            let payload = b"first message after replay starts";
            loop {
                match publication.offer(payload) {
                    Ok(_) => break,
                    Err(e) if e.is_retryable() => (),
                    Err(e) => return Err(e.into()),
                }
                assert!(Instant::now() < deadline, "recording publication did not connect");
                sleep(Duration::from_millis(1));
            }
            let mut received = None;
            while received.is_none() {
                subscription.poll_fragments(|buffer, _| received = Some(buffer.to_vec()), 10)?;
                assert!(
                    Instant::now() < deadline,
                    "live replay did not deliver its first message"
                );
                sleep(Duration::from_millis(1));
            }
            assert_eq!(received.as_deref(), Some(payload.as_slice()));
            // `default()` replays from the start, so it gets the message that is already recorded
            let params = AeronArchiveReplayParams::default();
            let default_replay = archive.start_replay(recording_id, c"aeron:ipc?term-length=64k", 1554, &params)?;
            let channel = format!("aeron:ipc?session-id={}", default_replay.image_session_id()).into_c_string();
            let subscription = aeron.add_subscription(&channel, 1554, valgrind_timeout(60))?;
            let mut replayed = None;
            while replayed.is_none() {
                subscription.poll_fragments(|buffer, _| replayed = Some(buffer.to_vec()), 10)?;
                assert!(
                    Instant::now() < deadline,
                    "replay with default params delivered nothing"
                );
                sleep(Duration::from_millis(1));
            }
            assert_eq!(replayed.as_deref(), Some(payload.as_slice()));
            archive.stop_replay(default_replay)?;
            archive.stop_replay(replay)?;
            archive.stop_recording_subscription(registration)?;
            Ok(())
        })
    }

    #[test]
    #[serial]
    fn truncating_a_recording_stops_its_active_replay() -> Result<(), Box<dyn Error>> {
        // The Archive ends a replay nobody subscribes to after its connect timeout (5 s by
        // default), which would hide a replay the truncation failed to stop
        let connect_timeout = format!("-Daeron.archive.connect.timeout={}", valgrind_timeout(120).as_nanos());
        with_empty_recording_on(
            &[connect_timeout],
            |archive, aeron, publication, recording_id, registration| {
                let deadline = Instant::now() + valgrind_timeout(60);
                loop {
                    match publication.offer(b"recording to truncate") {
                        Ok(_) => break,
                        Err(e) if e.is_retryable() => (),
                        Err(e) => return Err(e.into()),
                    }
                    assert!(Instant::now() < deadline, "recording publication did not connect");
                    sleep(Duration::from_millis(1));
                }
                let reader = aeron.counters_reader();
                let counter = RecordingPos::find_counter_id_by_recording_id(
                    &reader,
                    recording_id,
                    Some(archive.get_archive_id()),
                )
                .ok_or("no recording counter")?;
                while reader.get_counter_value(counter)? < publication.position() {
                    assert!(Instant::now() < deadline, "Archive did not record the message");
                    sleep(Duration::from_millis(1));
                }
                archive.stop_recording_subscription(registration)?;
                while archive.get_stop_position(recording_id)? != Some(publication.position()) {
                    assert!(Instant::now() < deadline, "recording did not stop");
                    sleep(Duration::from_millis(1));
                }
                let params = AeronArchiveReplayParams::builder()
                    .position(0)
                    .limit(ReplayLimit::FollowLive)
                    .build()?;
                archive.start_replay(recording_id, c"aeron:ipc?term-length=64k", 1553, &params)?;
                // With no replay subscriber, the replay stays active until the truncation.
                let mut replay_count = None;
                reader.foreach_typed_counter_fn(|_, id, counter_type, key, _| {
                    if counter_type == AeronCounterTypeId::ArchiveReplaySessionCount
                        && key[..8] == archive.get_archive_id().to_ne_bytes()
                    {
                        replay_count = Some(id);
                    }
                });
                let replay_count = replay_count.ok_or("Archive replay session counter is missing")?;
                while reader.get_counter_value(replay_count)? != 1 {
                    assert!(Instant::now() < deadline, "replay did not start");
                    sleep(Duration::from_millis(1));
                }
                archive.truncate_recording(recording_id, 0)?;
                assert_eq!(archive.get_stop_position(recording_id)?, Some(0));
                while reader.get_counter_value(replay_count)? != 0 {
                    assert!(Instant::now() < deadline, "truncation left a replay running");
                    sleep(Duration::from_millis(1));
                }
                Ok(())
            },
        )
    }

    fn replay_with_agent_invoker(response_channel: bool) -> Result<(), Box<dyn Error>> {
        use std::sync::atomic::AtomicI64;

        let (threaded, threaded_context, driver, _publication_errors, _errors) = start_aeron_archive()?;
        let archive = threaded_context.connect(valgrind_timeout(30))?;
        let channel = c"aeron:ipc?term-length=64k";
        let recording = archive.start_recording(channel, 1542, SourceLocation::Local, AutoStop::Enabled)?;
        let publication = threaded.add_exclusive_publication(channel, 1542, valgrind_timeout(60))?;
        let expected = [b"first replay message".as_slice(), b"second replay message".as_slice()];
        let deadline = Instant::now() + valgrind_timeout(60);
        for message in expected {
            loop {
                match publication.offer(message) {
                    Ok(_) => break,
                    Err(e) if e.is_retryable() => (),
                    Err(e) => return Err(e.into()),
                }
                assert!(Instant::now() < deadline, "recording publication did not connect");
                sleep(Duration::from_millis(1));
            }
        }
        let reader = threaded.counters_reader();
        let counter = testing::find_counter_id_by_session_blocking(
            &reader,
            publication.get_constants()?.session_id(),
            Some(archive.get_archive_id()),
            valgrind_timeout(60),
        )?;
        let recording_id = RecordingPos::get_recording_id(&reader, counter)?;
        let position = publication.position();
        while reader.get_counter_value(counter)? < position {
            assert!(Instant::now() < deadline, "Archive did not catch up");
            sleep(Duration::from_millis(1));
        }
        archive.stop_recording_subscription(recording)?;

        let client_context = AeronContext::new()?;
        client_context.set_dir(&driver.aeron_dir().into_c_string())?;
        // SAFETY: this thread drives the client throughout replay and drops all its resources.
        unsafe { client_context.set_use_conductor_agent_invoker(true)? };
        let client = Aeron::new(&client_context)?;
        client.start()?;
        let context = driver.archive_context(&client)?;
        let replay_deadline = Arc::new(AtomicI64::new(i64::MAX));
        let stalled = Arc::new(AtomicBool::new(false));
        let idle_deadline = replay_deadline.clone();
        let idle_stalled = stalled.clone();
        let idle_client = client.clone();
        // Rescues a stalled C wait after the deadline so the test fails below instead of hanging
        context.set_idle_strategy(Some(move |_work_count: i32| {
            sleep(Duration::from_millis(1));
            if Aeron::nano_clock() > idle_deadline.load(Ordering::SeqCst) {
                idle_stalled.store(true, Ordering::SeqCst);
                let _ = idle_client.main_do_work();
            }
        }))?;
        let invoker_archive = context.connect(valgrind_timeout(30))?;
        let params = AeronArchiveReplayParams::builder()
            .position(0)
            .limit(ReplayLimit::Bytes(position))
            .build()?;
        let replay_channel = if response_channel {
            let port = find_unused_udp_port(18100).ok_or("no replay control port")?;
            format!("aeron:udp?control-mode=response|control=127.0.0.1:{port}|term-length=64k").into_c_string()
        } else {
            channel.to_owned()
        };

        // This C API creates the subscription and waits internally. No external
        // do_work loop can help it: each replay wait must invoke the client itself.
        // The generated Rust API exposes start_replay, so exercise replay via bindings.
        let mut raw_subscription = std::ptr::null_mut();
        replay_deadline.store(
            Aeron::nano_clock() + valgrind_timeout(60).as_nanos() as i64,
            Ordering::SeqCst,
        );
        let result = unsafe {
            aeron_archive_replay(
                &mut raw_subscription,
                invoker_archive.get_inner(),
                recording_id,
                replay_channel.as_ptr(),
                1543,
                params.get_inner(),
            )
        };
        Aeron::with_errmsg(|message| assert_eq!(result, 0, "{}", message));
        assert!(!raw_subscription.is_null());
        // Keep the client alive until this subscription has been closed, including
        // assertion-failure paths; the borrowed Rust view never owns the C pointer.
        struct ReplaySubscription(AeronSubscriptionRef);
        impl Drop for ReplaySubscription {
            fn drop(&mut self) {
                unsafe { aeron_subscription_close(self.0.get_inner(), None, std::ptr::null_mut()) };
            }
        }
        // SAFETY: the replay subscription stays alive for the scope of this test.
        let subscription = ReplaySubscription(unsafe { AeronSubscription::from_ptr(raw_subscription) });
        assert!(
            !stalled.load(Ordering::SeqCst),
            "replay did not drive its invoker client"
        );
        replay_deadline.store(i64::MAX, Ordering::SeqCst);
        let mut received = Vec::new();
        let deadline = Instant::now() + valgrind_timeout(60);
        while received.len() < expected.len() {
            invoker_archive.do_work()?;
            subscription
                .0
                .poll_fragments(|buffer, _| received.push(buffer.to_vec()), 10)?;
            assert!(Instant::now() < deadline, "invoker replay did not deliver all messages");
            sleep(Duration::from_millis(1));
        }
        assert_eq!(received, expected);
        Ok(())
    }

    #[test]
    #[serial]
    fn replay_waits_drive_an_agent_invoker_client() -> Result<(), Box<dyn Error>> {
        replay_with_agent_invoker(false)
    }

    #[test]
    #[serial]
    fn response_replay_waits_drive_an_agent_invoker_client() -> Result<(), Box<dyn Error>> {
        replay_with_agent_invoker(true)
    }

    /// A borrowed context (e.g. from `get_archive_context()`) cannot keep a client alive, so
    /// `set_aeron` on it is refused before C is changed, rather than leaving C a pointer the
    /// caller may free. The owning context still accepts it
    #[test]
    #[serial]
    pub fn set_aeron_on_borrowed_context_is_rejected() -> Result<(), Box<dyn error::Error>> {
        crate::test_logger::init(log::LevelFilter::Info);
        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes()?;
        let (aeron, archive_context, media_driver, pub_error_frame_handler, error_handler) = start_aeron_archive()?;

        let test_result: Result<(), Box<dyn error::Error>> = (|| {
            let other_context = AeronContext::new()?;
            other_context.set_dir(&aeron.context().get_dir_owned().into_c_string())?;
            let other = Aeron::new(&other_context)?;
            other.start()?;

            let owned = AeronArchiveContext::new()?;
            owned.set_aeron(&aeron)?;
            // SAFETY: owned stays alive for all uses of this borrowed test handle.
            let borrowed = unsafe { AeronArchiveContext::from_ptr(owned.get_inner()) };

            let Err(err) = borrowed.set_aeron(&other) else {
                return Err("a borrowed context must refuse set_aeron".into());
            };
            assert!(
                err.message()
                    .is_some_and(|m| m.contains("requires owning heap storage")),
                "{err:?}"
            );
            // C was not changed: the owner still has its own client
            assert_eq!(owned.get_aeron().unwrap().get_inner(), aeron.get_inner());

            // the owner can still change it, and keeps the new client alive
            owned.set_aeron(&other)?;
            drop(other);
            assert!(!owned.get_aeron().unwrap().is_closed());
            Ok(())
        })();

        drop(aeron);
        drop(archive_context);
        drop(media_driver);
        drop(pub_error_frame_handler);
        drop(error_handler);
        test_result
    }

    /// An owned poller lists recordings without blocking
    #[test]
    #[serial]
    pub fn owned_descriptor_poller_lists_recordings_without_blocking() -> Result<(), Box<dyn error::Error>> {
        crate::test_logger::init(log::LevelFilter::Info);
        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes()?;
        let (aeron, archive_context, media_driver, pub_error_frame_handler, error_handler) = start_aeron_archive()?;

        let test_result: Result<(), Box<dyn error::Error>> = (|| {
            const STREAM_ID: i32 = 7411;
            let archive = archive_context
                .async_connect()?
                .poll_blocking(Duration::from_secs(30))?;
            let subscription_id =
                archive.start_recording(AERON_IPC_STREAM, STREAM_ID, SourceLocation::Local, AutoStop::Enabled)?;
            let publication = aeron
                .async_add_exclusive_publication(AERON_IPC_STREAM, STREAM_ID)?
                .poll_blocking(valgrind_timeout(60))?;
            let start = Instant::now();
            while publication.offer(b"listed").is_err() {
                assert!(
                    start.elapsed() < valgrind_timeout(60),
                    "the publication never took a message"
                );
                thread::yield_now();
            }

            let found = Rc::new(Cell::new(-1));
            let seen = Rc::clone(&found);
            let consumer = Handler::new(move |d: &AeronArchiveRecordingDescriptor| {
                if d.stream_id() == STREAM_ID {
                    seen.set(d.recording_id());
                }
            });
            let mut poller = AeronArchiveRecordingDescriptorPoller::new(&archive, 10, &consumer)?;
            // A poll before the first request lists nothing. It can read the recording's start signal
            poller.poll()?;
            assert_eq!(found.get(), -1);
            let proxy = archive.proxy();
            let mut list = || -> Result<i64, AeronCError> {
                found.set(-1);
                let correlation_id = archive.next_correlation_id();
                poller.reset(correlation_id, i32::MAX, &consumer);
                assert!(proxy.list_recordings_for_uri(correlation_id, 0, i32::MAX, c"aeron:ipc", STREAM_ID));
                let start = Instant::now();
                while !poller.is_dispatch_complete() {
                    assert!(start.elapsed() < valgrind_timeout(60), "the listing never completed");
                    poller.poll()?;
                    thread::yield_now();
                }
                Ok(found.get())
            };
            let start = Instant::now();
            let recording_id = loop {
                assert!(start.elapsed() < valgrind_timeout(60), "the recording was never listed");
                match list()? {
                    -1 => continue,
                    recording_id => break recording_id,
                }
            };
            assert_eq!(list()?, recording_id, "the second request is answered too");

            // the poller keeps the archive alive, so it still works after the archive is dropped
            drop(proxy);
            drop(archive);
            let _ = poller.poll()?;
            drop(poller);
            drop(publication);
            let _ = subscription_id;
            Ok(())
        })();

        drop(aeron);
        drop(archive_context);
        drop(media_driver);
        drop(pub_error_frame_handler);
        drop(error_handler);
        test_result
    }

    /// An owned poller lists recording subscriptions without blocking
    #[test]
    #[serial]
    pub fn owned_subscription_descriptor_poller_lists_without_blocking() -> Result<(), Box<dyn error::Error>> {
        crate::test_logger::init(log::LevelFilter::Info);
        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes()?;
        let (aeron, archive_context, media_driver, pub_error_frame_handler, error_handler) = start_aeron_archive()?;

        let test_result: Result<(), Box<dyn error::Error>> = (|| {
            const STREAM_ID: i32 = 7412;
            let archive = archive_context
                .async_connect()?
                .poll_blocking(Duration::from_secs(30))?;
            let subscription_id =
                archive.start_recording(AERON_IPC_STREAM, STREAM_ID, SourceLocation::Local, AutoStop::Enabled)?;

            let found = Rc::new(Cell::new(None));
            let seen = Rc::clone(&found);
            let consumer = Handler::new(move |d: &AeronArchiveRecordingSubscriptionDescriptor| {
                if d.stream_id() == STREAM_ID {
                    seen.set(Some(d.subscription_id()));
                }
            });
            let mut poller = AeronArchiveRecordingSubscriptionDescriptorPoller::new(&archive, 10, &consumer)?;
            poller.poll()?;
            assert_eq!(found.get(), None, "nothing is requested yet");
            let proxy = archive.proxy();
            for (request, stream_filter) in [("first", Some(STREAM_ID)), ("second", None)] {
                found.set(None);
                let correlation_id = archive.next_correlation_id();
                poller.reset(correlation_id, i32::MAX, &consumer);
                assert!(proxy.list_recording_subscriptions(correlation_id, 0, i32::MAX, c"aeron:ipc", stream_filter));
                let start = Instant::now();
                while !poller.is_dispatch_complete() {
                    assert!(start.elapsed() < valgrind_timeout(60), "the listing never completed");
                    poller.poll()?;
                    thread::yield_now();
                }
                assert_eq!(found.get(), Some(subscription_id), "{request} request");
            }
            Ok(())
        })();

        drop(aeron);
        drop(archive_context);
        drop(media_driver);
        drop(pub_error_frame_handler);
        drop(error_handler);
        test_result
    }

    /// The context keeps its client open after the caller drops theirs, and lets go of it when
    /// `set_aeron` replaces it. A connection made with the old client keeps that client.
    #[test]
    #[serial]
    pub fn set_aeron_keeps_the_current_client_and_lets_go_of_the_last_one() -> Result<(), Box<dyn error::Error>> {
        crate::test_logger::init(log::LevelFilter::Info);
        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes()?;
        let (aeron, archive_context, media_driver, pub_error_frame_handler, error_handler) = start_aeron_archive()?;

        let test_result: Result<(), Box<dyn error::Error>> = (|| {
            // A client and a flag that is set once C has closed it
            let new_client = || -> Result<(Aeron, Arc<AtomicBool>), Box<dyn error::Error>> {
                let ctx = AeronContext::new()?;
                ctx.set_dir(&aeron.context().get_dir_owned().into_c_string())?;
                let closed = Arc::new(AtomicBool::new(false));
                let on_close = Arc::clone(&closed);
                ctx.set_on_close_client(Some(move || on_close.store(true, Ordering::SeqCst)))?;
                let client = Aeron::new(&ctx)?;
                client.start()?;
                Ok((client, closed))
            };
            let context = AeronArchiveContext::new()?;
            context
                .set_control_request_channel(&archive_context.get_control_request_channel_owned().into_c_string())?;
            context
                .set_control_response_channel(&archive_context.get_control_response_channel_owned().into_c_string())?;

            let (unused, unused_closed) = new_client()?;
            context.set_aeron(&unused)?;
            drop(unused);
            assert!(!unused_closed.load(Ordering::SeqCst));
            let (first, first_closed) = new_client()?;
            context.set_aeron(&first)?;
            assert!(unused_closed.load(Ordering::SeqCst));

            let archive = context.connect(valgrind_timeout(30))?;
            drop(first);
            let (second, second_closed) = new_client()?;
            let second_id = second.client_id();
            context.set_aeron(&second)?;
            drop(second);
            assert!(!first_closed.load(Ordering::SeqCst));
            let error = archive.get_start_position(i64::MAX).unwrap_err();
            assert_eq!(error.code, AeronArchiveErrorCode::UnknownRecording, "{error}");
            drop(archive);
            assert!(first_closed.load(Ordering::SeqCst));
            assert!(!second_closed.load(Ordering::SeqCst));

            let view = context.get_aeron().unwrap();
            assert_eq!(view.client_id(), second_id);
            let client = context
                .inner
                .get_handle_dependency_matching::<Aeron>(view.get_inner())
                .ok_or("current client not retained")?;
            // the harness does not wait for the Java driver, which can take seconds to start on CI
            let timeout = Duration::from_secs(30);
            let subscription = client.add_subscription(AERON_IPC_STREAM, 7001, timeout)?;
            let publication = client.add_publication(AERON_IPC_STREAM, 7001, timeout)?;
            let start = Instant::now();
            let mut received = 0;
            while received == 0 {
                assert!(start.elapsed() < timeout, "no message through the context's client");
                let _ = publication.offer(b"alive");
                subscription.poll_fragments(|_, _| received += 1, 10)?;
                sleep(Duration::from_millis(1));
            }
            // publication and subscription drop before the context that keeps their client
            Ok(())
        })();

        drop(aeron);
        drop(archive_context);
        drop(media_driver);
        drop(pub_error_frame_handler);
        drop(error_handler);
        test_result
    }

    /// Dropping a connect before it completes releases its control subscription and
    /// publication, as Aeron's own terminal outcomes do.
    #[test]
    #[serial]
    pub fn abandoned_async_connect_releases_its_subscription() -> Result<(), Box<dyn error::Error>> {
        crate::test_logger::init(log::LevelFilter::Info);
        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().expect("failed to kill all java processes");
        let (aeron, archive_context, media_driver, pub_error_frame_handler, error_handler) = start_aeron_archive()?;

        let test_result: Result<(), Box<dyn error::Error>> = (|| {
            let request_port = find_unused_udp_port(9000).expect("Could not find port");
            let context = AeronArchiveContext::new()?;
            context.set_aeron(&aeron)?;
            context
                .set_control_request_channel(&format!("aeron:udp?endpoint=127.0.0.1:{request_port}").into_c_string())?;
            context.set_control_response_channel(c"aeron:udp?endpoint=127.0.0.1:0")?;
            let endpoint = "endpoint=127.0.0.1:0|";
            let receivers = || {
                let mut count = 0;
                aeron.counters_reader().foreach_counter_fn(|_, _, _, _, label: &str| {
                    if label.starts_with("rcv-channel:") && label.contains(endpoint) {
                        count += 1;
                    }
                });
                count
            };

            // Dropping and an explicit `close` both free an unfinished connect through
            // `aeron_archive_async_connect_delete`, whether or not it was polled; nothing
            // listens on the request port, so it stays pending. With a clone kept, `close`
            // leaves the connect to that clone, which frees it on drop.
            for (use_helper, explicit_close, poll_first, keep_clone) in [
                (true, false, false, false),
                (false, false, false, false),
                (true, true, false, false),
                (true, false, true, false),
                (true, true, true, true),
            ] {
                let connect = if use_helper {
                    context.async_connect()?
                } else {
                    context.async_connect()?
                };
                let start = Instant::now();
                while receivers() == 0 {
                    assert!(start.elapsed() < valgrind_timeout(60), "the subscription never arrived");
                    thread::sleep(Duration::from_millis(10));
                }
                if poll_first {
                    assert!(connect.poll()?.is_none(), "connected with no archive listening");
                }
                let kept = keep_clone.then(|| connect.clone());
                if explicit_close {
                    connect.close()?;
                } else {
                    drop(connect);
                }
                if let Some(kept) = kept {
                    thread::sleep(Duration::from_millis(200));
                    assert_eq!(receivers(), 1, "closing one clone freed the connect another holds");
                    drop(kept);
                }

                let start = Instant::now();
                while receivers() != 0 {
                    assert!(
                        start.elapsed() < valgrind_timeout(60),
                        "the abandoned connect kept its subscription"
                    );
                    thread::sleep(Duration::from_millis(10));
                }
            }
            Ok(())
        })();

        drop(aeron);
        drop(archive_context);
        drop(media_driver);
        drop(pub_error_frame_handler);
        drop(error_handler);
        test_result
    }

    #[test]
    #[serial]
    pub fn test_aeron_archive() -> Result<(), Box<dyn error::Error>> {
        crate::test_logger::init(log::LevelFilter::Info);
        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().expect("failed to kill all java processes");

        let (aeron, archive_context, media_driver, pub_error_frame_handler, error_handler) = start_aeron_archive()?;

        let test_result: Result<(), Box<dyn error::Error>> = (|| {
            assert!(!aeron.is_closed());

            info!("connected to aeron");

            let archive_connector = archive_context.async_connect()?;
            let archive = archive_connector
                .poll_blocking(Duration::from_secs(30))
                .expect("failed to connect to aeron archive media driver");

            assert!(archive.get_archive_id() > 0);

            let channel = AERON_IPC_STREAM;
            let stream_id = 10;

            let subscription_id =
                archive.start_recording(channel, stream_id, SourceLocation::Local, AutoStop::Enabled)?;

            assert!(subscription_id.get() >= 0);
            info!("subscription id {}", subscription_id);

            let publication = aeron
                .async_add_exclusive_publication(channel, stream_id)?
                .poll_blocking(valgrind_timeout(60))?;

            let deadline = Instant::now() + valgrind_timeout(60);
            for i in 0..11 {
                while publication.offer_raw("123456".as_bytes()) <= 0 {
                    assert!(Instant::now() < deadline, "the publication accepts the messages");
                    sleep(Duration::from_millis(50));
                    let err = archive.poll_for_error_response_as_string(4096)?;
                    if !err.is_empty() {
                        return Err(std::io::Error::other(err).into());
                    }
                    archive.idle();
                }
                info!("sent message {i} [test_aeron_archive]");
            }

            archive.idle();
            let session_id = publication.get_constants()?.session_id();
            info!("publication session id {}", session_id);
            // single thread: wait for the archiver before reading the position
            let stop_position = publication.position();
            info!(
                "publication stop position {} [publication={:?}]",
                stop_position,
                publication.get_constants()
            );
            let counters_reader = aeron.counters_reader();
            info!("counters reader ready {:?}", counters_reader);

            let counter_id =
                testing::find_counter_id_by_session_blocking(&counters_reader, session_id, None, valgrind_timeout(60))?;

            info!("counter id {counter_id}, session id {session_id}");
            while counters_reader.get_counter_value(counter_id)? < stop_position {
                info!(
                    "current archive publication stop position {}",
                    counters_reader.get_counter_value(counter_id)?
                );
                sleep(Duration::from_millis(50));
            }
            info!(
                "found archive publication stop position {}",
                counters_reader.get_counter_value(counter_id)?
            );

            archive.stop_recording_channel_and_stream(channel, stream_id)?;
            drop(publication);

            info!("list recordings");
            let found_recording_id = Cell::new(-1);
            let start_pos = Cell::new(-1);
            let end_pos = Cell::new(-1);
            let start = Instant::now();
            while start.elapsed() < valgrind_timeout(60) && found_recording_id.get() == -1 {
                archive.list_recordings_for_uri_fn(
                    0,
                    i32::MAX,
                    channel,
                    stream_id,
                    |d: &AeronArchiveRecordingDescriptor| {
                        assert_eq!(d.stream_id(), stream_id);
                        info!("found recording {:#?}", d);
                        info!(
                            "strippedChannel={}, originalChannel={}",
                            d.stripped_channel(),
                            d.original_channel()
                        );
                        if d.stop_position() > d.start_position() && d.stop_position() > 0 {
                            found_recording_id.set(d.recording_id());
                            start_pos.set(d.start_position());
                            end_pos.set(d.stop_position());
                        }

                        // SAFETY: `copy` is dropped within the callback and its strings are not read
                        let copy = unsafe { d.clone_struct() };
                        assert_eq!(copy.get_inner_ref(), d.get_inner_ref());
                        assert_eq!(copy.recording_id(), d.recording_id());
                        assert_eq!(copy.control_session_id(), d.control_session_id());
                        assert_eq!(copy.mtu_length(), d.mtu_length());
                        assert_eq!(copy.source_identity_length(), d.source_identity_length());
                    },
                )?;
                let err = archive.poll_for_error_response_as_string(4096)?;
                if !err.is_empty() {
                    return Err(std::io::Error::other(err).into());
                }
            }
            assert!(start.elapsed() < valgrind_timeout(60));
            info!("start replay");
            let params =
                AeronArchiveReplayParams::new(0, i32::MAX, start_pos.get(), end_pos.get() - start_pos.get(), 0, 0)?;
            info!("replay params {:#?}", params);
            let replay_stream_id = 45;
            let replay_session_id =
                archive.start_replay(found_recording_id.get(), channel, replay_stream_id, &params)?;
            let session_id = replay_session_id.image_session_id();

            info!("replay session id {}", replay_session_id);
            info!("session id {}", session_id);
            let channel_replay = format!("{}?session-id={}", channel.to_str().unwrap(), session_id).into_c_string();
            info!("archive id: {}", archive.get_archive_id());

            info!("add subscription {:?}", channel_replay);
            let avail_image_handler = SharedHandler::new_shared(AeronAvailableImageLogger);
            let unavail_image_handler = SharedHandler::new_shared(AeronUnavailableImageLogger);
            let replay_result: Result<(), Box<dyn error::Error>> = (|| {
                let subscription = aeron
                    .async_add_subscription_with_handlers(
                        &channel_replay,
                        replay_stream_id,
                        Some(&avail_image_handler),
                        Some(&unavail_image_handler),
                    )?
                    .poll_blocking(Duration::from_secs(10))?;

                #[derive(Default)]
                struct FragmentHandler {
                    count: Cell<usize>,
                }

                impl AeronFragmentHandlerCallback for FragmentHandler {
                    fn handle_aeron_fragment_handler(&mut self, buffer: &[u8], _header: &AeronHeader) {
                        assert_eq!(buffer, "123456".as_bytes());

                        self.count.set(self.count.get() + 1);
                    }
                }

                let poll = Handler::new(FragmentHandler::default());
                let poll_result: Result<(), Box<dyn error::Error>> = (|| {
                    let wait_timeout = Duration::from_secs(30);
                    let start = Instant::now();
                    while start.elapsed() < wait_timeout && subscription.poll(&mut *poll.lock(), 100)? <= 0 {
                        let err = archive.poll_for_error_response_as_string(4096)?;
                        if !err.is_empty() {
                            return Err(std::io::Error::other(err).into());
                        }
                    }

                    if start.elapsed() >= wait_timeout {
                        return Err(
                            std::io::Error::other(format!("messages not received {:?}", poll.borrow().count)).into(),
                        );
                    }

                    info!("aeron {:?}", aeron);
                    info!("ctx {:?}", archive_context);
                    if poll.borrow().count.get() != 11 {
                        return Err(std::io::Error::other(format!(
                            "expected 11 replayed messages, got {}",
                            poll.borrow().count.get()
                        ))
                        .into());
                    }
                    Ok(())
                })();

                drop(subscription);
                poll_result
            })();

            replay_result?;
            Ok(())
        })();

        drop(aeron);
        drop(media_driver);
        test_result
    }

    #[test]
    #[serial]
    fn test_invalid_recording_channel() -> Result<(), Box<dyn Error>> {
        let (aeron, archive_context, media_driver, pub_error_frame_handler, error_handler) = start_aeron_archive()?;
        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(30))
            .expect("failed to connect to archive");

        let invalid_channel = c"invalid:channel";
        let result = archive.start_recording(&invalid_channel, STREAM_ID, SourceLocation::Local, AutoStop::Enabled);
        assert!(
            result.is_err(),
            "Expected error when starting recording with an invalid channel"
        );
        drop(media_driver);
        Ok(())
    }

    #[test]
    #[serial]
    fn test_stop_recording_on_nonexistent_channel() -> Result<(), Box<dyn Error>> {
        let (aeron, archive_context, media_driver, pub_error_frame_handler, error_handler) = start_aeron_archive()?;
        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(30))
            .expect("failed to connect to archive");

        let nonexistent_channel = c"aeron:udp?endpoint=localhost:9999";
        let result = archive.stop_recording_channel_and_stream(nonexistent_channel, STREAM_ID);
        assert!(
            result.is_err(),
            "Expected error when stopping recording on a non-existent channel"
        );
        drop(media_driver);
        Ok(())
    }

    #[test]
    #[serial]
    fn test_replay_with_invalid_recording_id() -> Result<(), Box<dyn Error>> {
        let (aeron, archive_context, media_driver, pub_error_frame_handler, error_handler) = start_aeron_archive()?;
        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(30))
            .expect("failed to connect to archive");

        let invalid_recording_id = -999;
        let params = AeronArchiveReplayParams::new(0, i32::MAX, 0, 100, 0, 0)?;
        let result = archive.start_replay(
            invalid_recording_id,
            c"aeron:udp?endpoint=localhost:8888",
            STREAM_ID,
            &params,
        );
        assert!(
            result.is_err(),
            "Expected error when starting replay with an invalid recording id"
        );
        drop(media_driver);
        Ok(())
    }

    #[test]
    #[serial]
    fn test_archive_reconnect_after_close() -> Result<(), Box<dyn std::error::Error>> {
        let (aeron, archive_context, media_driver, pub_error_frame_handler, error_handler) = start_aeron_archive()?;
        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(30))
            .expect("failed to connect to archive");

        archive.close()?;

        let new_archive = reconnect(&archive_context)?;
        assert!(
            new_archive.get_archive_id() > 0,
            "Reconnected archive should have a valid archive id"
        );

        drop(media_driver);
        Ok(())
    }

    #[test]
    #[serial]
    fn test_archive_close_defers_with_live_clone() -> Result<(), Box<dyn std::error::Error>> {
        let (aeron, archive_context, media_driver, pub_error_frame_handler, error_handler) = start_aeron_archive()?;
        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(30))
            .expect("failed to connect to archive");
        let archive_id = archive.get_archive_id();
        assert!(archive_id > 0);

        // Ordering 1: close clone first, original stays alive
        let clone = archive.clone();
        clone.close()?;
        assert_eq!(
            archive_id,
            archive.get_archive_id(),
            "clone close defers while original alive"
        );

        // Ordering 2: close original first, clone stays alive
        let clone2 = archive.clone();
        archive.close()?;
        assert_eq!(
            archive_id,
            clone2.get_archive_id(),
            "original close defers while clone alive"
        );

        drop(media_driver);
        Ok(())
    }

    #[test]
    #[serial]
    fn test_archive_close_does_not_close_aeron_client() -> Result<(), Box<dyn std::error::Error>> {
        let (aeron, archive_context, media_driver, pub_error_frame_handler, error_handler) = start_aeron_archive()?;
        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(30))
            .expect("failed to connect to archive");

        archive.close()?;

        let publication = aeron
            .add_publication(AERON_IPC_STREAM, 30, valgrind_timeout(60))
            .expect("Aeron client should remain usable after archive close");
        assert!(!publication.get_inner().is_null());
        publication.close()?;

        drop(media_driver);
        Ok(())
    }

    #[test]
    #[serial]
    fn close_now_after_all_archive_children_dropped_is_safe() -> Result<(), Box<dyn std::error::Error>> {
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron, archive_context, media_driver, _pub_error_frame_handler, error_handler) = start_aeron_archive()?;

        // Build a complex object graph: Aeron subscriptions, archive recording
        let publication = aeron
            .add_publication(AERON_IPC_STREAM, 30, valgrind_timeout(60))
            .expect("add publication");

        let subscription = aeron
            .add_subscription(AERON_IPC_STREAM, 30, valgrind_timeout(60))
            .expect("add subscription");

        let archive = archive_context
            .async_connect()?
            .poll_blocking(Duration::from_secs(30))
            .expect("failed to connect to archive");

        let recording_id = archive
            .start_recording(AERON_IPC_STREAM, 30, SourceLocation::Local, AutoStop::Enabled)
            .expect("start recording");

        // Publish a few messages so the recording has content
        for _ in 0..5 {
            let _ = publication.offer(b"test data");
        }

        // Drop all Aeron and archive children before close_now
        drop(subscription);
        drop(publication);
        // recording_id is a u64, not a resource handle

        // Call close_now on the archive. It must not segfault or double-free
        unsafe {
            assert!(
                archive.close_now().is_ok(),
                "close_now should succeed after all children dropped"
            );
        }

        // Aeron client should still be usable (archive close doesn't close aeron)
        let pub2 = aeron
            .add_publication(AERON_IPC_STREAM, 31, valgrind_timeout(60))
            .expect("aeron still usable after archive close_now");
        drop(pub2);
        aeron.close()?;

        drop(media_driver);
        drop(error_handler);
        Ok(())
    }
}

#[cfg(test)]
mod slow_consumer_test;

///////////////////////////////////////////////////////////////////////////////
// Backtest Tests
///////////////////////////////////////////////////////////////////////////////
