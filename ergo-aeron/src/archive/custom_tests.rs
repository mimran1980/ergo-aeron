//! Tests that use the native library or an embedded driver, without a Java Archive.
use super::*;

#[test]
#[cfg_attr(feature = "backtrace", ignore = "backtrace allocates on each AeronCError")]
fn source_identity_errors_do_not_allocate_on_the_rust_heap() -> Result<(), Box<dyn std::error::Error>> {
    let driver = ergo_aeron::testing::EmbeddedDriver::launch()?;
    let client = Aeron::connect_dir(driver.dir())?;
    let reader = client.counters_reader();
    let mut destination = [0xAA; 16];
    // Warm Aeron's per-thread error state before counting Rust allocations.
    assert!(
        reader
            .aeron_archive_recording_pos_get_source_identity(-1, &mut destination)
            .is_err()
    );
    crate::test_alloc::assert_no_heap_allocation(|| {
        for counter_id in [-1, i32::MAX] {
            let error = reader
                .aeron_archive_recording_pos_get_source_identity(counter_id, &mut destination)
                .unwrap_err();
            assert_eq!((error.code, error.kind()), (-1, AeronErrorType::Native(22)));
            assert_eq!(error.message(), None);
            error.with_last_err_message(|message| assert!(message.contains("failed to read metadata for counter id")));
            assert_eq!(destination, [0xAA; 16]);
        }
    });
    Ok(())
}

#[test]
fn replay_queries_and_copy_use_native_fields_without_allocating() {
    let expected = aeron_archive_replay_params_t {
        bounding_limit_counter_id: 17,
        file_io_max_length: 4096,
        position: 64,
        length: 1024,
        replay_token: 555,
        subscription_registration_id: 777,
    };
    let source = AeronArchiveReplayParams::from_native(expected);
    let destination = AeronArchiveReplayParams::from_native(aeron_archive_replay_params_t::default());
    let check_fields = |params: &AeronArchiveReplayParams<Inline<aeron_archive_replay_params_t>>| {
        assert_eq!(params.bounding_limit_counter_id(), expected.bounding_limit_counter_id);
        assert_eq!(params.file_io_max_length(), expected.file_io_max_length);
        assert_eq!(params.position(), expected.position);
        assert_eq!(params.length(), expected.length);
        assert_eq!(params.replay_token(), expected.replay_token);
        assert_eq!(
            params.subscription_registration_id(),
            expected.subscription_registration_id
        );
    };
    crate::test_alloc::assert_no_heap_allocation(|| {
        destination.init().unwrap();
        assert!(!destination.is_bounded());
        assert_eq!(destination.bounding_limit_counter_id(), AERON_NULL_COUNTER_ID);
        assert!(source.is_bounded());
        destination.copy_from(&source.as_ref()).unwrap();
        assert!(destination.is_bounded());
        check_fields(&destination);
        check_fields(&source);
        destination.copy_from(&destination.as_ref()).unwrap();
        check_fields(&destination);
        destination.init().unwrap();
        assert!(!destination.is_bounded());
        assert!(source.is_bounded());
    });
}

#[test]
fn archive_protocol_versions_match_the_native_configuration() {
    crate::test_alloc::assert_no_heap_allocation(|| {
        let version = AeronArchive::semantic_version();
        assert_eq!(
            Aeron::semantic_version_major(version) as u32,
            AERON_ARCHIVE_MAJOR_VERSION
        );
        assert_eq!(
            Aeron::semantic_version_minor(version) as u32,
            AERON_ARCHIVE_MINOR_VERSION
        );
        assert_eq!(
            Aeron::semantic_version_patch(version) as u32,
            AERON_ARCHIVE_PATCH_VERSION
        );
        let supported = AeronArchive::protocol_version_with_archive_id();
        assert!(supported > 0 && supported <= version);
        assert_eq!(
            SourceLocation::Local,
            aeron_archive_source_location_t::AERON_ARCHIVE_SOURCE_LOCATION_LOCAL
        );
        assert_eq!(
            AeronArchiveClientRecordingSignal::Start,
            aeron_archive_client_recording_signal_t::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_START
        );
    });
}

