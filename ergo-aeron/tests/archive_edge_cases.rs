//! Archive requests at the edges of what the Archive accepts: unknown ids, positions outside a
//! recording, listing limits and a lost Archive process. Each test starts its own Java Archive
mod common;

use common::{TIMEOUT, eventually};
use ergo_aeron::testing::{
    EmbeddedArchiveMediaDriverProcess, RecordingProgressExt, RecordingWait, find_unused_udp_ports,
};
use ergo_aeron::*;
use serial_test::serial;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Fields drop in order, so the clients close before the Archive process stops
struct Running {
    archive: AeronArchive,
    aeron: Aeron,
    process: EmbeddedArchiveMediaDriverProcess,
}

fn start_archive_process() -> EmbeddedArchiveMediaDriverProcess {
    let [request, events] = find_unused_udp_ports(17400).unwrap();
    EmbeddedArchiveMediaDriverProcess::start_in(
        "target/aeron",
        "target/aeron",
        &format!("aeron:udp?endpoint=localhost:{request}"),
        "aeron:udp?endpoint=localhost:0",
        &format!("aeron:udp?endpoint=localhost:{events}"),
    )
    .unwrap()
}

fn start_archive() -> Running {
    let process = start_archive_process();
    let (archive, aeron) = process.archive_connect().unwrap();
    Running {
        archive,
        aeron,
        process,
    }
}

/// Stops a recording and waits until the Archive has both dropped its live position and
/// written `end` to the catalogue as the stop position
fn stop(archive: &AeronArchive, subscription_id: RecordingSubscriptionId, recording_id: i64, end: i64) {
    archive.stop_recording_subscription(subscription_id).unwrap();
    eventually("the recording to stop", || {
        let live = archive.get_recording_position(recording_id).unwrap();
        let stopped = archive.get_stop_position(recording_id).unwrap();
        (live.is_none() && stopped == Some(end)).then_some(())
    });
}

/// A recording of some messages, left open when `keep_recording` is set
struct Recorded {
    recording_id: i64,
    subscription_id: RecordingSubscriptionId,
    end: i64,
    // Kept so an open recording has a live source
    _publication: AeronExclusivePublication,
}

fn record(archive: &AeronArchive, aeron: &Aeron, messages: &[&[u8]], keep_recording: bool) -> Recorded {
    // A fresh stream for each recording, so an earlier one cannot match it
    static NEXT_STREAM: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(7311);
    let stream_id = NEXT_STREAM.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let channel = c"aeron:ipc?term-length=64k";
    let subscription_id = archive
        .start_recording(channel, stream_id, SourceLocation::Local, AutoStop::Enabled)
        .unwrap();
    let publication = aeron.add_exclusive_publication(channel, stream_id, TIMEOUT).unwrap();
    for message in messages {
        eventually("the offer", || publication.offer(message).ok());
    }
    let reader = aeron.counters_reader();
    let counter = testing::find_counter_id_by_session_blocking(
        &reader,
        publication.get_constants().unwrap().session_id(),
        Some(archive.get_archive_id()),
        TIMEOUT,
    )
    .unwrap();
    let recording_id = RecordingPos::get_recording_id(&reader, counter).unwrap();
    let end = publication.position();
    eventually("the Archive to record", || {
        (reader.get_counter_value(counter).unwrap() >= end).then_some(())
    });
    if !keep_recording {
        stop(archive, subscription_id, recording_id, end);
    }
    Recorded {
        recording_id,
        subscription_id,
        end,
        _publication: publication,
    }
}

fn replay_from(position: i64) -> AeronArchiveReplayParams {
    AeronArchiveReplayParams::builder()
        .position(position)
        .limit(ReplayLimit::FollowLive)
        .build()
        .unwrap()
}

