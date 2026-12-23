//! Native tests for custom helpers and generated URI setters.
use super::*;

#[test]
fn conductor_records_bounded_utf8_without_allocating() -> Result<(), &'static str> {
    let handler = ClientErrorHandler::<NoHandler> {
        latest: ResourceRef::new(LatestError::new()),
        user: None,
    };
    let prefix = "x".repeat(1023);
    let message = format!("{prefix}é");
    crate::test_alloc::assert_no_heap_allocation(|| handler.report(1000, &message));
    let first = handler.latest.read().ok_or("missing conductor error")?;
    handler.report(1001, "second");
    let second = handler.latest.read().ok_or("missing second error")?;
    assert_eq!(first.message(), Some(prefix.as_str()));
    assert_eq!(second.message(), Some("second"));
    assert_eq!(second.kind(), AeronErrorType::ClientErrorClientTimeout);
    // C reports each timeout twice, and only the second report has the code that names the cause
    for (code, cause, message) in [
        (
            AERON_CLIENT_ERROR_DRIVER_TIMEOUT,
            AeronErrorType::ClientErrorDriverTimeout,
            "MediaDriver keepalive: age=1200ms > timeout=1000ms",
        ),
        (
            AERON_CLIENT_ERROR_CONDUCTOR_SERVICE_TIMEOUT,
            AeronErrorType::ClientErrorConductorServiceTimeout,
            "service interval exceeded in ns: timeout=1000, interval=1200",
        ),
    ] {
        handler.report(0, message);
        let unnamed = handler.latest.read().ok_or("missing first report")?;
        assert_eq!(unnamed.kind(), AeronErrorType::ClientErrorClientIllegalState);
        assert_eq!(unnamed.message(), Some(message));
        handler.report(code, message);
        let named = handler.latest.read().ok_or("missing second report")?;
        assert_eq!(named.kind(), cause);
    }
    Ok(())
}

#[test]
fn publication_sentinels_do_not_allocate_or_read_a_native_cause() {
    crate::test_alloc::assert_no_heap_allocation(|| {
        for position in -5..=-1 {
            assert_eq!(
                AeronOfferError::from_native_position(position),
                AeronOfferError::from_position(position)
            );
        }
    });
}

#[test]
fn failed_handler_registration_retains_the_callback_until_client_cleanup() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    struct Watched(Arc<AtomicUsize>);
    impl Drop for Watched {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    impl AeronCloseClientCallback for Watched {
        fn handle_aeron_on_close_client(&mut self) {}
    }
    unsafe extern "C" fn reject_registration(_: *mut aeron_t, pair: *mut aeron_on_close_client_pair_t) -> i32 {
        // SAFETY: the native null-client check returns before submitting a command.
        unsafe { aeron_add_close_handler(std::ptr::null_mut(), pair) }
    }

    let driver = ergo_aeron::testing::EmbeddedDriver::launch().unwrap();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let dropped = Arc::new(AtomicUsize::new(0));
    let pair = AeronCloseClientPair::new(Some(&SharedHandler::new_shared(Watched(dropped.clone())))).unwrap();
    // SAFETY: the native validation error cannot leave a command queued.
    let result = unsafe { client.update_client_handler(&pair, true, "reject_registration", reject_registration) };
    assert!(result.is_err());
    drop(pair);
    assert_eq!(dropped.load(Ordering::SeqCst), 0);
    drop(client);
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
}

#[test]
fn publication_error_copy_keeps_the_full_frame_after_the_source_drops() {
    #[repr(C)]
    struct Frame {
        prefix: aeron_publication_error_values_t,
        trailing: [u8; 20],
    }

    for (message, text) in [
        (b"".as_slice(), ""),
        (b"publication rejected".as_slice(), "publication rejected"),
        (b"rejected\0\xff".as_slice(), "<invalid UTF-8>"),
    ] {
        let owned = {
            let mut frame = Frame {
                prefix: aeron_publication_error_values_t {
                    registration_id: 42,
                    error_code: 3,
                    error_message_length: message.len() as i32,
                    ..Default::default()
                },
                trailing: [0; 20],
            };
            let ptr = std::ptr::from_mut(&mut frame).cast::<aeron_publication_error_values_t>();
            // The frame has enough storage for the message and Aeron's full copy.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    message.as_ptr(),
                    std::ptr::addr_of_mut!((*ptr).error_message).cast::<u8>(),
                    message.len(),
                );
                let frame = AeronPublicationErrorValues::from_ptr(ptr);
                // The callback's frame reads in place, so logging it needs no copy
                crate::test_alloc::assert_no_heap_allocation(|| {
                    assert_eq!(frame.error_message_bytes(), message);
                    assert_eq!(frame.error_message(), text);
                });
                frame.try_to_owned().unwrap()
            }
        };
        std::thread::spawn(move || {
            assert_eq!(owned.registration_id(), 42);
            assert_eq!(owned.error_code(), 3);
            assert_eq!(owned.error_message_bytes(), message);
            assert_eq!(owned.error_message(), text);
            let display = owned.to_string();
            if text.is_empty() {
                assert_eq!(display, "publication error 3 (registration 42)");
            } else {
                assert_eq!(display, format!("publication error 3 (registration 42): {text}"));
            }
            assert!(format!("{owned:?}").contains(&format!("error_message: {text:?}")));
        })
        .join()
        .unwrap();
    }
}