#[test]
fn credentials_text_uses_its_length_without_allocating_or_reading_a_terminator() {
    for bytes in [
        b"abc".as_slice(),
        b"a\0b".as_slice(),
        b"\xff".as_slice(),
        b"".as_slice(),
    ] {
        let native = aeron_archive_encoded_credentials_t {
            data: bytes.as_ptr().cast(),
            length: bytes.len() as u32,
        };
        // SAFETY: bytes stays alive and unchanged until credentials is dropped.
        let credentials = unsafe { AeronArchiveEncodedCredentials::from_native(native) };
        crate::test_alloc::assert_no_heap_allocation(|| {
            assert_eq!(credentials.data(), bytes);
            assert_eq!(credentials.data().as_ptr(), bytes.as_ptr());
        });
    }
}

#[test]
fn context_channel_borrows_do_not_allocate_or_copy() -> Result<(), Box<dyn std::error::Error>> {
    let context = AeronArchiveContext::new()?;
    context.set_control_response_channel(c"aeron:ipc")?;
    context.set_control_request_channel(c"aeron:ipc?term-length=64k")?;
    let owned = context.get_control_response_channel_owned();
    let owned_request = context.get_control_request_channel_owned();
    crate::test_alloc::assert_no_heap_allocation(|| {
        for _ in 0..100 {
            // SAFETY: this test keeps the context alive and does not change it
            // or start an Archive connection while these borrows are in use.
            unsafe {
                let response =
                    std::ffi::CStr::from_ptr(aeron_archive_context_get_control_response_channel(context.get_inner()))
                        .to_bytes();
                let request =
                    std::ffi::CStr::from_ptr(aeron_archive_context_get_control_request_channel(context.get_inner()))
                        .to_bytes();
                assert_ne!(owned.as_ptr(), response.as_ptr());
                assert_ne!(owned_request.as_ptr(), request.as_ptr());
                assert_eq!(response, b"aeron:ipc");
                assert_eq!(request, b"aeron:ipc?term-length=64k");
                assert_eq!(
                    response.as_ptr(),
                    aeron_archive_context_get_control_response_channel(context.get_inner()).cast::<u8>()
                );
                assert_eq!(
                    context
                        .get_inner_ref()
                        .control_response_channel
                        .cast::<u8>()
                        .cast_const(),
                    response.as_ptr()
                );
            }
        }
    });
    context.set_control_response_channel(c"aeron:udp?endpoint=localhost:0")?;
    context.set_control_request_channel(c"aeron:ipc")?;
    context.set_recording_events_channel(c"aeron:ipc?term-length=64k")?;
    assert_eq!(owned, "aeron:ipc");
    assert_eq!(owned_request, "aeron:ipc?term-length=64k");
    assert_eq!(
        context.get_control_response_channel_owned(),
        "aeron:udp?endpoint=localhost:0"
    );
    assert_eq!(context.get_control_request_channel_owned(), "aeron:ipc");
    assert_eq!(
        context.get_recording_events_channel_owned(),
        "aeron:ipc?term-length=64k"
    );
    Ok(())
}

#[test]
fn recording_descriptor_text_borrows_callback_storage_without_allocating() {
    let text = c"aeron:ipc";
    let mut native = aeron_archive_recording_descriptor_t::default();
    native.stripped_channel = text.as_ptr().cast_mut();
    native.original_channel = text.as_ptr().cast_mut();
    native.source_identity = text.as_ptr().cast_mut();
    native.stripped_channel_length = text.to_bytes().len();
    native.original_channel_length = text.to_bytes().len();
    native.source_identity_length = text.to_bytes().len();
    // SAFETY: all text points to a static C string and each length is valid.
    let descriptor = unsafe { AeronArchiveRecordingDescriptor::from_native(native) };
    crate::test_alloc::assert_no_heap_allocation(|| {
        let stripped: &str = descriptor.stripped_channel();
        let original: &str = descriptor.original_channel();
        let source: &str = descriptor.source_identity();
        assert_eq!((stripped, original, source), ("aeron:ipc", "aeron:ipc", "aeron:ipc"));
        assert_eq!(original.as_ptr(), text.as_ptr().cast::<u8>());
    });
}