/// The count and recording ids from a listing that starts at `from` and takes at most `limit`
fn listed(archive: &AeronArchive, from: i64, limit: i32) -> (i32, Vec<i64>) {
    let ids = Rc::new(Cell::new(Vec::new()));
    let sink = Rc::clone(&ids);
    let consumer = Handler::new(move |descriptor: &AeronArchiveRecordingDescriptor| {
        let mut seen = sink.take();
        seen.push(descriptor.recording_id());
        sink.set(seen);
    });
    let count = archive.list_recordings(from, limit, &consumer).unwrap();
    (count, ids.take())
}

#[test]
#[serial]
fn requests_for_a_recording_that_was_never_made_report_it_as_unknown() {
    let running = start_archive();
    let archive = &running.archive;
    let missing = 4_242;
    let results = [
        ("start position", archive.get_start_position(missing)),
        ("stop position", archive.get_stop_position(missing).map(|_| 0)),
        ("recording position", archive.get_recording_position(missing).map(|_| 0)),
        ("truncate", archive.truncate_recording(missing, 0)),
        ("purge", archive.purge_recording(missing)),
        (
            "replay",
            archive
                .start_replay(missing, c"aeron:ipc", 1, &replay_from(0))
                .map(i64::from),
        ),
    ];
    for (request, result) in results {
        let error = result.unwrap_err();
        assert!(
            matches!(error.code, AeronArchiveErrorCode::UnknownRecording),
            "{request}: {error}"
        );
    }
    // A refused request leaves the control session usable
    assert_eq!(listed(archive, 0, 10).0, 0);
}

#[test]
#[serial]
fn listings_stop_at_the_limit_and_at_the_end_of_the_catalogue() {
    let Running {
        archive,
        aeron,
        process: _process,
    } = start_archive();
    let first = record(&archive, &aeron, &[b"first"], false).recording_id;
    let second = record(&archive, &aeron, &[b"second"], false).recording_id;

    // A limit of 0 is left out: the Archive sends no reply to it, so the C and Java clients
    // both wait for the full message timeout and then fail
    assert_eq!(listed(&archive, 0, 1), (1, vec![first]));
    assert_eq!(listed(&archive, 0, i32::MAX), (2, vec![first, second]));
    assert_eq!(listed(&archive, second, 10), (1, vec![second]));
    assert_eq!(listed(&archive, second + 1, 10), (0, vec![]));
}

#[test]
#[serial]
fn the_live_position_is_reported_only_while_the_recording_runs() {
    let Running {
        archive,
        aeron,
        process: _process,
    } = start_archive();
    let recorded = record(&archive, &aeron, &[b"live"], true);
    let id = recorded.recording_id;
    assert_eq!(archive.get_recording_position(id).unwrap(), Some(recorded.end));
    assert_eq!(archive.get_stop_position(id).unwrap(), None);
    assert_eq!(archive.get_max_recorded_position(id).unwrap(), recorded.end);

    stop(&archive, recorded.subscription_id, id, recorded.end);
    assert_eq!(archive.get_recording_position(id).unwrap(), None);
    assert_eq!(archive.get_stop_position(id).unwrap(), Some(recorded.end));
    assert_eq!(archive.get_max_recorded_position(id).unwrap(), recorded.end);
    assert_eq!(archive.get_start_position(id).unwrap(), 0);
}

#[test]
#[serial]
fn a_replay_merge_has_no_image_until_it_joins_the_replay() {
    let Running {
        archive,
        aeron,
        process: _process,
    } = start_archive();
    let mut subscription = aeron
        .add_subscription(c"aeron:udp?control-mode=manual", 7430, TIMEOUT)
        .unwrap();
    let merge = AeronArchiveReplayMerge::new(
        &mut subscription,
        archive,
        c"aeron:udp?session-id=1",
        c"aeron:udp?endpoint=localhost:0",
        c"aeron:udp?endpoint=localhost:0|control=localhost:17430",
        0,
        0,
        TIMEOUT,
    )
    .unwrap();
    assert!(merge.image().is_none());
}