#[test]
fn rust_enum_names_use_the_native_types_without_conversion_or_allocation() {
    fn native_action(action: aeron_controlled_fragment_handler_action_t) -> u32 {
        action as u32
    }
    crate::test_alloc::assert_no_heap_allocation(|| {
        use AeronControlledFragmentHandlerAction as Action;
        for (action, native) in [
            (
                Action::Abort,
                aeron_controlled_fragment_handler_action_en::AERON_ACTION_ABORT,
            ),
            (
                Action::Break,
                aeron_controlled_fragment_handler_action_en::AERON_ACTION_BREAK,
            ),
            (
                Action::Commit,
                aeron_controlled_fragment_handler_action_en::AERON_ACTION_COMMIT,
            ),
            (
                Action::Continue,
                aeron_controlled_fragment_handler_action_en::AERON_ACTION_CONTINUE,
            ),
        ] {
            assert_eq!(action, native);
            assert_eq!(native_action(action), native as u32);
            assert_eq!(Action::try_from(native as u32), Ok(action));
        }
        assert_eq!(Action::try_from(0), Err(0));
        assert_eq!(AeronUriType::Udp, aeron_uri_type_t::AERON_URI_UDP);
        assert_eq!(AeronUriType::Ipc, aeron_uri_type_t::AERON_URI_IPC);
        assert_eq!(
            AeronUriAtsStatus::Enabled,
            aeron_uri_ats_status_t::AERON_URI_ATS_STATUS_ENABLED
        );
        assert_eq!(
            AeronCncLoadResult::Success,
            aeron_cnc_load_result_t::AERON_CNC_LOAD_SUCCESS
        );
    });
}

#[test]
fn version_text_and_publication_constants_borrow_without_allocating() {
    let native = aeron_publication_constants_t {
        channel: c"aeron:ipc".as_ptr(),
        ..Default::default()
    };
    // SAFETY: the channel points to static, immutable storage.
    let constants = unsafe { AeronPublicationConstants::from_native(native) };
    crate::test_alloc::assert_no_heap_allocation(|| {
        let version: &'static str = Aeron::version_text();
        let full: &'static str = Aeron::version_full();
        let sha: &'static str = Aeron::version_gitsha();
        assert!(!version.is_empty());
        assert!(!full.is_empty());
        assert!(!sha.is_empty());
        let channel: &str = constants.channel();
        assert_eq!(channel, "aeron:ipc");
        assert_eq!(channel.as_ptr(), c"aeron:ipc".as_ptr().cast::<u8>());
    });
}

/// Log alerts match Aeron's line, so compare with Aeron's own handler and not with a copy of its text
#[test]
fn exit_on_error_ends_the_process_as_aeron_does() {
    let run = |handler: &str| {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "client::custom_tests::child_reports_a_client_error",
                "--exact",
                "--ignored",
                "--nocapture",
            ])
            .env("ERGO_AERON_TEST_ERROR_HANDLER", handler)
            .output()
            .unwrap()
    };
    let (aeron, ours) = (run("aeron"), run("exit_on_error"));
    // C's stderr ends lines with CRLF on Windows
    let text = |output: &std::process::Output| String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n");
    assert_eq!(text(&aeron), "ERROR: (-1000): driver gone\nsecond line\n");
    assert_eq!(text(&ours), text(&aeron));
    assert_eq!(aeron.status.code(), Some(1));
    assert_eq!(ours.status.code(), aeron.status.code());
}

#[test]
#[ignore = "run by the exit_on_error test in a child process"]
fn child_reports_a_client_error() {
    let ours = AeronContext::new().unwrap();
    ours.exit_on_error().unwrap();
    let mut fresh = std::ptr::null_mut();
    // SAFETY: `fresh` is a writable output. A new C context has Aeron's own handler.
    assert_eq!(unsafe { aeron_context_init(&mut fresh) }, 0);
    let context = match std::env::var("ERGO_AERON_TEST_ERROR_HANDLER").as_deref() {
        Ok("aeron") => fresh,
        _ => ours.get_inner(),
    };
    // SAFETY: the context is live, and the handler gets its own client data and a C string.
    unsafe {
        let handler = aeron_context_get_error_handler(context).unwrap();
        handler(
            aeron_context_get_error_handler_clientd(context),
            -1000,
            c"driver gone\nsecond line".as_ptr(),
        );
    }
    unreachable!("the handler ends the process");
}

