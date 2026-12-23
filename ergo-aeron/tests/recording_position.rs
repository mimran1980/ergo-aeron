use ergo_aeron::testing::{RecordingProgressExt, RecordingWait};
use ergo_aeron::*;
use std::time::{Duration, Instant};

#[test]
fn recording_id_lookup_validates_the_counter_and_reads_its_key() {
    let directory = std::env::temp_dir().join(format!("ergo-aeron-recording-id-{}", Aeron::nano_clock()));
    let driver = ergo_aeron::testing::EmbeddedDriver::launch_with(|context| {
        context
            .set_dir(&directory.to_string_lossy().into_c_string())
            .map(|_| ())
    })
    .unwrap();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let reader = client.counters_reader();
    let timeout = Duration::from_secs(5);
    let mut counters = Vec::new();
    // Keep unrelated counters allocated before and between the recording counters.
    for recording_id in [0i64, 1234, i64::MAX] {
        let other = client.add_counter(42, &[], "unrelated", timeout).unwrap();
        let other_id = other.get_constants().unwrap().counter_id();
        assert_eq!(RecordingPos::get_recording_id(&reader, other_id).unwrap_err().code, -1);
        counters.push(other);
        let mut key = [0u8; 16];
        key[..8].copy_from_slice(&recording_id.to_ne_bytes());
        key[8..12].copy_from_slice(&17i32.to_ne_bytes());
        let counter = client.add_counter(100, &key, "recording position", timeout).unwrap();
        let id = counter.get_constants().unwrap().counter_id();
        assert_eq!(RecordingPos::get_recording_id(&reader, id).unwrap(), recording_id);
        // A freed counter must no longer identify a recording.
        counter.close().unwrap();
        let deadline = Instant::now() + timeout;
        while reader.counter_record_state(id).unwrap() == AeronCounterState::Allocated {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(RecordingPos::get_recording_id(&reader, id).unwrap_err().code, -1);
    }
    for id in [-1, i32::MAX] {
        assert_eq!(RecordingPos::get_recording_id(&reader, id).unwrap_err().code, -1);
    }
}

#[test]
fn source_identity_is_bounded_by_the_caller_buffer() {
    let directory = std::env::temp_dir().join(format!("ergo-aeron-source-identity-{}", Aeron::nano_clock()));
    let driver = ergo_aeron::testing::EmbeddedDriver::launch_with(|context| {
        context
            .set_dir(&directory.to_string_lossy().into_c_string())
            .map(|_| ())
    })
    .unwrap();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let reader = client.counters_reader();
    let timeout = Duration::from_secs(5);
    let identity = b"127.0.0.1:40123";
    // Key layout: recording id, session id, source identity length, then the identity
    let mut key = vec![0u8; 16];
    key[..8].copy_from_slice(&7i64.to_ne_bytes());
    key[12..16].copy_from_slice(&(identity.len() as i32).to_ne_bytes());
    key.extend_from_slice(identity);
    let counter = client
        .add_counter(
            AeronCounterTypeId::ArchiveRecordingPosition.code(),
            &key,
            "recording position",
            timeout,
        )
        .unwrap();
    let id = counter.get_constants().unwrap().counter_id();

    let mut buffer = [0xAA; 64];
    let length = reader
        .aeron_archive_recording_pos_get_source_identity(id, &mut buffer)
        .unwrap();
    assert_eq!(&buffer[..length], identity);
    assert_eq!(buffer[length], 0);

    // A short buffer keeps the last byte for the NUL and leaves the rest untouched
    let mut short = [0xAA; 8];
    let length = reader
        .aeron_archive_recording_pos_get_source_identity(id, &mut short[..5])
        .unwrap();
    assert_eq!(length, 4);
    assert_eq!(&short[..5], b"127.\0");
    assert!(short[5..].iter().all(|&byte| byte == 0xAA));
    assert_eq!(
        reader
            .aeron_archive_recording_pos_get_source_identity(id, &mut [])
            .unwrap(),
        0
    );

    // Another counter type reads as an empty identity, an invalid id is an error
    let other = client.add_counter(42, &[], "unrelated", timeout).unwrap();
    let other_id = other.get_constants().unwrap().counter_id();
    assert_eq!(
        reader
            .aeron_archive_recording_pos_get_source_identity(other_id, &mut buffer)
            .unwrap(),
        0
    );
    let error = reader
        .aeron_archive_recording_pos_get_source_identity(-1, &mut buffer)
        .unwrap_err();
    assert_eq!(error.code, -1);
    assert_eq!(error.kind(), AeronErrorType::Native(22));
    assert_eq!(error.message(), None);
    let captured = error.capture_errmsg();
    // SAFETY: this clears only the calling thread's native error state.
    unsafe { bindings::aeron_err_clear() };
    assert!(
        captured
            .message()
            .unwrap()
            .contains("failed to read metadata for counter id -1")
    );
}

/// A recording position counter as the Archive allocates it, for an Archive-less driver
fn recording_counter(client: &Aeron, recording_id: i64, session_id: i32) -> AeronCounter {
    stream_counter(client, recording_id, session_id, 5, "aeron:ipc", 1)
}

/// [`recording_counter`] for a stream, with the label that the Archive writes
fn stream_counter(
    client: &Aeron,
    recording_id: i64,
    session_id: i32,
    stream_id: i32,
    channel: &str,
    archive_id: i64,
) -> AeronCounter {
    let mut key = [0u8; 24];
    key[..8].copy_from_slice(&recording_id.to_ne_bytes());
    key[8..12].copy_from_slice(&session_id.to_ne_bytes());
    // No source identity, so the Archive ID follows its length
    key[16..].copy_from_slice(&archive_id.to_ne_bytes());
    let label = format!("rec-pos: {recording_id} {session_id} {stream_id} {channel} - archiveId={archive_id}");
    client
        .add_counter(
            AeronCounterTypeId::ArchiveRecordingPosition.code(),
            &key,
            &label,
            Duration::from_secs(5),
        )
        .unwrap()
}

fn set_position(counter: &AeronCounter, position: i64) {
    counter
        .addr_atomic()
        .store(position, std::sync::atomic::Ordering::Release);
}

/// Programs that choose their session IDs can use one ID on several streams
#[test]
fn a_publication_reads_the_position_of_its_own_stream() {
    let driver = ergo_aeron::testing::EmbeddedDriver::launch().unwrap();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let publication = client
        .add_exclusive_publication(c"aeron:ipc?session-id=17|term-length=64k", 6, Duration::from_secs(5))
        .unwrap();

    let other_stream = stream_counter(&client, 1, 17, 5, "aeron:ipc", 1);
    set_position(&other_stream, 500);
    let error = publication.get_archive_position().unwrap_err();
    assert!(error.to_string().contains("no recording position counter"), "{error}");

    let first_archive = stream_counter(&client, 2, 17, 6, "aeron:ipc?alias=own", 1);
    set_position(&first_archive, 64);
    assert_eq!(publication.get_archive_position().unwrap(), 64);
    // A second Archive that records the same publication is no reason to fail
    let _second_archive = stream_counter(&client, 2, 17, 6, "aeron:ipc", 2);
    assert_eq!(publication.get_archive_position().unwrap(), 64);

    // The same IDs on another channel are another publication, and nothing here says which is meant
    let _other_channel = stream_counter(&client, 3, 17, 6, "aeron:udp?endpoint=localhost:9000", 1);
    let error = publication.get_archive_position().unwrap_err();
    assert!(error.to_string().contains("recordings 2 and 3"), "{error}");
}

fn wait_until_freed(reader: &AeronCountersReader<impl ResourceStorage<bindings::aeron_counters_reader_t>>, id: i32) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while reader.counter_record_state(id).unwrap() == AeronCounterState::Allocated {
        assert!(Instant::now() < deadline, "counter was not freed");
        std::thread::yield_now();
    }
}