#[test]
#[serial]
fn positions_outside_a_stopped_recording_are_refused() {
    let Running {
        archive,
        aeron,
        process: _process,
    } = start_archive();
    let recorded = record(&archive, &aeron, &[b"one", b"two", b"three"], false);
    let id = recorded.recording_id;

    // Replays must start on a frame boundary inside what was recorded
    for start in [recorded.end + 1024, 3] {
        let result = archive.start_replay(id, c"aeron:ipc", 1, &replay_from(start));
        assert!(result.is_err(), "replay from {start}");
    }
    // Truncation cannot extend a recording
    assert!(archive.truncate_recording(id, recorded.end + 1024).is_err());
    assert_eq!(archive.get_stop_position(id).unwrap(), Some(recorded.end));
}

#[test]
#[serial]
fn an_open_recording_cannot_be_truncated_or_purged() {
    let Running {
        archive,
        aeron,
        process: _process,
    } = start_archive();
    let recorded = record(&archive, &aeron, &[b"still writing"], true);
    let id = recorded.recording_id;
    for (request, result) in [
        ("truncate", archive.truncate_recording(id, 0)),
        ("purge", archive.purge_recording(id)),
    ] {
        let error = result.unwrap_err();
        assert!(
            matches!(error.code, AeronArchiveErrorCode::ActiveRecording),
            "{request}: {error}"
        );
    }
    assert_eq!(archive.get_recording_position(id).unwrap(), Some(recorded.end));
}

/// The Archive sends a DELETE signal with -1 for both numbers, which are not an ID and a position
#[test]
#[serial]
fn a_delete_signal_has_no_subscription_and_no_position() {
    let running = start_archive();
    let recorded = record(&running.archive, &running.aeron, &[b"gone"], false);
    let context = running.process.archive_context(&running.aeron).unwrap();
    let (sender, signals) = std::sync::mpsc::channel();
    context
        .set_recording_signal_consumer(Some(move |signal: &AeronArchiveRecordingSignalRef| {
            let _ = sender.send((
                signal.recording_id(),
                signal.signal(),
                signal.subscription_id(),
                signal.position(),
            ));
        }))
        .unwrap();
    let archive = context.connect(TIMEOUT).unwrap();
    archive.purge_recording(recorded.recording_id).unwrap();
    let signal = eventually("the delete signal", || {
        archive.do_work().unwrap();
        signals.try_recv().ok()
    });
    assert_eq!(
        signal,
        (recorded.recording_id, Some(RecordingSignal::Delete), None, None)
    );
}

fn descriptor_of(archive: &AeronArchive, recording_id: i64) -> RecordingDescriptor {
    archive
        .find_recording(|descriptor| descriptor.recording_id() == recording_id)
        .unwrap()
        .expect("the recording is listed")
}

#[test]
#[serial]
fn owned_descriptors_have_no_stop_values_until_the_recording_stops() {
    let Running {
        archive,
        aeron,
        process: _process,
    } = start_archive();
    let open = record(&archive, &aeron, &[b"live", b"live"], true);
    let stopped = record(&archive, &aeron, &[b"done", b"done"], false);
    let empty_open = record(&archive, &aeron, &[], true);
    let empty_stopped = record(&archive, &aeron, &[], false);

    let descriptor = descriptor_of(&archive, open.recording_id);
    assert_eq!(descriptor.start_position, 0);
    assert_eq!(descriptor.stop_position, None);
    assert_eq!(descriptor.stop_timestamp, None);
    assert_eq!(descriptor.recording_length, None);

    let descriptor = descriptor_of(&archive, stopped.recording_id);
    assert_eq!(descriptor.stop_position, Some(stopped.end));
    assert_eq!(descriptor.recording_length, Some(stopped.end));
    assert!(
        descriptor
            .stop_timestamp
            .is_some_and(|stopped_at| stopped_at >= descriptor.start_timestamp)
    );

    let descriptor = descriptor_of(&archive, empty_open.recording_id);
    assert_eq!((descriptor.stop_position, descriptor.recording_length), (None, None));

    let descriptor = descriptor_of(&archive, empty_stopped.recording_id);
    assert_eq!(descriptor.stop_position, Some(0));
    assert_eq!(descriptor.recording_length, Some(0));
}