#[test]
fn an_error_without_its_own_message_does_not_show_a_later_one() {
    let error = AeronCError::from_code(-1);
    // Set a nonempty native message with an invalid URI, without touching the filesystem.
    let mut uri = aeron_uri_t::default();
    // SAFETY: the input is a live C string and uri is writable native storage.
    assert!(unsafe { aeron_uri_parse(c"invalid-uri".to_bytes().len(), c"invalid-uri".as_ptr(), &mut uri) } < 0);
    // SAFETY: close releases any storage created by the failed parse.
    unsafe { aeron_uri_close(&mut uri) };
    crate::test_alloc::assert_no_heap_allocation(|| {
        Aeron::with_errmsg(|before| {
            assert!(before.contains("invalid-uri"), "{before}");
            // The closure reads a copy, so it can make other Aeron calls
            // SAFETY: this changes only the current thread's native error buffer.
            unsafe { aeron_err_clear() };
            assert!(before.contains("invalid-uri"), "{before}");
            Aeron::with_errmsg(|after| assert_eq!(after, "no error"));
        });
    });
    // SAFETY: as above.
    assert!(unsafe { aeron_uri_parse(c"invalid-uri".to_bytes().len(), c"invalid-uri".as_ptr(), &mut uri) } < 0);
    // SAFETY: as above.
    unsafe { aeron_uri_close(&mut uri) };
    assert_eq!(error.to_string(), "Aeron error -1: GenericError");
    assert!(!format!("{error:?}").contains("invalid-uri"), "{error:?}");

    let named = AeronOfferError::from(AeronCError::with_message(-1, "the cause"));
    let source = std::error::Error::source(&named).unwrap();
    assert_eq!(source.to_string(), "Aeron error -1: Validation: the cause");
}

#[test]
#[cfg_attr(feature = "backtrace", ignore = "backtrace allocates on each AeronCError")]
fn literal_error_messages_and_their_clones_do_not_allocate() {
    crate::test_alloc::assert_no_heap_allocation(|| {
        let error = AeronCError::with_message(-1, "invalid counter id");
        let copy = error.clone();
        assert_eq!(error.message(), Some("invalid counter id"));
        assert_eq!(copy.message().unwrap().as_ptr(), error.message().unwrap().as_ptr());
    });
}

#[test]
#[cfg_attr(feature = "backtrace", ignore = "backtrace allocates on each AeronCError")]
fn owned_error_messages_keep_their_original_allocation() {
    let message = String::from("saved native error");
    let pointer = message.as_ptr();
    crate::test_alloc::assert_no_heap_allocation(|| {
        let error = AeronCError::with_message(-1, message);
        assert_eq!(error.message().unwrap().as_ptr(), pointer);
        assert_eq!(error.message(), Some("saved native error"));
    });
}

#[test]
fn last_error_message_prefers_the_captured_text_over_the_native_buffer() {
    let mut uri = aeron_uri_t::default();
    // SAFETY: the input is a live C string and uri is writable native storage.
    assert!(unsafe { aeron_uri_parse(c"invalid-uri".to_bytes().len(), c"invalid-uri".as_ptr(), &mut uri) } < 0);
    // SAFETY: close releases any storage created by the failed parse.
    unsafe { aeron_uri_close(&mut uri) };
    let native = Aeron::errmsg_owned();
    assert!(!native.is_empty());

    let captured = AeronCError::with_message(-1, "captured");
    assert_eq!(captured.get_last_err_message_owned(), "captured");
    captured.with_last_err_message(|text| assert_eq!(text, "captured"));

    let uncaptured = AeronCError::from_code(-1);
    assert_eq!(uncaptured.get_last_err_message_owned(), native);
    assert_eq!(uncaptured.message(), None);
    uncaptured.with_last_err_message(|text| assert_eq!(text, native));
}