#[test]
fn recording_progress_reports_the_position_and_stops_with_the_recording() {
    let directory = std::env::temp_dir().join(format!("ergo-aeron-progress-{}", Aeron::nano_clock()));
    let driver = ergo_aeron::testing::EmbeddedDriver::launch_with(|context| {
        context
            .set_dir(&directory.to_string_lossy().into_c_string())
            .map(|_| ())
    })
    .unwrap();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let soon = || Instant::now() + Duration::from_millis(100);

    // A lookup before the Archive allocates the counter finds none
    let counters = client.counters_reader();
    assert_eq!(RecordingPos::find_counter_id_by_session(&counters, 17, None), None);
    assert!(RecordingProgress::new(&client, -1).is_err());
    let counter = recording_counter(&client, 7, 17);
    let id = counter.get_constants().unwrap().counter_id();
    let progress = RecordingProgress::new(&client, id).unwrap();
    assert_eq!(progress.recording_id(), 7);
    assert_eq!(progress.check().unwrap(), RecordingState::Recording(0));

    counter.addr_atomic().store(100, std::sync::atomic::Ordering::Release);
    assert_eq!(progress.check().unwrap(), RecordingState::Recording(100));
    assert_eq!(progress.wait_until(100, soon()).unwrap(), RecordingWait::Reached(100));
    assert_eq!(progress.wait_until(101, soon()).unwrap(), RecordingWait::TimedOut(100));

    counter.close().unwrap();
    wait_until_freed(&client.counters_reader(), id);
    assert_eq!(progress.check().unwrap(), RecordingState::Stopped);
    assert_eq!(progress.wait_until(101, soon()).unwrap(), RecordingWait::Stopped);
}