#[test]
#[serial]
fn the_default_replay_ends_at_the_recorded_position_of_an_open_recording() {
    let Running {
        archive,
        aeron,
        process: _process,
    } = start_archive();
    let recorded = record(&archive, &aeron, &[b"one", b"two"], true);

    let params = AeronArchiveReplayParams::builder().build().unwrap();
    let replay = archive
        .start_replay(recorded.recording_id, c"aeron:ipc?term-length=64k", 7400, &params)
        .unwrap();
    let channel = format!("aeron:ipc?session-id={}", replay.image_session_id()).into_c_string();
    let subscription = aeron.add_subscription(&channel, 7400, TIMEOUT).unwrap();
    let image = eventually("the replay image", || subscription.image_at_index(0));
    let mut messages = Vec::new();
    eventually("the replay to end", || {
        subscription
            .poll_fragments(|message, _| messages.push(message.to_vec()), 10)
            .unwrap();
        (messages.len() == 2 && image.is_end_of_stream()).then_some(())
    });
    assert_eq!(messages, [b"one".to_vec(), b"two".to_vec()]);
}

#[test]
#[serial]
fn recording_progress_follows_an_archived_recording_to_its_stop() {
    let Running {
        archive,
        aeron,
        process: _process,
    } = start_archive();
    let channel = c"aeron:ipc?term-length=64k";
    let subscription_id = archive
        .start_recording(channel, 7410, SourceLocation::Local, AutoStop::Enabled)
        .unwrap();
    let publication = aeron.add_exclusive_publication(channel, 7410, TIMEOUT).unwrap();
    eventually("the offer", || publication.offer(b"progress").ok());
    let end = publication.position();

    let deadline = Instant::now() + TIMEOUT;
    let progress = RecordingProgress::resolve(
        &aeron,
        Some(archive.get_archive_id()),
        publication.get_constants().unwrap().session_id(),
        deadline,
    )
    .unwrap();
    assert_eq!(progress.wait_until(end, deadline).unwrap(), RecordingWait::Reached(end));

    archive.stop_recording_subscription(subscription_id).unwrap();
    assert_eq!(progress.wait_until(end + 1, deadline).unwrap(), RecordingWait::Stopped);
    let id = progress.recording_id();
    eventually("the stop position", || {
        (archive.get_stop_position(id).unwrap() == Some(end)).then_some(())
    });
}

/// Programs that choose their session IDs can use one ID on several streams
#[test]
#[serial]
fn waiting_for_a_recording_tells_streams_with_one_session_id_apart() {
    let running = start_archive();
    let (archive, aeron) = (&running.archive, &running.aeron);
    let channel = c"aeron:ipc?session-id=17|term-length=64k";
    let publications = [7420, 7421].map(|stream_id| {
        archive
            .start_recording(channel, stream_id, SourceLocation::Local, AutoStop::Enabled)
            .unwrap();
        aeron.add_exclusive_publication(channel, stream_id, TIMEOUT).unwrap()
    });
    let recordings = publications.each_ref().map(|publication| {
        testing::wait_for_recording(archive, publication.stream_id(), publication.session_id(), TIMEOUT).unwrap()
    });
    let [first, second] = &recordings;
    assert_ne!(first.recording_id(), second.recording_id());
    let by_id = testing::wait_for_recording_id(archive, second.recording_id(), TIMEOUT).unwrap();
    assert_eq!(by_id.recording_id(), second.recording_id());

    eventually("the offer", || publications[1].offer(b"only on the second stream").ok());
    let end = publications[1].position();
    eventually("the second recording to grow", || {
        (second.check().unwrap() == RecordingState::Recording(end)).then_some(())
    });
    assert_eq!(first.check().unwrap(), RecordingState::Recording(0));
    assert_eq!(publications[0].get_archive_position().unwrap(), 0);
    assert_eq!(publications[1].get_archive_position().unwrap(), end);

    // The same IDs on another channel: only the recording ID says which one is meant
    let [port] = find_unused_udp_ports(17600).unwrap();
    let other_channel = format!("aeron:udp?endpoint=localhost:{port}|session-id=17|term-length=64k").into_c_string();
    archive
        .start_recording(&other_channel, 7421, SourceLocation::Local, AutoStop::Enabled)
        .unwrap();
    let _other = aeron.add_exclusive_publication(&other_channel, 7421, TIMEOUT).unwrap();
    let error = eventually("a refusal to choose a recording", || {
        testing::wait_for_recording(archive, 7421, 17, TIMEOUT).err()
    });
    assert!(error.to_string().contains("on different channels"), "{error}");
    assert!(publications[1].get_archive_position().is_err());
    assert!(testing::wait_for_recording_id(archive, second.recording_id(), TIMEOUT).is_ok());
}