#[test]
fn native_enum_conversions_reject_invalid_values_without_changing_the_integer() {
    use aeron_controlled_fragment_handler_action_en::*;
    for (code, expected) in [
        (1, AERON_ACTION_ABORT),
        (2, AERON_ACTION_BREAK),
        (3, AERON_ACTION_COMMIT),
        (4, AERON_ACTION_CONTINUE),
    ] {
        // The typedef and the original enum share the generated implementation.
        assert_eq!(aeron_controlled_fragment_handler_action_t::try_from(code), Ok(expected));
        assert_eq!(u32::from(expected), code);
    }
    for code in [0, 5, u32::MAX] {
        assert_eq!(aeron_controlled_fragment_handler_action_t::try_from(code), Err(code));
    }
    use aeron_cnc_load_result_stct::*;
    for (code, expected) in [
        (-1, AERON_CNC_LOAD_FAILED),
        (0, AERON_CNC_LOAD_SUCCESS),
        (1, AERON_CNC_LOAD_AWAIT_FILE),
        (2, AERON_CNC_LOAD_AWAIT_MMAP),
        (3, AERON_CNC_LOAD_AWAIT_VERSION),
        (4, AERON_CNC_LOAD_AWAIT_CNC_DATA),
    ] {
        assert_eq!(aeron_cnc_load_result_t::try_from(code), Ok(expected));
        assert_eq!(i32::from(expected), code);
    }
    for code in [i32::MIN, -2, 5, i32::MAX] {
        assert_eq!(aeron_cnc_load_result_t::try_from(code), Err(code));
    }
    for (code, expected) in [
        (0, aeron_uri_type_enum::AERON_URI_UDP),
        (1, aeron_uri_type_enum::AERON_URI_IPC),
        (2, aeron_uri_type_enum::AERON_URI_UNKNOWN),
    ] {
        assert_eq!(aeron_uri_type_t::try_from(code), Ok(expected));
        assert_eq!(u32::from(expected), code);
    }
    for (code, expected) in [
        (0, aeron_uri_ats_status_en::AERON_URI_ATS_STATUS_DEFAULT),
        (1, aeron_uri_ats_status_en::AERON_URI_ATS_STATUS_ENABLED),
        (2, aeron_uri_ats_status_en::AERON_URI_ATS_STATUS_DISABLED),
    ] {
        assert_eq!(aeron_uri_ats_status_t::try_from(code), Ok(expected));
        assert_eq!(u32::from(expected), code);
    }
    for code in [3, u32::MAX] {
        assert_eq!(aeron_uri_type_t::try_from(code), Err(code));
        assert_eq!(aeron_uri_ats_status_t::try_from(code), Err(code));
    }
}

// Read numeric defines independently of the bindings used by the generator.
fn native_defines(header: &str, prefix: &str, suffix: &str) -> Vec<i32> {
    let path = ergo_aeron_src::source_dir()
        .join("aeron-client/src/main/c")
        .join(header);
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter_map(|line| {
            let mut fields = line.trim().strip_prefix("#define ")?.split_whitespace();
            let name = fields.next()?;
            if !name.starts_with(prefix) || !name.ends_with(suffix) {
                return None;
            }
            let number = fields
                .next()
                .expect("missing native constant value")
                .trim_matches(['(', ')', ';']);
            Some(
                number
                    .parse()
                    .unwrap_or_else(|_| panic!("invalid native constant {name}: {number}")),
            )
        })
        .collect()
}

#[test]
fn counter_type_ids_match_native_definitions_and_keep_application_ids() {
    let mut known = std::collections::HashSet::new();
    let codes = native_defines("aeron_counters.h", "AERON_COUNTER_", "_TYPE_ID");
    assert!(!codes.is_empty());
    for code in codes {
        let kind = AeronCounterTypeId::from_code(code);
        assert!(!matches!(kind, AeronCounterTypeId::Unknown(_)), "{code}");
        assert_eq!(kind.code(), code);
        assert!(known.insert(kind), "duplicate type ID {code}");
    }
    assert_eq!(AeronCounterTypeId::from_code(0), AeronCounterTypeId::SystemCounter);
    assert_eq!(AeronCounterTypeId::from_code(1), AeronCounterTypeId::PublisherLimit);
    assert_eq!(
        AeronCounterTypeId::from_code(100),
        AeronCounterTypeId::ArchiveRecordingPosition
    );
    assert_eq!(AeronCounterTypeId::from_code(201), AeronCounterTypeId::ClusterNodeRole);
    for code in [i32::MIN, -1, 1_234_567, i32::MAX] {
        let kind = AeronCounterTypeId::from(code);
        assert_eq!(kind, AeronCounterTypeId::Unknown(code));
        assert_eq!(i32::from(kind), code);
    }
}

#[test]
fn counter_record_states_preserve_signed_values() {
    const RECLAIMED: AeronCounterState = AeronCounterState::from_code(-1);
    assert_eq!(RECLAIMED, AeronCounterState::Reclaimed);
    for (code, expected) in [
        (0, AeronCounterState::Unused),
        (1, AeronCounterState::Allocated),
        (-1, RECLAIMED),
    ] {
        assert_eq!(AeronCounterState::from(code), expected);
        assert_eq!(i32::from(expected), code);
    }
    for code in native_defines("aeronc.h", "AERON_COUNTER_RECORD_", "") {
        assert!(!matches!(
            AeronCounterState::from_code(code),
            AeronCounterState::Unknown(_)
        ));
    }
    for code in [i32::MIN, -2, 2, i32::MAX] {
        assert_eq!(AeronCounterState::from_code(code), AeronCounterState::Unknown(code));
        assert_eq!(AeronCounterState::from_code(code).code(), code);
    }
}