#[test]
fn credentials_supplier_without_callbacks_returns_none() -> Result<(), AeronCError> {
    let context = AeronArchiveContext::new()?;
    let supplier = super::credentials_tests::supplier_of(&context);
    let challenge = AeronArchiveEncodedCredentials::new_zeroed_on_heap();
    assert!(supplier.encoded_credentials().is_none());
    assert!(supplier.on_challenge(&challenge).is_none());
    Ok(())
}

/// Aeron frees the initial credentials a supplier did not give with a null pointer
#[test]
fn raw_credentials_free_handler_gets_none_for_null_credentials() -> Result<(), AeronCError> {
    let context = AeronArchiveContext::new()?;
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorder = seen.clone();
    let on_free =
        move |credentials: Option<&AeronArchiveEncodedCredentials<Borrowed<aeron_archive_encoded_credentials_t>>>| {
            recorder.lock().unwrap().push(credentials.is_some());
        };
    // SAFETY: the supplier has no `encoded_credentials` or `on_challenge` callback
    unsafe { context.set_credentials_supplier(None, None, Some(on_free))? };
    let supplier = super::credentials_tests::supplier_of(&context);
    // SAFETY: C passes the pointer to the handler, which only checks it for null
    unsafe { aeron_archive_credentials_supplier_on_free(supplier.get_inner(), std::ptr::null_mut()) };
    assert_eq!(*seen.lock().unwrap(), [false]);
    Ok(())
}

/// C null-checks every callback of a zeroed supplier and listener, so both zeroed constructors are safe
#[test]
fn zeroed_supplier_and_listener_have_absent_callbacks() {
    let challenge = AeronArchiveEncodedCredentials::new_zeroed_on_heap();
    macro_rules! check_supplier {
        ($supplier:expr) => {
            let supplier = $supplier;
            assert!(supplier.encoded_credentials().is_none());
            assert!(supplier.on_challenge(&challenge).is_none());
            // SAFETY: the zeroed supplier has no `on_free`, so C does nothing
            unsafe { supplier.on_free(&challenge) };
        };
    }
    check_supplier!(AeronArchiveCredentialsSupplier::new_zeroed_on_heap());
    check_supplier!(AeronArchiveCredentialsSupplier::new_zeroed_on_stack());
    let heap = AeronArchivePersistentSubscriptionListener::new_zeroed_on_heap();
    let stack = AeronArchivePersistentSubscriptionListener::new_zeroed_on_stack();
    assert!(heap.on_live_joined().is_none() && heap.on_live_left().is_none() && heap.on_error().is_none());
    assert!(stack.on_live_joined().is_none() && stack.on_live_left().is_none() && stack.on_error().is_none());
}