#[test]
#[serial]
fn waiting_for_a_recording_says_why_there_is_none() {
    let running = start_archive();
    let (archive, aeron) = (&running.archive, &running.aeron);
    // The last quarter is for the Archive's answer
    let short = Duration::from_secs(1);
    let timed_out = |result: Result<RecordingProgress, AeronCError>, reason: &str| {
        let error = result.unwrap_err();
        assert_eq!(error.kind(), AeronErrorType::TimedOut, "{error}");
        assert!(error.to_string().contains(reason), "{error}");
    };

    timed_out(
        testing::wait_for_recording(archive, 7430, 99, short),
        "no recording of session 99 on stream 7430",
    );
    timed_out(
        testing::wait_for_recording_id(archive, 12345, short),
        "no recording 12345",
    );

    let Recorded { recording_id, end, .. } = record(archive, aeron, &[b"message"], false);
    let stopped = format!("recording {recording_id} stopped at position {end}");
    timed_out(testing::wait_for_recording_id(archive, recording_id, short), &stopped);

    // The Archive accepts the request, and refuses once it sees that the publication starts at 0
    let channel = c"aeron:ipc?term-length=64k";
    let stopped = archive.find_recording(|recording| recording.recording_id() == recording_id);
    let stream_id = stopped.unwrap().unwrap().stream_id;
    archive
        .extend_recording(
            recording_id,
            channel,
            stream_id,
            SourceLocation::Local,
            AutoStop::Enabled,
        )
        .unwrap();
    let _publication = aeron.add_exclusive_publication(channel, stream_id, TIMEOUT).unwrap();
    let error = testing::wait_for_recording_id(archive, recording_id, TIMEOUT).unwrap_err();
    assert!(error.to_string().contains("cannot extend recording"), "{error}");
}

#[allow(dead_code)]
#[path = "../examples/continue_recording.rs"]
mod continue_recording;

#[test]
#[serial]
fn a_stopped_recording_goes_on_with_a_new_publication() {
    let running = start_archive();
    let (archive, aeron) = (&running.archive, &running.aeron);
    // Over UDP nobody but the Archive listens, so the new publication needs `ssc=true` as the old one did
    let [port] = find_unused_udp_ports(17750).unwrap();
    let udp = cformat!("aeron:udp?endpoint=localhost:{port}|ssc=true");
    for channel in [c"aeron:ipc", &udp] {
        let recording_id =
            continue_recording::run(aeron, archive, channel).unwrap_or_else(|error| panic!("{channel:?}: {error}"));

        let messages = archive
            .start_replay(recording_id, c"aeron:ipc", 7460, &replay_from(0))
            .unwrap();
        let replay = cformat!("aeron:ipc?session-id={}", messages.image_session_id());
        let subscription = aeron.add_subscription(&replay, 7460, TIMEOUT).unwrap();
        let mut seen = Vec::new();
        eventually("both messages", || {
            subscription
                .poll_fragments(|message, _| seen.push(message.to_vec()), 10)
                .unwrap();
            (seen.len() >= 2).then_some(())
        });
        assert_eq!(seen, [&b"before"[..], b"after"], "{channel:?}");
    }
}