#[test]
fn driver_error_codes_match_wire_values_without_normalizing_their_sign() {
    let codes = native_defines("aeron_client_error.h", "AERON_ERROR_CODE_", "");
    assert!(!codes.is_empty());
    for code in codes {
        let kind = AeronDriverErrorCode::from(code);
        assert!(!matches!(kind, AeronDriverErrorCode::Unknown(_)), "{code}");
        assert_eq!(i32::from(kind), code);
    }
    assert_eq!(
        AeronDriverErrorCode::from_code(-1),
        AeronDriverErrorCode::UnknownCodeValue
    );
    assert_eq!(AeronDriverErrorCode::from_code(1), AeronDriverErrorCode::InvalidChannel);
    assert_eq!(
        AeronDriverErrorCode::from_code(14),
        AeronDriverErrorCode::PublicationRevoked
    );
    for code in [i32::MIN, -14, -2, 1_234_567, i32::MAX] {
        assert_eq!(
            AeronDriverErrorCode::from_code(code),
            AeronDriverErrorCode::Unknown(code)
        );
        assert_eq!(AeronDriverErrorCode::from_code(code).code(), code);
    }
    #[allow(deprecated)]
    let bare = AeronErrorType::GenericError;
    assert_eq!(AeronErrorType::from_code(-1), bare);
    assert_eq!(AeronOfferError::from_position(-1), Err(AeronOfferError::NotConnected));
}

#[test]
fn system_counter_ids_follow_native_constants_and_reject_unknown_values() {
    for id in 0..=45 {
        assert_eq!(AeronSystemCounterType::try_from(id).unwrap() as u32, id as u32);
    }
    for (variant, native) in [
        (
            AeronSystemCounterType::PublicationsRevoked,
            AERON_SYSTEM_COUNTER_ID_PUBLICATIONS_REVOKED,
        ),
        (
            AeronSystemCounterType::PublicationImagesRevoked,
            AERON_SYSTEM_COUNTER_ID_PUBLICATION_IMAGES_REVOKED,
        ),
        (
            AeronSystemCounterType::ImagesRejected,
            AERON_SYSTEM_COUNTER_ID_IMAGES_REJECTED,
        ),
        (
            AeronSystemCounterType::ControlProtocolVersion,
            AERON_SYSTEM_COUNTER_ID_CONTROL_PROTOCOL_VERSION,
        ),
        (
            AeronSystemCounterType::StatusMessagesRejected,
            AERON_SYSTEM_COUNTER_ID_STATUS_MESSAGES_REJECTED,
        ),
        (
            AeronSystemCounterType::NativeResourceAgentProxyFails,
            AERON_SYSTEM_COUNTER_ID_NATIVE_RESOURCE_AGENT_PROXY_FAILS,
        ),
    ] {
        assert_eq!(variant as u32, native);
        assert_eq!(AeronSystemCounterType::try_from(native as i32).unwrap(), variant);
    }
    for id in [46, 47, i32::MAX, -1, i32::MIN] {
        let unknown = AeronSystemCounterType::try_from(id).unwrap_err();
        assert_eq!(unknown, UnknownSystemCounterId(id));
        assert_eq!(unknown.to_string(), format!("unknown system counter id {id}"));
    }
}

// aeron_image.h defines this type; public bindings keep it opaque.
#[repr(C)]
struct NativeHeader {
    frame: *mut aeron_data_header_t,
    initial_term_id: i32,
    position_bits_to_shift: usize,
    fragmented_frame_length: i32,
    context: *mut std::ffi::c_void,
}

impl NativeHeader {
    fn new(frame: *mut aeron_data_header_t) -> Self {
        Self {
            frame,
            initial_term_id: 0,
            position_bits_to_shift: 16,
            fragmented_frame_length: 0,
            context: std::ptr::null_mut(),
        }
    }
}

#[test]
fn fragment_header_accessors_read_the_frame() {
    let mut frame = aeron_data_header_t::default();
    frame.session_id = 71;
    frame.stream_id = 72;
    frame.reserved_value = i64::MIN;
    frame.term_id = 73;
    frame.term_offset = 128;
    let mut native = NativeHeader::new(&mut frame);
    // SAFETY: the C header layout matches aeron_image.h. Both allocations stay live
    // and unchanged throughout the reads, and the null context represents no image.
    let header = unsafe { AeronHeader::from_ptr(std::ptr::from_mut(&mut native).cast()) };
    assert_eq!(header.session_id(), 71);
    assert_eq!(header.stream_id(), 72);
    assert_eq!(header.reserved_value(), i64::MIN);
    assert_eq!(header.term_id(), 73);
    assert_eq!(header.term_offset(), 128);
    assert!(header.image().is_none());
}