#[test]
fn recording_progress_notices_a_counter_reused_by_another_recording() {
    let directory = std::env::temp_dir().join(format!("ergo-aeron-progress-reuse-{}", Aeron::nano_clock()));
    let driver = ergo_aeron::testing::EmbeddedDriver::launch_with(|context| {
        context
            .set_dir(&directory.to_string_lossy().into_c_string())
            .and_then(|_| context.set_counters_free_to_reuse_timeout_ns(0))
            .map(|_| ())
    })
    .unwrap();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let soon = || Instant::now() + Duration::from_millis(100);

    let first = recording_counter(&client, 7, 17);
    let first_id = first.get_constants().unwrap().counter_id();
    let progress = RecordingProgress::resolve(&client, None, 17, soon()).unwrap();
    first.close().unwrap();
    wait_until_freed(&client.counters_reader(), first_id);

    let second = recording_counter(&client, 8, 18);
    assert_eq!(second.get_constants().unwrap().counter_id(), first_id);
    assert_eq!(progress.check().unwrap(), RecordingState::CounterReplaced);
    assert_eq!(progress.wait_until(1, soon()).unwrap(), RecordingWait::CounterReplaced);
}

/// A check can read the counter's state just before the driver frees it and the key just after.
/// This test clears the key as the driver does, so that every run takes that path.
#[test]
fn recording_progress_does_not_take_a_cleared_key_for_a_reused_counter() {
    let directory = std::env::temp_dir().join(format!("ergo-aeron-progress-key-{}", Aeron::nano_clock()));
    let driver = ergo_aeron::testing::EmbeddedDriver::launch_with(|context| {
        context
            .set_dir(&directory.to_string_lossy().into_c_string())
            .map(|_| ())
    })
    .unwrap();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);

    let counter = recording_counter(&client, 7, 17);
    counter.addr_atomic().store(100, std::sync::atomic::Ordering::Release);
    let progress = RecordingProgress::resolve(&client, None, 17, deadline).unwrap();
    let id = counter.get_constants().unwrap().counter_id();
    let reader = client.counters_reader();
    let mut key = std::ptr::null_mut();
    // SAFETY: the client's counter mapping is writable, and the driver writes the 112-byte key of
    // an allocated counter only when it frees it, which this test asks for afterwards.
    unsafe {
        assert_eq!(
            bindings::aeron_counters_reader_metadata_key(reader.get_inner(), id, &mut key),
            0
        );
        key.write_bytes(0, 112);
    }
    assert_eq!(progress.check().unwrap(), RecordingState::Recording(100));

    counter.close().unwrap();
    wait_until_freed(&reader, id);
    assert_eq!(progress.check().unwrap(), RecordingState::Stopped);
}