/// Sends two terms of messages while `reader` takes them. `false` when the publisher stands still
fn flows(publication: &AeronExclusivePublication, reader: &AeronSubscription) -> bool {
    let end = publication.position() + 2 * 64 * 1024;
    let mut moved = Instant::now();
    while publication.position() < end {
        reader.poll_fragments(|_, _| {}, 100).unwrap();
        match publication.offer(&[0; 1024]) {
            Ok(_) => moved = Instant::now(),
            Err(error) => assert!(error.is_retryable(), "{error}"),
        }
        if moved.elapsed() > Duration::from_secs(1) {
            return false;
        }
    }
    true
}

/// The Archive refuses to extend a recording when the stream has moved on. With `Disabled` it keeps its
/// subscription to the stream and never reads it
#[test]
#[serial]
fn a_refused_extension_can_stop_the_publisher() {
    let running = start_archive();
    let (archive, aeron) = (&running.archive, &running.aeron);
    let [port] = find_unused_udp_ports(17700).unwrap();
    let udp = cformat!("aeron:udp?endpoint=localhost:{port}|term-length=64k");
    let streams = [
        (7450, c"aeron:ipc?term-length=64k", SourceLocation::Local),
        (7451, udp.as_c_str(), SourceLocation::Local),
        (7452, udp.as_c_str(), SourceLocation::Remote),
    ];
    for (stream_id, channel, location) in streams {
        let reader = aeron.add_subscription(channel, stream_id, TIMEOUT).unwrap();
        let publication = aeron.add_exclusive_publication(channel, stream_id, TIMEOUT).unwrap();
        let started = archive
            .start_recording(channel, stream_id, location, AutoStop::Enabled)
            .unwrap();
        let recording = eventually("the recording", || {
            archive.poll_for_recording(stream_id, publication.session_id()).unwrap()
        });
        let recording_id = recording.recording_id();
        archive.stop_recording_subscription(started).unwrap();
        eventually("the recording to stop", || {
            archive.get_stop_position(recording_id).unwrap()
        });
        assert!(flows(&publication, &reader), "nothing records {channel:?}");

        let extend = |auto_stop| archive.extend_recording(recording_id, channel, stream_id, location, auto_stop);
        let refusal = || {
            let error = eventually("the refusal", || archive.do_work().err());
            AeronArchiveErrorCode::from_native_code(error.native_code().unwrap())
        };
        let gone = extend(AutoStop::Enabled).unwrap();
        assert_eq!(refusal(), AeronArchiveErrorCode::InvalidExtension);
        assert!(flows(&publication, &reader), "{channel:?} after a refusal with Enabled");
        assert!(!archive.try_stop_recording_subscription(gone).unwrap());

        let left = extend(AutoStop::Disabled).unwrap();
        assert_eq!(refusal(), AeronArchiveErrorCode::InvalidExtension);
        assert!(
            !flows(&publication, &reader),
            "the Archive reads {channel:?}, or has let go of it"
        );
        let again = extend(AutoStop::Enabled).unwrap_err();
        assert_eq!(again.code, AeronArchiveErrorCode::ActiveSubscription);
        assert!(archive.try_stop_recording_subscription(left).unwrap());
        assert!(flows(&publication, &reader), "{channel:?} after the stop");
    }
}