/// C calls Aeron's own function, and only Rust frees its state: after `conclude`, after a closure
/// replaces the strategy, and when a persistent subscription's copy outlives the context
#[test]
fn a_native_idle_strategy_runs_directly_and_has_one_owner() -> Result<(), AeronCError> {
    type Idle = unsafe extern "C" fn(*mut std::ffi::c_void, i32);
    let driver = ergo_aeron::testing::EmbeddedDriver::launch()?;
    let sleep = Duration::from_millis(20);
    let context = AeronArchiveContext::with_idle_strategy(NativeIdleStrategy::Sleeping(sleep))?;
    let dir = driver.dir().into_c_string();
    // SAFETY: the context is live and C copies the text.
    unsafe { aeron_archive_context_set_aeron_directory_name(context.get_inner(), dir.as_ptr()) };
    context.set_control_request_channel(c"aeron:ipc")?;
    context.set_control_response_channel(c"aeron:ipc")?;
    // SAFETY: the context is live.
    AeronCError::check_status(unsafe { aeron_archive_context_conclude(context.get_inner()) })?;

    let subscription_context = AeronArchivePersistentSubscriptionContext::new()?;
    subscription_context.set_archive_context(&context)?;
    let copy = subscription_context
        .inner
        .get_handle_dependency::<AeronArchiveContext>()
        .unwrap();
    for context in [&context, &copy] {
        // SAFETY: the context is live and has a strategy. An archive call waits through this function.
        unsafe {
            let raw = &*context.get_inner();
            let function = raw.idle_strategy_func.unwrap();
            assert!(std::ptr::fn_addr_eq(
                function,
                aeron_idle_strategy_sleeping_idle as Idle
            ));
            assert!(!raw.owns_idle_strategy);
            let start = std::time::Instant::now();
            aeron_archive_context_idle(context.get_inner());
            // A Windows timer can end a little early, because it counts from the last clock tick
            let least = if cfg!(windows) { sleep / 2 } else { sleep };
            assert!(start.elapsed() >= least, "{:?}", start.elapsed());
        }
    }

    let calls = std::rc::Rc::new(std::cell::Cell::new(0));
    let counted = calls.clone();
    context.set_idle_strategy(Some(move |_: i32| counted.set(counted.get() + 1)))?;
    // SAFETY: the context is live and has a strategy.
    unsafe { aeron_archive_context_idle(context.get_inner()) };
    assert_eq!(calls.get(), 1);

    drop(context);
    // SAFETY: the copy is live, and keeps the state that it shares with the dropped context.
    unsafe { aeron_archive_context_idle(copy.get_inner()) };
    Ok(())
}

#[test]
fn persistent_subscription_copy_does_not_inherit_native_ownership() -> Result<(), Box<dyn std::error::Error>> {
    use ergo_aeron::testing::EmbeddedDriver;

    let driver = EmbeddedDriver::launch()?;
    let source = AeronArchiveContext::new()?;
    let dir = driver.dir().into_c_string();
    // SAFETY: the context is live and C copies the text.
    unsafe { aeron_archive_context_set_aeron_directory_name(source.get_inner(), dir.as_ptr()) };
    source.set_control_request_channel(c"aeron:ipc")?;
    source.set_control_response_channel(c"aeron:ipc")?;
    // SAFETY: the context is live.
    AeronCError::check_status(unsafe { aeron_archive_context_conclude(source.get_inner()) })?;
    let source_owner = ResourceRef::downgrade(source.inner.as_owned().unwrap());
    // Native conclusion creates both a client and a backoff idle strategy for this context.
    assert!(source.get_owns_aeron_client());
    assert!(unsafe { (*source.get_inner()).owns_idle_strategy });

    let subscription_context = AeronArchivePersistentSubscriptionContext::new()?;
    subscription_context.set_archive_context(&source)?;
    let copy = subscription_context
        .inner
        .get_handle_dependency::<AeronArchiveContext>()
        .unwrap();
    assert!(!copy.get_owns_aeron_client());
    let native_copy = unsafe { &*copy.get_inner() };
    assert!(native_copy.aeron.is_null());
    assert!(native_copy.idle_strategy_func.is_none());
    assert!(native_copy.idle_strategy_state.is_null());

    drop(source);
    assert!(source_owner.upgrade().is_some());
    drop(copy);
    drop(subscription_context);
    assert!(source_owner.upgrade().is_none());
    Ok(())
}

#[test]
fn archive_resource_errors_only_classify_storage_and_session_limits() {
    for (code, expected) in [
        (200, false),
        (203, false),
        (207, true),
        (208, true),
        (205, false),
        (211, true),
        (216, false),
        (999, false),
    ] {
        assert_eq!(AeronArchiveErrorCode::from_code(code).is_resource_exhausted(), expected);
    }
}