/// The driver frees a stopped recording's counter in steps. A check that lands between two of them
/// must not take the stop for a reuse, as `free_to_reuse_timeout` keeps the counter unused here.
#[test]
fn recording_progress_never_reports_a_plain_stop_as_a_reused_counter() {
    let directory = std::env::temp_dir().join(format!("ergo-aeron-progress-stop-{}", Aeron::nano_clock()));
    let driver = ergo_aeron::testing::EmbeddedDriver::launch_with(|context| {
        context
            .set_dir(&directory.to_string_lossy().into_c_string())
            .and_then(|_| context.set_counters_free_to_reuse_timeout_ns(3_600_000_000_000))
            .map(|_| ())
    })
    .unwrap();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let mut ends = std::collections::BTreeMap::new();
    for recording_id in 1..=50 {
        let counter = recording_counter(&client, recording_id, 17);
        let deadline = Instant::now() + Duration::from_secs(5);
        let progress = RecordingProgress::resolve_recording(&client, None, recording_id, deadline).unwrap();
        counter.close().unwrap();
        let end = loop {
            match progress.check().unwrap() {
                RecordingState::Recording(_) => assert!(Instant::now() < deadline, "the counter was not freed"),
                end => break format!("{end:?}"),
            }
        };
        *ends.entry(end).or_insert(0) += 1;
    }
    assert_eq!(ends, [("Stopped".to_owned(), 50)].into());
}

#[test]
fn recording_progress_gives_up_when_no_recording_counter_appears() {
    let directory = std::env::temp_dir().join(format!("ergo-aeron-progress-none-{}", Aeron::nano_clock()));
    let driver = ergo_aeron::testing::EmbeddedDriver::launch_with(|context| {
        context
            .set_dir(&directory.to_string_lossy().into_c_string())
            .map(|_| ())
    })
    .unwrap();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let deadline = Instant::now() + Duration::from_millis(50);
    let error = RecordingProgress::resolve(&client, None, 99, deadline).unwrap_err();
    assert_eq!(error.kind(), AeronErrorType::TimedOut);
    assert_eq!(
        error.message(),
        Some("no recording position counter for session 99 before the deadline")
    );
}

#[test]
fn recording_progress_notices_a_counter_reused_by_the_same_recording_id() {
    let directory = std::env::temp_dir().join(format!("ergo-aeron-progress-same-id-{}", Aeron::nano_clock()));
    let driver = ergo_aeron::testing::EmbeddedDriver::launch_with(|context| {
        context
            .set_dir(&directory.to_string_lossy().into_c_string())
            .and_then(|_| context.set_counters_free_to_reuse_timeout_ns(0))
            .map(|_| ())
    })
    .unwrap();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let soon = || Instant::now() + Duration::from_millis(100);

    let first = recording_counter(&client, 7, 17);
    let first_id = first.get_constants().unwrap().counter_id();
    let progress = RecordingProgress::resolve(&client, None, 17, soon()).unwrap();
    first.close().unwrap();
    wait_until_freed(&client.counters_reader(), first_id);

    // Another Archive on the same driver numbers its recordings from the same start
    let second = recording_counter(&client, 7, 18);
    assert_eq!(second.get_constants().unwrap().counter_id(), first_id);
    assert_eq!(progress.check().unwrap(), RecordingState::CounterReplaced);
    assert_eq!(progress.wait_until(1, soon()).unwrap(), RecordingWait::CounterReplaced);
}