#[test]
fn each_native_idle_strategy_sets_the_names_and_arguments_c_loads() {
    for (strategy, name, arguments) in [
        (
            NativeIdleStrategy::Sleeping(Duration::from_millis(1)),
            c"sleeping",
            Some(c"1000000"),
        ),
        (NativeIdleStrategy::Yielding, c"yield", None),
        (NativeIdleStrategy::BusySpin, c"spin", None),
        (NativeIdleStrategy::NoOp, c"noop", None),
        (
            NativeIdleStrategy::DEFAULT_BACKOFF,
            c"backoff",
            Some(c"10-20-1000-1000000"),
        ),
    ] {
        let context = AeronContext::with_idle_strategy(strategy).unwrap();
        // SAFETY: the context is live, and C returns null or a NUL-terminated copy it keeps.
        let (set_name, set_arguments) = unsafe {
            let arguments = aeron_context_get_idle_strategy_init_args(context.get_inner());
            (
                std::ffi::CStr::from_ptr(aeron_context_get_idle_strategy(context.get_inner())),
                (!arguments.is_null()).then(|| std::ffi::CStr::from_ptr(arguments)),
            )
        };
        assert_eq!((set_name, set_arguments), (name, arguments), "{strategy:?}");
    }
}

/// The value of a URI parameter, or an empty string when the builder has none
fn parameter(builder: &AeronUriStringBuilder, key: &std::ffi::CStr) -> String {
    builder.param_owned(key).unwrap_or_default()
}

#[test]
fn a_missing_uri_parameter_is_none_and_not_an_empty_or_zero_value() -> Result<(), AeronCError> {
    let builder = AeronUriStringBuilder::ipc()?;
    builder.alias("")?;
    assert_eq!(builder.param_owned(c"alias"), Some(String::new()));
    assert_eq!(builder.with_param(c"alias", str::len), Some(0));
    assert_eq!(builder.param_owned(c"tags"), None);
    assert_eq!(
        builder.with_param(c"tags", |_| panic!("called for no value")),
        None::<()>
    );
    // SAFETY: nothing changes the builder while the text is read.
    assert_eq!(unsafe { builder.param(c"tags") }, None);
    Ok(())
}

#[cfg(feature = "internals")]
#[test]
fn a_missing_parameter_of_a_parsed_uri_is_none() -> Result<(), AeronCError> {
    let mut entries = [
        (c"zero", c"0"),
        (c"no", c"false"),
        (c"wait", c"5us"),
        (c"word", c"text"),
    ]
    .map(|(key, value)| aeron_uri_param_t {
        key: key.as_ptr(),
        value: value.as_ptr(),
    });
    // SAFETY: the entries and their static text outlive the record.
    let params = unsafe {
        AeronUriParams::from_native(aeron_uri_params_t {
            length: entries.len(),
            array: entries.as_mut_ptr(),
        })
    };
    assert_eq!(params.aeron_uri_get_int32(c"zero")?, Some(0));
    assert_eq!(params.aeron_uri_get_int64(c"zero")?, Some(0));
    assert_eq!(params.aeron_uri_get_bool(c"no")?, Some(false));
    assert_eq!(params.aeron_uri_get_timeout_ns(c"wait")?, Some(5_000));
    assert_eq!(params.aeron_uri_get_timeout(c"wait")?, Some(Duration::from_micros(5)));
    assert_eq!(params.aeron_uri_get_int32(c"missing")?, None);
    assert_eq!(params.aeron_uri_get_int64(c"missing")?, None);
    assert_eq!(params.aeron_uri_get_bool(c"missing")?, None);
    assert_eq!(params.aeron_uri_get_timeout(c"missing")?, None);
    assert!(params.aeron_uri_get_int32(c"word").is_err());
    Ok(())
}

#[test]
fn uri_builder_reinitialization_removal_and_output_reuse() -> Result<(), AeronCError> {
    let builder = AeronUriStringBuilder::ipc()?;
    builder.alias("before")?;
    builder.init_on_string(c"aeron:udp?endpoint=127.0.0.1:40123|alias=after")?;
    assert_eq!(parameter(&builder, c"alias"), "after");
    builder.remove(c"alias")?;
    assert_eq!(parameter(&builder, c"alias"), "");
    builder.put_str(c"alias", "restored")?;
    builder.remove_str("alias")?;
    assert_eq!(parameter(&builder, c"alias"), "");
    assert!(builder.remove_str("bad\0key").is_err());
    let mut output = String::with_capacity(1024);
    output.push_str("replace this text");
    builder.build_into(&mut output)?;
    assert_eq!(output, "aeron:udp?endpoint=127.0.0.1:40123");
    for (mode, expected) in [
        (ControlMode::Manual, "manual"),
        (ControlMode::Dynamic, "dynamic"),
        (ControlMode::Response, "response"),
    ] {
        let builder = AeronUriStringBuilder::udp_control("127.0.0.1:40124", mode)?;
        assert_eq!(parameter(&builder, c"control"), "127.0.0.1:40124");
        assert_eq!(parameter(&builder, c"control-mode"), expected);
    }
    Ok(())
}