#[test]
fn archive_errors_keep_their_native_code_through_question_mark() {
    // The archive proxy reports "too many retries" under back-pressure as a generic -1.
    let err: AeronCError = AeronArchiveError::with_message(-1, "too many retries").into();
    assert_eq!(err.native_code(), Some(-1));
    assert_ne!(err.kind(), AeronErrorType::Validation);
    assert!(!err.kind().is_unrecoverable());
    assert_eq!(err.message(), Some("too many retries"));
}

#[test]
fn replay_builder_defaults_match_native_defaults_except_the_limit() -> Result<(), AeronCError> {
    let mut native = aeron_archive_replay_params_t::default();
    // SAFETY: native init writes only to this live params struct.
    assert_eq!(unsafe { aeron_archive_replay_params_init(&mut native) }, 0);
    // The native default follows a live recording; the builder stops at what is recorded
    // (ARCHIVE_REPLAY_ALL_AND_STOP in aeron_archive.h)
    native.length = -2;
    let params = AeronArchiveReplayParams::builder().build()?;
    assert_eq!(*params.get_inner_ref(), native);
    Ok(())
}

#[test]
fn default_replay_params_are_what_c_init_gives() {
    let mut native = aeron_archive_replay_params_t::default();
    // SAFETY: native init writes only to this live params struct.
    assert_eq!(unsafe { aeron_archive_replay_params_init(&mut native) }, 0);
    assert_eq!(*AeronArchiveReplayParams::default().get_inner_ref(), native);
}

#[test]
fn replay_limits_map_to_the_native_length() -> Result<(), AeronCError> {
    let length = |limit| {
        AeronArchiveReplayParams::builder()
            .limit(limit)
            .build()
            .map(|p| p.length())
    };
    assert_eq!(length(ReplayLimit::Available)?, -2);
    assert_eq!(length(ReplayLimit::FollowLive)?, -1);
    assert_eq!(length(ReplayLimit::Bytes(4096))?, 4096);
    // Negative lengths are the native follow and stop markers, not byte counts
    assert!(length(ReplayLimit::Bytes(-1)).is_err());
    assert_eq!(ReplayLimit::default(), ReplayLimit::Available);
    Ok(())
}

#[test]
fn replay_of_zero_bytes_is_rejected() {
    // Aeron starts a zero-length replay of a non-empty recording that never advances or ends
    assert!(
        AeronArchiveReplayParams::builder()
            .limit(ReplayLimit::Bytes(0))
            .build()
            .is_err()
    );
}

#[test]
fn replay_builder_sets_every_field() -> Result<(), AeronCError> {
    let params = AeronArchiveReplayParams::builder()
        .position(128)
        .limit(ReplayLimit::Bytes(4096))
        .bounded_by(3)
        .file_io_max_length(8192)
        .replay_token(7)
        .subscription_registration_id(11)
        .build()?;
    assert_eq!(params.position(), 128);
    assert_eq!(params.length(), 4096);
    assert_eq!(params.bounding_limit_counter_id(), 3);
    assert_eq!(params.file_io_max_length(), 8192);
    assert_eq!(params.replay_token(), 7);
    assert_eq!(params.subscription_registration_id(), 11);
    Ok(())
}

#[test]
fn replication_builder_defaults_match_native_defaults() -> Result<(), AeronCError> {
    let mut native = aeron_archive_replication_params_t::default();
    // SAFETY: native init writes only to this live params struct.
    assert_eq!(unsafe { aeron_archive_replication_params_init(&mut native) }, 0);
    let params = AeronArchiveReplicationParams::builder().build()?;
    assert_eq!(params.stop_position(), native.stop_position);
    assert_eq!(params.dst_recording_id(), native.dst_recording_id);
    assert_eq!(params.channel_tag_id(), native.channel_tag_id);
    assert_eq!(params.subscription_tag_id(), native.subscription_tag_id);
    assert_eq!(params.file_io_max_length(), native.file_io_max_length);
    assert_eq!(params.replication_session_id(), native.replication_session_id);
    assert_eq!(params.live_destination(), "");
    assert_eq!(params.replication_channel(), "");
    assert_eq!(params.src_response_channel(), "");
    assert!(params.encoded_credentials().is_none());
    let empty = AeronArchiveReplicationParams::builder()
        .encoded_credentials(b"")
        .build()?;
    assert_eq!(empty.encoded_credentials().unwrap().length(), 0);
    // SAFETY: the plain copy points to nothing.
    let unset = unsafe { AeronArchiveReplicationParams::from_native(native) };
    assert!(unset.encoded_credentials().is_none());
    Ok(())
}