#[test]
fn recording_progress_resolves_one_of_two_recordings_with_the_same_session_id() {
    let directory = std::env::temp_dir().join(format!("ergo-aeron-progress-by-recording-{}", Aeron::nano_clock()));
    let driver = ergo_aeron::testing::EmbeddedDriver::launch_with(|context| {
        context
            .set_dir(&directory.to_string_lossy().into_c_string())
            .map(|_| ())
    })
    .unwrap();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let any_archive = None;
    let soon = || Instant::now() + Duration::from_millis(100);

    let first = recording_counter(&client, 7, 17);
    let second = recording_counter(&client, 8, 17);
    second.addr_atomic().store(50, std::sync::atomic::Ordering::Release);

    let by_session = RecordingProgress::resolve(&client, any_archive, 17, soon()).unwrap();
    assert_eq!(by_session.recording_id(), 7);
    let by_recording = RecordingProgress::resolve_recording(&client, any_archive, 8, soon()).unwrap();
    assert_eq!(by_recording.recording_id(), 8);
    assert_eq!(by_recording.check().unwrap(), RecordingState::Recording(50));
    assert!(RecordingProgress::resolve_recording(&client, any_archive, 9, Instant::now()).is_err());
    drop(first);
}

#[test]
fn recording_progress_waits_keep_an_agent_invoker_client_alive() {
    let directory = std::env::temp_dir().join(format!("ergo-aeron-progress-invoker-{}", Aeron::nano_clock()));
    let driver = ergo_aeron::testing::EmbeddedDriver::launch_with(|context| {
        context.set_dir(&directory.to_string_lossy().into_c_string())?;
        context.set_timer_interval_ns(50_000_000)?;
        // A busy host can pause a client's conductor for some 100 ms, and must not end it here
        context.set_client_liveness_timeout_ns(1_000_000_000)?;
        Ok(())
    })
    .unwrap();
    let helper_context = AeronContext::new().unwrap();
    helper_context.set_dir(&driver.dir().into_c_string()).unwrap();
    helper_context.set_keepalive_interval_ns(50_000_000).unwrap();
    let helper = Aeron::new(&helper_context).unwrap();
    helper.start().unwrap();
    let context = AeronContext::new().unwrap();
    context.set_dir(&driver.dir().into_c_string()).unwrap();
    context.set_keepalive_interval_ns(50_000_000).unwrap();
    // SAFETY: the client, the waits and every close stay on this thread.
    unsafe { context.set_use_conductor_agent_invoker(true).unwrap() };
    let invoker_client = Aeron::new(&context).unwrap();
    invoker_client.start().unwrap();
    let own = invoker_client
        .add_counter(42, &[], "owned by the invoker client", Duration::from_secs(5))
        .unwrap();
    let own_id = own.get_constants().unwrap().counter_id();
    let any_archive = None;

    // Without keepalives the driver frees the client's counters after 1 s
    assert!(
        RecordingProgress::resolve(
            &invoker_client,
            any_archive,
            99,
            Instant::now() + Duration::from_secs(2)
        )
        .is_err()
    );
    assert_eq!(
        helper.counters_reader().counter_record_state(own_id).unwrap(),
        AeronCounterState::Allocated
    );

    let counter = recording_counter(&helper, 7, 17);
    let progress = RecordingProgress::resolve(
        &invoker_client,
        any_archive,
        17,
        Instant::now() + Duration::from_secs(1),
    )
    .unwrap();
    assert_eq!(
        progress.wait_until(1, Instant::now() + Duration::from_secs(2)).unwrap(),
        RecordingWait::TimedOut(0)
    );
    assert_eq!(
        helper.counters_reader().counter_record_state(own_id).unwrap(),
        AeronCounterState::Allocated
    );
    drop(counter);
}