macro_rules! uri_parameter {
    ($test:ident, $method:ident, $value:expr, $key:expr, $expected:expr) => {
        #[test]
        fn $test() -> Result<(), AeronCError> {
            let builder = AeronUriStringBuilder::ipc()?;
            assert!(std::ptr::eq(builder.$method($value)?, &builder));
            assert_eq!(parameter(&builder, $key), $expected);
            Ok(())
        }
    };
}

uri_parameter!(uri_media, media, Media::Udp, c"__media", "udp");
uri_parameter!(
    uri_control_mode,
    control_mode,
    ControlMode::Response,
    c"control-mode",
    "response"
);
uri_parameter!(
    uri_initial_term_id,
    initial_term_id,
    i32::MIN,
    c"init-term-id",
    "-2147483648"
);
uri_parameter!(uri_term_id, term_id, i32::MIN, c"term-id", "-2147483648");
uri_parameter!(uri_term_offset, term_offset, i32::MIN, c"term-offset", "-2147483648");
uri_parameter!(uri_alias, alias, "test-value", c"alias", "test-value");
uri_parameter!(uri_term_length, term_length, "test-value", c"term-length", "test-value");
uri_parameter!(
    uri_linger_timeout,
    linger_timeout_ns,
    i64::MAX,
    c"linger",
    "9223372036854775807"
);
uri_parameter!(uri_mtu_length, mtu_length, i32::MIN, c"mtu", "-2147483648");
uri_parameter!(uri_ttl, ttl, i32::MIN, c"ttl", "-2147483648");
uri_parameter!(uri_sparse_term, sparse_term, false, c"sparse", "false");
uri_parameter!(uri_reliable, reliable, false, c"reliable", "false");
uri_parameter!(uri_eos, eos, false, c"eos", "false");
uri_parameter!(uri_tether, tether, false, c"tether", "false");
uri_parameter!(uri_tags, tags, "test-value", c"tags", "test-value");
uri_parameter!(uri_endpoint, endpoint, "test-value", c"endpoint", "test-value");
uri_parameter!(uri_interface, interface, "test-value", c"interface", "test-value");
uri_parameter!(uri_control, control, "test-value", c"control", "test-value");
uri_parameter!(
    uri_session_id,
    session_id,
    SessionId::Id(i32::MIN),
    c"session-id",
    "-2147483648"
);
uri_parameter!(
    uri_session_tag,
    session_id,
    SessionId::Tag(i64::MIN),
    c"session-id",
    "tag:-9223372036854775808"
);
uri_parameter!(uri_group, group, false, c"group", "false");
uri_parameter!(uri_rejoin, rejoin, false, c"rejoin", "false");
uri_parameter!(uri_fc, fc, ChannelFlowControl::Max, c"fc", "max");
uri_parameter!(uri_gtag, gtag, i64::MIN, c"gtag", "-9223372036854775808");
uri_parameter!(uri_cc, cc, ChannelCongestionControl::Cubic, c"cc", "cubic");
uri_parameter!(
    uri_spies_simulate_connection,
    spies_simulate_connection,
    false,
    c"ssc",
    "false"
);
uri_parameter!(uri_ats, ats, false, c"ats", "false");
uri_parameter!(uri_socket_sndbuf, socket_sndbuf, i32::MIN, c"so-sndbuf", "-2147483648");
uri_parameter!(uri_socket_rcvbuf, socket_rcvbuf, i32::MIN, c"so-rcvbuf", "-2147483648");
uri_parameter!(uri_socket_tos, socket_tos, u8::MAX, c"so-tos", "255");
uri_parameter!(
    uri_receiver_window,
    receiver_window,
    i32::MIN,
    c"rcv-wnd",
    "-2147483648"
);
uri_parameter!(
    uri_media_rcv_timestamp_offset,
    media_rcv_timestamp_offset,
    TimestampOffset::Reserved,
    c"media-rcv-ts-offset",
    "reserved"
);
uri_parameter!(
    uri_channel_rcv_timestamp_offset,
    channel_rcv_timestamp_offset,
    TimestampOffset::Bytes(8),
    c"channel-rcv-ts-offset",
    "8"
);
uri_parameter!(
    uri_channel_snd_timestamp_offset,
    channel_snd_timestamp_offset,
    TimestampOffset::Reserved,
    c"channel-snd-ts-offset",
    "reserved"
);
uri_parameter!(
    uri_response_correlation_id,
    response_correlation_id,
    i64::MAX,
    c"response-correlation-id",
    "9223372036854775807"
);
uri_parameter!(
    uri_nak_delay,
    nak_delay_ns,
    i64::MAX,
    c"nak-delay",
    "9223372036854775807"
);
uri_parameter!(
    uri_untethered_window_limit_timeout,
    untethered_window_limit_timeout_ns,
    i64::MAX,
    c"untethered-window-limit-timeout",
    "9223372036854775807"
);
uri_parameter!(
    uri_untethered_resting_timeout,
    untethered_resting_timeout_ns,
    i64::MAX,
    c"untethered-resting-timeout",
    "9223372036854775807"
);
uri_parameter!(
    uri_untethered_linger_timeout,
    untethered_linger_timeout_ns,
    i64::MAX,
    c"untethered-linger-timeout",
    "9223372036854775807"
);
uri_parameter!(uri_max_resend, max_resend, i32::MIN, c"max-resend", "-2147483648");
uri_parameter!(uri_stream_id, stream_id, i32::MIN, c"stream-id", "-2147483648");
uri_parameter!(
    uri_publication_window,
    publication_window,
    i32::MIN,
    c"pub-wnd",
    "-2147483648"
);