#[test]
fn replication_params_clone_retains_strings_and_credentials_after_builder_owner_drops() -> Result<(), AeronCError> {
    let owned = AeronArchiveReplicationParams::builder()
        .stop_position(4096)
        .extend_recording(17)
        .live_destination(&String::from("aeron:udp?endpoint=127.0.0.1:4040"))
        .replication_channel(&String::from("aeron:ipc"))
        .src_response_channel(&String::from("aeron:udp?control-mode=response"))
        .channel_tag_id(31)
        .subscription_tag_id(32)
        .file_io_max_length(65536)
        .replication_session_id(9)
        .encoded_credentials(b"not text: \xff\0")
        .build()?;
    let params = AeronArchiveReplicationParams::clone(&owned);
    let owner = params.inner.as_owned().unwrap();
    assert_eq!(
        owner.dependency_len(),
        4,
        "the params owner retains its three strings and the credentials"
    );
    drop(owned);
    assert_eq!(params.stop_position(), 4096);
    assert_eq!(params.dst_recording_id(), 17);
    assert_eq!(params.channel_tag_id(), 31);
    assert_eq!(params.subscription_tag_id(), 32);
    assert_eq!(params.file_io_max_length(), 65536);
    assert_eq!(params.replication_session_id(), 9);
    assert_eq!(params.live_destination(), "aeron:udp?endpoint=127.0.0.1:4040");
    assert_eq!(params.replication_channel(), "aeron:ipc");
    assert_eq!(params.src_response_channel(), "aeron:udp?control-mode=response");
    let credentials = params.encoded_credentials().unwrap();
    assert_eq!(credentials.data(), b"not text: \xff\0");
    Ok(())
}

#[test]
fn replication_builder_rejects_embedded_nuls_in_each_string() {
    for builder in [
        AeronArchiveReplicationParams::builder().live_destination("bad\0value"),
        AeronArchiveReplicationParams::builder().replication_channel("bad\0value"),
        AeronArchiveReplicationParams::builder().src_response_channel("bad\0value"),
    ] {
        assert!(builder.build().is_err());
    }
}

#[test]
fn recording_signal_names_known_codes_and_keeps_unknown_ones() {
    let signal = AeronArchiveRecordingSignal::default();
    let read = |code| {
        // SAFETY: this test has exclusive access to a scalar-only owned struct.
        unsafe { signal.get_inner_mut().recording_signal_code = code };
        signal.signal()
    };
    for (code, expected) in [
        (0, RecordingSignal::Start),
        (1, RecordingSignal::Stop),
        (2, RecordingSignal::Extend),
        (3, RecordingSignal::Replicate),
        (4, RecordingSignal::Merge),
        (5, RecordingSignal::Sync),
        (6, RecordingSignal::Delete),
        (7, RecordingSignal::ReplicateEnd),
        (8, RecordingSignal::Unknown(8)),
        (i32::MAX, RecordingSignal::Unknown(i32::MAX)),
        (-1, RecordingSignal::Unknown(-1)),
    ] {
        assert_eq!(read(code), Some(expected));
        assert_eq!(expected.code(), code);
    }
    let none = AeronArchiveClientRecordingSignal::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_NULL_VALUE;
    assert_eq!(read(none.into()), None);
}