#[test]
#[serial]
fn waiting_for_a_recording_needs_a_client_of_the_archives_driver() {
    let running = start_archive();
    let recorded = record(&running.archive, &running.aeron, &[b"message"], true);

    // Nothing but the wait runs this client's conductor
    let context = AeronContext::new().unwrap();
    context.set_dir(&running.process.aeron_dir().into_c_string()).unwrap();
    // SAFETY: this thread makes all calls of the client and its archive, and drops them.
    unsafe { context.set_use_conductor_agent_invoker(true).unwrap() };
    let invoker_client = Aeron::new(&context).unwrap();
    invoker_client.start().unwrap();
    let archive = running
        .process
        .archive_context(&invoker_client)
        .unwrap()
        .connect(TIMEOUT)
        .unwrap();
    let progress = testing::wait_for_recording_id(&archive, recorded.recording_id, TIMEOUT).unwrap();
    assert_eq!(progress.check().unwrap(), RecordingState::Recording(recorded.end));

    let other_driver = ergo_aeron::testing::EmbeddedDriver::launch().unwrap();
    let client = Aeron::connect_dir(other_driver.dir()).unwrap();
    let archive = running
        .process
        .archive_context(&client)
        .unwrap()
        .connect(TIMEOUT)
        .unwrap();
    let error = testing::wait_for_recording_id(&archive, recorded.recording_id, Duration::from_millis(50)).unwrap_err();
    assert!(
        error.to_string().contains("not on this client's media driver"),
        "{error}"
    );
}

#[test]
#[serial]
fn one_look_finds_a_recording_only_while_it_runs() {
    let running = start_archive();
    let (archive, aeron) = (&running.archive, &running.aeron);
    let channel = c"aeron:ipc?term-length=64k";
    let publication = aeron.add_exclusive_publication(channel, 7440, TIMEOUT).unwrap();
    let look = || archive.poll_for_recording(7440, publication.session_id()).unwrap();
    assert!(look().is_none(), "nothing has asked for a recording");
    assert!(archive.poll_for_recording_id(0).unwrap().is_none());

    let subscription_id = archive
        .start_recording(channel, 7440, SourceLocation::Local, AutoStop::Enabled)
        .unwrap();
    let recording = eventually("the recording", look);
    let recording_id = recording.recording_id();
    let by_id = archive.poll_for_recording_id(recording_id).unwrap().unwrap();
    assert_eq!(by_id.recording_id(), recording_id);
    assert_eq!(by_id.check().unwrap(), RecordingState::Recording(0));

    archive.stop_recording_subscription(subscription_id).unwrap();
    eventually("the recording to stop", || {
        (recording.check().unwrap() == RecordingState::Stopped).then_some(())
    });
    assert!(look().is_none(), "the recording has stopped");
    assert!(archive.poll_for_recording_id(recording_id).unwrap().is_none());
}

#[test]
#[serial]
fn one_look_does_not_choose_between_two_recordings() {
    let running = start_archive();
    let (archive, aeron) = (&running.archive, &running.aeron);
    let [port] = find_unused_udp_ports(17650).unwrap();
    let udp = format!("aeron:udp?endpoint=localhost:{port}|session-id=18|term-length=64k").into_c_string();
    let _publications = [c"aeron:ipc?session-id=18|term-length=64k", udp.as_c_str()].map(|channel| {
        archive
            .start_recording(channel, 7441, SourceLocation::Local, AutoStop::Enabled)
            .unwrap();
        aeron.add_exclusive_publication(channel, 7441, TIMEOUT).unwrap()
    });
    let error = eventually("a refusal to choose a recording", || {
        archive.poll_for_recording(7441, 18).err()
    });
    assert!(error.to_string().contains("on different channels"), "{error}");
    for recording_id in [0, 1] {
        let recording = archive.poll_for_recording_id(recording_id).unwrap().unwrap();
        assert_eq!(recording.recording_id(), recording_id);
    }
}

#[test]
#[serial]
fn one_look_from_another_driver_is_an_error() {
    let running = start_archive();
    let recorded = record(&running.archive, &running.aeron, &[b"message"], true);
    let other_driver = ergo_aeron::testing::EmbeddedDriver::launch().unwrap();
    let client = Aeron::connect_dir(other_driver.dir()).unwrap();
    let context = running.process.archive_context(&client).unwrap();
    let archive = context.connect(TIMEOUT).unwrap();
    for error in [
        archive.poll_for_recording(7311, 1).unwrap_err(),
        archive.poll_for_recording_id(recorded.recording_id).unwrap_err(),
    ] {
        assert!(
            error.to_string().contains("not on this client's media driver"),
            "{error}"
        );
    }
}