#[test]
fn uri_string_setters_reject_nuls_without_replacing_the_value() -> Result<(), AeronCError> {
    let builder = AeronUriStringBuilder::ipc()?;
    builder.alias("old")?;
    assert!(builder.alias("bad\0value").is_err());
    assert_eq!(parameter(&builder, c"alias"), "old");
    builder.term_length("old")?;
    assert!(builder.term_length("bad\0value").is_err());
    assert_eq!(parameter(&builder, c"term-length"), "old");
    builder.tags("old")?;
    assert!(builder.tags("bad\0value").is_err());
    assert_eq!(parameter(&builder, c"tags"), "old");
    builder.endpoint("old")?;
    assert!(builder.endpoint("bad\0value").is_err());
    assert_eq!(parameter(&builder, c"endpoint"), "old");
    builder.interface("old")?;
    assert!(builder.interface("bad\0value").is_err());
    assert_eq!(parameter(&builder, c"interface"), "old");
    builder.control("old")?;
    assert!(builder.control("bad\0value").is_err());
    assert_eq!(parameter(&builder, c"control"), "old");
    Ok(())
}

#[test]
fn uri_timestamp_offsets_accept_reserved_as_a_value() -> Result<(), AeronCError> {
    let builder = AeronUriStringBuilder::udp("127.0.0.1:40123")?;
    builder.media_rcv_timestamp_offset(TimestampOffset::Reserved)?;
    builder.channel_rcv_timestamp_offset(TimestampOffset::Reserved)?;
    builder.channel_snd_timestamp_offset(TimestampOffset::Reserved)?;
    for key in [
        c"media-rcv-ts-offset",
        c"channel-rcv-ts-offset",
        c"channel-snd-ts-offset",
    ] {
        assert_eq!(parameter(&builder, key), "reserved");
    }
    assert_eq!(parameter(&builder, c"reserved"), "");
    let channel = builder.build()?.to_string_lossy().into_owned();
    assert!(channel.contains("media-rcv-ts-offset=reserved"));
    assert!(channel.contains("channel-rcv-ts-offset=reserved"));
    assert!(channel.contains("channel-snd-ts-offset=reserved"));
    Ok(())
}

#[test]
fn fixed_uri_values_match_native_put_after_replacement() {
    let builder = AeronUriStringBuilder::ipc().unwrap();
    let expected = AeronUriStringBuilder::ipc().unwrap();
    builder.init_new().unwrap();
    expected.init_new().unwrap();
    for media in [Media::Ipc, Media::Udp] {
        builder.media(media).unwrap();
        expected.put(c"__media", &media.as_str().into_c_string()).unwrap();
        assert_eq!(parameter(&builder, c"__media"), media.as_str());
        assert_eq!(parameter(&builder, c"__media"), parameter(&expected, c"__media"));
    }
    for mode in [ControlMode::Manual, ControlMode::Dynamic, ControlMode::Response] {
        builder.control_mode(mode).unwrap();
        expected.put(c"control-mode", &mode.as_str().into_c_string()).unwrap();
        assert_eq!(parameter(&builder, c"control-mode"), mode.as_str());
        assert_eq!(
            parameter(&builder, c"control-mode"),
            parameter(&expected, c"control-mode")
        );
    }
    for value in [true, false, true] {
        let text = if value { "true" } else { "false" };
        for key in [
            c"sparse",
            c"reliable",
            c"eos",
            c"tether",
            c"group",
            c"rejoin",
            c"ssc",
            c"ats",
        ] {
            expected.put(key, &text.into_c_string()).unwrap();
        }
        builder.sparse_term(value).unwrap();
        builder.reliable(value).unwrap();
        builder.eos(value).unwrap();
        builder.tether(value).unwrap();
        builder.group(value).unwrap();
        builder.rejoin(value).unwrap();
        builder.spies_simulate_connection(value).unwrap();
        builder.ats(value).unwrap();
        for key in [
            c"sparse",
            c"reliable",
            c"eos",
            c"tether",
            c"group",
            c"rejoin",
            c"ssc",
            c"ats",
        ] {
            assert_eq!(parameter(&builder, key), text);
            assert_eq!(parameter(&builder, key), parameter(&expected, key));
        }
    }
}