/// A replay's image has the low 32 bits of the id, which can be negative
#[test]
fn archive_ids_keep_the_whole_number() {
    let replay = ReplaySessionId::from(0x0000_0007_FFFF_FFFE);
    assert_eq!(replay.image_session_id(), -2);
    assert_eq!(i64::from(replay), 0x0000_0007_FFFF_FFFE);
    assert_eq!(RecordingSubscriptionId::from(-5).get(), -5);
}

#[test]
fn native_archive_enums_convert_known_values_and_preserve_unknown_values() {
    use aeron_archive_client_recording_signal_en::*;
    for (code, expected) in [
        (0, AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_START),
        (1, AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_STOP),
        (2, AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_EXTEND),
        (3, AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_REPLICATE),
        (4, AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_MERGE),
        (5, AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_SYNC),
        (6, AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_DELETE),
        (7, AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_REPLICATE_END),
        (i32::MIN, AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_NULL_VALUE),
    ] {
        assert_eq!(aeron_archive_client_recording_signal_t::try_from(code), Ok(expected));
        assert_eq!(i32::from(expected), code);
    }
    for code in [-1, 8, i32::MAX] {
        assert_eq!(aeron_archive_client_recording_signal_t::try_from(code), Err(code));
    }
    for (code, expected) in [
        (0, aeron_archive_source_location_en::AERON_ARCHIVE_SOURCE_LOCATION_LOCAL),
        (
            1,
            aeron_archive_source_location_en::AERON_ARCHIVE_SOURCE_LOCATION_REMOTE,
        ),
    ] {
        assert_eq!(aeron_archive_source_location_t::try_from(code), Ok(expected));
        assert_eq!(u32::from(expected), code);
    }
    for code in [2, u32::MAX] {
        assert_eq!(aeron_archive_source_location_t::try_from(code), Err(code));
    }
}

// Reset writes fields without reading the context or subscription. Zeroed test
// storage has no native close callback. These tests never poll.
macro_rules! descriptor_poller {
    ($test:ident, $poller:ident, $descriptor:ident, $field:ident, $clientd:ident, $count:ident) => {
        #[test]
        fn $test() -> Result<(), AeronCError> {
            use std::{cell::Cell, rc::Rc};
            let calls = Rc::new(Cell::new(0));
            let lifetime = Rc::downgrade(&calls);
            let handler = Handler::new({
                let calls = calls.clone();
                move |_: &$descriptor| calls.set(calls.get() + 1)
            });
            // SAFETY: reset only writes this struct. Its pointer fields stay unused.
            let poller = $poller::from_owned(CResource::owned_value(unsafe { std::mem::zeroed() }));
            poller.reset(23, 7, &handler);
            assert_eq!(unsafe { (*poller.get_inner()).$count }, 7);
            assert_eq!(unsafe { (*poller.get_inner()).correlation_id }, 23);
            drop(handler);
            drop(calls);
            assert!(lifetime.upgrade().is_some());
            // SAFETY: the callback does not read this descriptor's null pointer fields.
            let descriptor = unsafe { $descriptor::new_zeroed_on_heap() };
            // SAFETY: the poller retains the handler and this initialized descriptor lives through the callback.
            unsafe {
                let native = &*poller.get_inner();
                native.$field.unwrap()(descriptor.get_inner(), native.$clientd);
            }
            assert_eq!(lifetime.upgrade().unwrap().get(), 1);
            drop(poller);
            assert!(lifetime.upgrade().is_none());
            Ok(())
        }
    };
}

descriptor_poller!(
    recording_descriptor_poller_retains_its_consumer,
    AeronArchiveRecordingDescriptorPoller,
    AeronArchiveRecordingDescriptor,
    recording_descriptor_consumer,
    recording_descriptor_consumer_clientd,
    remaining_record_count
);
descriptor_poller!(
    subscription_descriptor_poller_retains_its_consumer,
    AeronArchiveRecordingSubscriptionDescriptorPoller,
    AeronArchiveRecordingSubscriptionDescriptor,
    recording_subscription_descriptor_consumer,
    recording_subscription_descriptor_consumer_clientd,
    remaining_subscription_count
);