/// The test Archive keeps Aeron's default, so a test sees what production would: the spy that
/// records a UDP publication does not connect it. `ssc=true` on the channel asks for that
#[test]
#[serial]
fn only_ssc_connects_a_recorded_publication_that_no_receiver_has_joined() {
    let running = start_archive();
    let (archive, aeron) = (&running.archive, &running.aeron);
    let [plain, simulated] = find_unused_udp_ports(17500).unwrap();
    let publications = [(plain, ""), (simulated, "|ssc=true")].map(|(port, params)| {
        let channel = format!("aeron:udp?endpoint=localhost:{port}{params}").into_c_string();
        archive
            .start_recording(&channel, 7400, SourceLocation::Local, AutoStop::Enabled)
            .unwrap();
        aeron.add_exclusive_publication(&channel, 7400, TIMEOUT).unwrap()
    });
    // Both are being recorded
    for publication in &publications {
        let session_id = publication.get_constants().unwrap().session_id();
        testing::find_counter_id_by_session_blocking(&aeron.counters_reader(), session_id, None, TIMEOUT).unwrap();
    }
    let [plain, simulated] = publications;
    eventually("the publication with ssc to connect", || {
        simulated.is_connected().then_some(())
    });
    assert!(!plain.is_connected());
}

#[test]
#[serial]
fn a_lost_archive_process_turns_requests_into_errors_within_the_message_timeout()
-> Result<(), Box<dyn std::error::Error>> {
    // The default message timeout is 10 seconds; a short one makes the same wait cost 3
    const MESSAGE_TIMEOUT: Duration = Duration::from_secs(3);
    let process = start_archive_process();
    let aeron = Aeron::connect_dir(process.aeron_dir())?;
    // Aeron applies the message timeout to the connect too: wait for a slow Java start-up with
    // the default one first
    process.archive_context(&aeron)?.connect(TIMEOUT)?;
    let context = process.archive_context(&aeron)?;
    context.set_message_timeout(MESSAGE_TIMEOUT)?;
    let archive = context.connect(TIMEOUT)?;
    let id = record(&archive, &aeron, &[b"before"], false).recording_id;

    drop(process);
    let started = Instant::now();
    assert!(archive.get_stop_position(id).is_err());
    // The Archive client waits at most its message timeout
    assert!(started.elapsed() < 3 * MESSAGE_TIMEOUT, "took {:?}", started.elapsed());
    // The duty cycle reports the lost connection too, on every later call
    eventually("the lost connection", || archive.do_work().err());
    assert!(archive.do_work().is_err());
    Ok(())
}

#[test]
#[serial]
fn a_refused_listing_reports_the_archive_error_code() {
    let running = start_archive();
    let archive = &running.archive;
    // A listing whose reply nobody waits for, so the next one can reach the Archive during it
    let list_and_leave = || {
        let id = archive.next_correlation_id();
        assert!(archive.proxy().list_recordings(id, 0, i32::MAX));
    };
    let error = eventually("a refused listing", || {
        list_and_leave();
        archive.list_recordings_fn(0, i32::MAX, |_| {}).err()
    });
    assert_eq!(error.code, AeronArchiveErrorCode::ActiveListing, "{error}");

    // The same on a poller, which a loop uses
    let consumer = Handler::new(|_: &AeronArchiveRecordingDescriptor| {});
    let mut poller = AeronArchiveRecordingDescriptorPoller::new(archive, 10, &consumer).unwrap();
    let error = eventually("a refused listing", || {
        list_and_leave();
        let id = archive.next_correlation_id();
        poller.reset(id, i32::MAX, &consumer);
        assert!(archive.proxy().list_recordings(id, 0, i32::MAX));
        eventually("the Archive's answer", || match poller.poll() {
            Ok(_) => poller.is_dispatch_complete().then_some(None),
            Err(error) => Some(Some(error)),
        })
    });
    let code = error.native_code().map(AeronArchiveErrorCode::from_native_code);
    assert_eq!(code, Some(AeronArchiveErrorCode::ActiveListing), "{error}");
}
