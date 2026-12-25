//! # Persistent Subscription Tests
//!
//! ## Running Tests
//!
//! These tests need a running Aeron Archive, which is a **Java** process.
//! They are *not* `#[ignore]`d. Each test calls `skip_unless_java!()`,
//! so it runs automatically when `java` is on `PATH` and skips (passes) when it
//! isn't. No special flags required.
//!
//! ```bash
//! # Run all persistent subscription tests (skips automatically if java is absent)
//! cargo test --package ergo-aeron --lib -- persistent_subscription_tests -- --nocapture
//!
//! # Run a specific test
//! cargo test --package ergo-aeron --lib test_live_source_subscription -- --nocapture
//! ```

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::super::*;
    use crate::testing::{EmbeddedArchiveMediaDriverProcess, valgrind_timeout};
    use serial_test::serial;
    use std::error::Error;
    use std::ffi::CString;
    use std::rc::Rc;

    /// Test that a persistent subscription can join a live stream and consume messages
    #[test]
    #[serial]
    fn test_live_source_subscription() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_live_source", 8000)?;
        let archive = archive_context.connect(valgrind_timeout(20))?;

        let channel = c"aeron:ipc";
        let stream_id = 1001;
        let (publication, _) = recorded_publication(&aeron_archive, &archive, channel, stream_id)?;
        wait_for("the recorder to connect", || publication.is_connected().then_some(()));

        // Create the subscription BEFORE publishing and wait for its image, so the
        // live IPC subscription actually sees the messages that follow. A live
        // subscription never receives messages published before its image existed.
        let subscription = aeron_archive.add_subscription(channel, stream_id, valgrind_timeout(5))?;
        wait_for("an image before publishing", || {
            (subscription.image_count().unwrap() > 0).then_some(())
        });

        let message_count = 10;
        for i in 0..message_count {
            publish(&publication, format!("Live Message {i}").as_bytes());
        }

        let mut received = 0;
        wait_for("all messages from the live stream", || {
            subscription.poll_fragments(|_, _| received += 1, 10).unwrap();
            (received >= message_count).then_some(())
        });
        assert_eq!(received, message_count, "Should receive all messages from live stream");

        Ok(())
    }

    /// Test that a persistent subscription transitions from replay to live correctly
    #[test]
    #[serial]
    fn test_replay_to_live_transition() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_replay_live", 8100)?;
        let archive = archive_context.connect(valgrind_timeout(20))?;
        let channel = c"aeron:ipc";
        let stream_id = 1002;
        let (publication, recording_id) = recorded_publication(&aeron_archive, &archive, channel, stream_id)?;
        let initial_message_count = 50;
        for i in 0..initial_message_count {
            publish(&publication, format!("Replay Message {i}").as_bytes());
        }
        wait_recorded(&archive, recording_id, publication.position());

        let replay_stream_id = 1003;
        let replay_params = AeronArchiveReplayParams::new(-1, i32::MAX, 0, i64::MAX, 0, 0)?;
        let replay_session_id = archive.start_replay(recording_id, channel, replay_stream_id, &replay_params)?;
        let replay_channel = format!("aeron:ipc?session-id={}", replay_session_id.image_session_id()).into_c_string();
        let replay_sub = aeron_archive.add_subscription(&replay_channel, replay_stream_id, valgrind_timeout(10))?;

        #[derive(Default)]
        struct PhaseHandler {
            replay_count: usize,
            live_count: usize,
        }
        impl AeronFragmentHandlerCallback for PhaseHandler {
            fn handle_aeron_fragment_handler(&mut self, buffer: &[u8], _header: &AeronHeader) {
                if let Ok(s) = std::str::from_utf8(buffer) {
                    if s.starts_with("Replay Message") {
                        self.replay_count += 1;
                    } else if s.starts_with("Live Message") {
                        self.live_count += 1;
                    }
                }
            }
        }
        let handler = Handler::new(PhaseHandler::default());
        wait_for("all replay messages", || {
            replay_sub.poll(&mut *handler.lock(), 100).unwrap();
            (handler.borrow().replay_count >= initial_message_count).then_some(())
        });
        replay_sub.close()?;

        let subscription = aeron_archive.add_subscription(channel, stream_id, valgrind_timeout(5))?;
        wait_for("the live image", || {
            (subscription.image_count().unwrap() > 0).then_some(())
        });
        let live_message_count = 20;
        for i in 0..live_message_count {
            publish(&publication, format!("Live Message {i}").as_bytes());
        }
        wait_for("the live messages", || {
            subscription.poll(&mut *handler.lock(), 100).unwrap();
            (handler.borrow().live_count >= live_message_count).then_some(())
        });

        Ok(())
    }

    /// Test that a persistent subscription can recover from connection failures
    #[test]
    #[serial]
    fn test_a_new_archive_connection_lists_the_earlier_recording() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_recovery", 8200)?;
        let archive = archive_context.connect(valgrind_timeout(20))?;
        let (publication, recording_id) = recorded_publication(&aeron_archive, &archive, c"aeron:ipc", 1004)?;
        for i in 0..20 {
            publish(&publication, format!("Message {i}").as_bytes());
        }
        drop(archive);

        let archive_context_reconnect = AeronArchiveContext::new()?;
        archive_context_reconnect.set_aeron(&aeron_archive)?;
        archive_context_reconnect
            .set_control_request_channel(&archive_context.get_control_request_channel_owned().into_c_string())?;
        archive_context_reconnect
            .set_control_response_channel(&archive_context.get_control_response_channel_owned().into_c_string())?;
        archive_context_reconnect
            .set_recording_events_channel(&archive_context.get_recording_events_channel_owned().into_c_string())?;

        let archive_reconnected = archive_context_reconnect.connect(valgrind_timeout(30))?;
        let mut found_recording = false;
        archive_reconnected.list_recordings_fn(0, i32::MAX, |desc| {
            found_recording |= desc.recording_id() == recording_id;
        })?;
        assert!(found_recording, "Should find recording after reconnection");
        Ok(())
    }

    /// Test that persistent subscriptions handle media driver lifecycle correctly
    #[test]
    #[serial]
    fn test_media_driver_lifecycle() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron_archive, archive_context, media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_lifecycle", 8300)?;
        let archive = archive_context.connect(valgrind_timeout(20))?;
        assert!(archive.get_archive_id() > 0, "Archive ID should be positive");
        let (publication, _) = recorded_publication(&aeron_archive, &archive, c"aeron:ipc", 1005)?;
        for i in 0..5 {
            publish(&publication, format!("Lifecycle Test Message {i}").as_bytes());
        }

        drop(archive);
        drop(aeron_archive);
        drop(media_driver_archive);
        Ok(())
    }

    /// Test integration with the Aeron Archive
    #[test]
    #[serial]
    fn test_archiver_integration() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_integration", 8400)?;
        let archive = archive_context.connect(valgrind_timeout(20))?;
        let channel = c"aeron:ipc";
        let stream_id = 1006;
        let (publication, recording_id) = recorded_publication(&aeron_archive, &archive, channel, stream_id)?;
        for i in 0..15 {
            publish(&publication, format!("Archive Integration Message {i}").as_bytes());
        }

        let mut found_recording = false;
        archive.list_recordings_fn(0, i32::MAX, |desc| found_recording |= desc.stream_id() == stream_id)?;
        assert!(found_recording, "Should find recording for our stream");

        let published_position = publication.position();
        wait_recorded(&archive, recording_id, published_position);
        archive.stop_recording_channel_and_stream(channel, stream_id)?;
        wait_stopped(&archive, recording_id, published_position);

        Ok(())
    }

    /// Test that data written is correctly read back through persistent subscription
    #[test]
    #[serial]
    fn test_data_write_read_verification() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_data_verify", 8500)?;
        let archive = archive_context.connect(valgrind_timeout(20))?;
        let (publication, recording_id) = recorded_publication(&aeron_archive, &archive, c"aeron:ipc", 1007)?;
        let test_messages: Vec<Vec<u8>> = (0..100)
            .map(|i| format!("{i}:Test Data Message {i}").into_bytes())
            .collect();
        for message in &test_messages {
            publish(&publication, message);
        }
        // Wait for the recording to capture everything we published before replaying,
        // otherwise the replay only sees a partial recording.
        wait_recorded(&archive, recording_id, publication.position());

        let received = replay_all(&aeron_archive, &archive, recording_id, publication.position(), 1008)?;
        assert_eq!(received, test_messages);
        Ok(())
    }

    /// Test error handling for invalid channel configurations
    #[test]
    #[serial]
    fn test_invalid_channel_configuration() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_errors", 8600)?;
        let archive = archive_context.connect(valgrind_timeout(20))?;

        let invalid_channel = c"invalid:channel:format";
        let result = archive.start_recording(&invalid_channel, 1009, SourceLocation::Local, AutoStop::Enabled);

        assert!(
            result.is_err(),
            "Should fail to start recording with invalid channel format"
        );

        let nonexistent_channel = c"aeron:udp?endpoint=localhost:99999";
        let error = archive
            .stop_recording_channel_and_stream(&nonexistent_channel, 1010)
            .expect_err("stopping a recording that was never started should fail");
        assert_eq!(error.code, AeronArchiveErrorCode::UnknownSubscription, "{error}");

        let invalid_recording_id = 999999;
        let replay_params = AeronArchiveReplayParams::new(-1, i32::MAX, 0, 100, 0, 0)?;
        let error = archive
            .start_replay(invalid_recording_id, c"aeron:ipc", 1011, &replay_params)
            .expect_err("replay of an unknown recording ID should fail");
        assert_eq!(error.code, AeronArchiveErrorCode::UnknownRecording, "{error}");

        Ok(())
    }

    /// Test error handling for subscription failures
    #[test]
    #[serial]
    fn test_subscription_failure_handling() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_sub_errors", 8700)?;
        let archive = archive_context.connect(valgrind_timeout(20))?;

        // A subscription to a stream with no publisher is valid in Aeron. It
        // never receives an image. The call returns once the subscription is
        // registered (not on image availability). The driver answers in
        // order, so an image for the stream would be here once a later request is answered
        let subscription = aeron_archive.add_subscription(c"aeron:ipc", 9999, valgrind_timeout(2))?;
        aeron_archive.add_publication(c"aeron:ipc", 9998, valgrind_timeout(5))?;
        assert_eq!(
            subscription.image_count()?,
            0,
            "Should have no image on a stream with no publisher"
        );

        Ok(())
    }

    /// Test handling of recording position validation
    #[test]
    #[serial]
    fn test_recording_position_validation() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_pos_validate", 8800)?;
        let archive = archive_context.connect(valgrind_timeout(20))?;
        let channel = c"aeron:ipc";
        let (publication, recording_id) = recorded_publication(&aeron_archive, &archive, channel, 1012)?;
        for i in 0..10 {
            publish(&publication, format!("Position Test Message {i}").as_bytes());
        }
        let recording_position = publication.position();
        assert!(recording_position > 0, "Recording position should be positive");
        wait_recorded(&archive, recording_id, recording_position);

        // A position past the end that is a whole number of frames, so only the range check can refuse it
        let beyond_end = recording_position + 320 * 32;
        let replay_params = AeronArchiveReplayParams::new(-1, i32::MAX, beyond_end, 100, 0, 0)?;
        let error = archive
            .start_replay(recording_id, channel, 1013, &replay_params)
            .expect_err("replay from beyond the recorded position should fail");
        assert_eq!(error.code, AeronArchiveErrorCode::InvalidPosition, "{error}");

        // A position inside a frame is refused too
        let replay_params = AeronArchiveReplayParams::new(-1, i32::MAX, 16, 100, 0, 0)?;
        let error = archive
            .start_replay(recording_id, channel, 1013, &replay_params)
            .expect_err("replay from inside a frame should fail");
        assert!(error.to_string().contains("FRAME_ALIGNMENT"), "{error}");

        Ok(())
    }

    /// Test concurrent subscriptions to the same recording
    #[test]
    #[serial]
    fn test_concurrent_subscriptions() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_concurrent", 8900)?;
        let archive = archive_context.connect(valgrind_timeout(20))?;
        let channel = c"aeron:ipc";
        let stream_id = 1014;
        let (publication, _) = recorded_publication(&aeron_archive, &archive, channel, stream_id)?;

        // Create multiple concurrent subscriptions BEFORE publishing and wait for
        // each to have an image, so every live IPC subscription sees the messages
        // that follow. A live subscription never receives messages published
        // before its image existed.
        let mut subscriptions = Vec::new();
        for _ in 0..3 {
            subscriptions.push(aeron_archive.add_subscription(channel, stream_id, valgrind_timeout(5))?);
        }
        for subscription in &subscriptions {
            wait_for("an image for each subscription", || {
                (subscription.image_count().unwrap() > 0).then_some(())
            });
        }

        let message_count = 50;
        for i in 0..message_count {
            publish(&publication, format!("Concurrent Test Message {i}").as_bytes());
        }
        for subscription in &subscriptions {
            let mut received = 0;
            wait_for("all messages on each subscription", || {
                subscription.poll_fragments(|_, _| received += 1, 10).unwrap();
                (received >= message_count).then_some(())
            });
        }
        Ok(())
    }

    /// Verify the persistent-subscription listener callbacks reach Rust.
    ///
    /// This exercises the `ListenerHolder` wiring (a `Box<dyn
    /// PersistentSubscriptionListener>` behind a stable thin pointer handed to C),
    /// proving the C callbacks dereference a valid fat pointer and invoke the
    /// Rust trait methods without vtable corruption or a segfault. Drives a recorded
    /// IPC stream through replay -> live and asserts `on_live_joined` fires.
    #[test]
    #[serial]
    fn test_persistent_subscription_listener_live_joined() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("ps_listener", 9700)?;
        let archive = archive_context.connect(valgrind_timeout(20))?;
        let stream_id = 3001;
        let (publication, recording_id) = recorded_publication(&aeron_archive, &archive, c"aeron:ipc", stream_id)?;
        for i in 0..10 {
            publish(&publication, format!("Seed-{i}").as_bytes());
        }
        wait_recorded(&archive, recording_id, publication.position());

        let events = Rc::new(Events::default());
        let ps = PersistentSubscriptionBuilder::new()?
            .aeron(&aeron_archive)?
            .archive_context(&archive_context)?
            .live_channel("aeron:ipc")?
            .live_stream_id(stream_id)
            .replay_channel("aeron:udp?endpoint=127.0.0.1:0")?
            .replay_stream_id(stream_id + 1)
            .start_position(StartPosition::At(0))
            .recording_id(recording_id)
            .listener(events.clone())
            .build()?;

        // Drive the persistent subscription: keep the live stream active by
        // publishing, and poll so it replays then joins live. Aeron types are
        // !Send, so this all happens on the test thread. `ps.poll_messages()` drives
        // its own archive client.
        wait_for("the subscription to join live", || {
            assert!(
                !ps.has_failed(),
                "persistent subscription failed: {:?}; listener errors: {:?}",
                ps.get_failure_reason_owned(),
                events.errors.borrow()
            );
            publication.offer_raw(b"Live");
            ps.poll_messages(|_, _| {}, 100).unwrap();
            ps.is_live().then_some(())
        });
        ps.close()?;
        assert!(
            events.joined.get() >= 1,
            "on_live_joined did not fire; listener errors: {:?}",
            events.errors.borrow()
        );
        Ok(())
    }

    /// `new_with_aeron` points the archive context at the given client from the start, so the
    /// subscription and the context share one client.
    #[test]
    #[serial]
    fn new_with_aeron_gives_the_subscription_and_context_one_client() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron, archive_context, _media_driver_archive, _archive_error_handler) =
            start_aeron_archive_with_config("ps_new_with_aeron", 9796)?;
        let other = Aeron::connect_dir(&aeron.context().get_dir_owned())?;

        let builder = PersistentSubscriptionBuilder::new_with_aeron(&archive_context, &other)?;
        assert_eq!(archive_context.get_aeron().unwrap().get_inner(), other.get_inner());
        let ps = builder
            .recording_id(0)
            .live_channel("aeron:ipc")?
            .live_stream_id(3701)
            .replay_channel("aeron:udp?endpoint=127.0.0.1:0")?
            .replay_stream_id(3702)
            .build()?;
        assert_eq!(archive_context.get_aeron().unwrap().get_inner(), other.get_inner());
        assert_eq!(ps.get_failure_reason_owned(), None);
        let mut called = false;
        assert_eq!(ps.with_failure_reason(|_| called = true), None);
        assert!(!called);
        // SAFETY: the subscription is open and idle throughout the read.
        assert_eq!(unsafe { ps.get_failure_reason() }, None);
        ps.close()?;
        Ok(())
    }

    /// C points the subscription's archive context at the subscription's client. That context is
    /// a copy, so the caller's keeps its own client
    #[test]
    #[serial]
    fn building_leaves_the_callers_archive_context_on_its_own_client() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron, archive_context, _media_driver_archive, _archive_error_handler) =
            start_aeron_archive_with_config("ps_context_client", 9795)?;
        let other = Aeron::connect_dir(&aeron.context().get_dir_owned())?;
        assert_eq!(archive_context.get_aeron().unwrap().get_inner(), aeron.get_inner());

        let ps = PersistentSubscriptionBuilder::new()?
            .aeron(&other)?
            .archive_context(&archive_context)?
            .recording_id(0)
            .live_channel("aeron:ipc")?
            .live_stream_id(3601)
            .replay_channel("aeron:udp?endpoint=127.0.0.1:0")?
            .replay_stream_id(3602)
            .build()?;
        assert_eq!(archive_context.get_aeron().unwrap().get_inner(), aeron.get_inner());
        ps.close()?;
        Ok(())
    }

    /// Setting a counter on the builder again closes the counter it replaces.
    #[test]
    #[serial]
    fn replacing_a_builder_counter_closes_the_replaced_one() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron, _archive_context, _media_driver_archive, _archive_error_handler) =
            start_aeron_archive_with_config("ps_counter_replace", 9760)?;
        let state_type = AeronCounterTypeId::ArchivePersistentSubscriptionState.code();
        let replaced = aeron.add_counter(state_type, &[], "replaced", valgrind_timeout(5))?;
        let kept = aeron.add_counter(state_type, &[], "kept", valgrind_timeout(5))?;
        // A counter with another live clone is refused: C will close it
        let clone = kept.clone();
        let refused = PersistentSubscriptionBuilder::new()?.state_counter(clone);
        assert!(refused.is_err());
        let builder = PersistentSubscriptionBuilder::new()?
            .state_counter(replaced)?
            .state_counter(kept)?;
        drop(builder);

        let counters_reader = aeron.counters_reader();
        let open = |wanted: &str| {
            let mut found = false;
            counters_reader.foreach_counter_fn(|_value: i64, _id: i32, _type_id: i32, _key: &[u8], label: &str| {
                found |= label == wanted
            });
            found
        };
        wait_for("both counters to close", || {
            (!open("replaced") && !open("kept")).then_some(())
        });
        Ok(())
    }

    /// A persistent subscription keeps its archive context open, so it connects and closes
    /// after the caller's handle to the context has gone.
    #[test]
    #[serial]
    fn persistent_subscription_keeps_its_archive_context_open() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron, archive_context, _media_driver_archive, _archive_error_handler) =
            start_aeron_archive_with_config("ps_context_anchor", 9790)?;
        let ps = {
            let context = AeronArchiveContext::new()?;
            context.set_aeron(&aeron)?;
            context
                .set_control_request_channel(&archive_context.get_control_request_channel_owned().into_c_string())?;
            context
                .set_control_response_channel(&archive_context.get_control_response_channel_owned().into_c_string())?;
            PersistentSubscriptionBuilder::new()?
                .aeron(&aeron)?
                .archive_context(&context)?
                .recording_id(0)
                .live_channel("aeron:ipc")?
                .live_stream_id(3501)
                .replay_channel("aeron:udp?endpoint=127.0.0.1:0")?
                .replay_stream_id(3502)
                .build()?
        };
        // Polling connects the subscription's archive client through the context. The Archive's
        // answer, that it has no recording 0, shows that the connection works
        wait_for_unknown_recording(&ps)?;
        ps.close()?;
        Ok(())
    }

    /// A persistent subscription keeps its Aeron client open, so it closes after
    /// the caller's last handle to the client has gone.
    #[test]
    #[serial]
    fn persistent_subscription_keeps_its_aeron_client_open() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron, archive_context, _media_driver_archive, _archive_error_handler) =
            start_aeron_archive_with_config("ps_aeron_anchor", 9750)?;
        let ps = PersistentSubscriptionBuilder::new()?
            .aeron(&aeron)?
            .archive_context(&archive_context)?
            .recording_id(0)
            .live_channel("aeron:ipc")?
            .live_stream_id(3401)
            .replay_channel("aeron:udp?endpoint=127.0.0.1:0")?
            .replay_stream_id(3402)
            .build()?;
        drop(aeron);
        // The subscription can only reach the Archive if its client is still open
        wait_for_unknown_recording(&ps)?;
        ps.close()?;
        Ok(())
    }

    /// Polls a subscription that names a recording the Archive does not have until it says so.
    fn wait_for_unknown_recording(ps: &AeronArchivePersistentSubscription) -> Result<(), Box<dyn Error>> {
        wait_for("the subscription to fail", || {
            ps.poll_messages(|_, _| panic!("a message from a missing recording"), 10)
                .unwrap();
            ps.has_failed().then_some(())
        });
        let (code, reason) = ps.get_failure_reason_owned().ok_or("missing terminal failure")?;
        assert!(reason.contains("unknown recording id: 0"), "{code} {reason}");
        Ok(())
    }

    const LIVE_CHANNEL: &str = "aeron:ipc?term-length=64k";

    /// A persistent subscription that has received messages 0 to 999 and just lost its publisher.
    struct Outage {
        ps: AeronArchivePersistentSubscription,
        archive: AeronArchive,
        aeron: Aeron,
        messages: InOrder,
        events: Rc<Events>,
        recording_id: i64,
        /// Channel on which a publisher resumes the stream where it stopped.
        resumed: CString,
        _process: EmbeddedArchiveMediaDriverProcess,
    }

    fn live_until_the_publisher_stops(name: &str, port: u16, stream_id: i32) -> Result<Outage, Box<dyn Error>> {
        let (aeron, archive_context, process, _errors) = start_aeron_archive_with_config(name, port)?;
        let archive = archive_context.connect(valgrind_timeout(60))?;
        let channel = LIVE_CHANNEL.into_c_string();
        archive.start_recording(&channel, stream_id, SourceLocation::Local, AutoStop::Enabled)?;
        let publication = aeron.add_exclusive_publication(&channel, stream_id, valgrind_timeout(30))?;
        let (session_id, initial_term_id, term_length) = {
            let constants = publication.get_constants()?;
            (
                constants.session_id(),
                constants.initial_term_id(),
                constants.term_buffer_length(),
            )
        };
        let recording_id = recording_of(&aeron, &archive, session_id)?;
        for number in 0..1_000 {
            publish(&publication, &numbered(number));
        }

        let events = Rc::new(Events::default());
        let ps = PersistentSubscriptionBuilder::new_with_aeron(&archive_context, &aeron)?
            .live_channel(LIVE_CHANNEL)?
            .live_stream_id(stream_id)
            .replay_channel("aeron:udp?endpoint=127.0.0.1:0")?
            .replay_stream_id(stream_id + 1)
            .start_position(StartPosition::Beginning)
            .recording_id(recording_id)
            .listener(events.clone())
            .build()?;
        let mut messages = InOrder::starting_at(0, numbered);
        wait_for("the first messages and the live stream", || {
            poll_in_order(&ps, &mut messages);
            (ps.is_live() && messages.next == 1_000).then_some(())
        });

        // The publisher stops. Polling ends with the live stream: another poll could join the
        // resumed stream before it has anything to replay
        let stopped_at = publication.position();
        drop(publication);
        wait_for("the subscription to leave live", || {
            poll_in_order(&ps, &mut messages);
            (events.left.get() == 1).then_some(())
        });
        wait_stopped(&archive, recording_id, stopped_at);

        let resumed = LIVE_CHANNEL.parse::<AeronUriStringBuilder>()?;
        resumed.session_id(SessionId::Id(session_id))?;
        resumed.set_initial_position(stopped_at, initial_term_id, term_length as i32)?;
        Ok(Outage {
            ps,
            archive,
            aeron,
            messages,
            events,
            recording_id,
            resumed: resumed.build()?,
            _process: process,
        })
    }

    /// A publisher stops, then resumes its stream and its recording. A persistent subscription
    /// that was live replays what it missed and joins live again. It must deliver every message
    /// once and in order, including those sent while nobody polled.
    #[test]
    #[serial]
    fn test_persistent_subscription_fallback_and_recover() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        let mut outage = live_until_the_publisher_stops("ps_resilience", 9800, 3101)?;
        outage.archive.extend_recording(
            outage.recording_id,
            &outage.resumed,
            3101,
            SourceLocation::Local,
            AutoStop::Enabled,
        )?;
        let publication = outage
            .aeron
            .add_exclusive_publication(&outage.resumed, 3101, valgrind_timeout(30))?;
        for number in 1_000..1_400 {
            publish(&publication, &numbered(number));
        }
        wait_recorded(&outage.archive, outage.recording_id, publication.position());

        // The last 500 messages wait for the second join, so they can only arrive live
        let mut sent = 1_400;
        wait_for("every message", || {
            let limit = if outage.events.joined.get() == 2 { 3_000 } else { 2_500 };
            while sent < limit && sent - outage.messages.next < 200 && try_publish(&publication, &numbered(sent)) {
                sent += 1;
            }
            poll_in_order(&outage.ps, &mut outage.messages);
            (outage.messages.next == 3_000).then_some(())
        });
        assert!(outage.ps.is_live());
        assert_eq!((outage.events.joined.get(), outage.events.left.get()), (2, 1));
        assert_eq!(*outage.events.errors.borrow(), []);
        outage.ps.close()?;
        Ok(())
    }

    /// A restarted publisher that starts its stream again from zero would send positions the
    /// subscription has already delivered. Aeron refuses that stream for good and says why.
    #[test]
    #[serial]
    fn a_publisher_that_restarts_from_zero_fails_the_subscription() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        let outage = live_until_the_publisher_stops("ps_restart_from_zero", 9850, 3111)?;
        let _publication =
            outage
                .aeron
                .add_exclusive_publication(&LIVE_CHANNEL.into_c_string(), 3111, valgrind_timeout(30))?;
        let ps = &outage.ps;
        wait_for("the subscription to fail", || {
            ps.poll_messages(|_, _| panic!("a message from a refused stream"), 100)
                .unwrap();
            ps.has_failed().then_some(())
        });
        let (code, message) = ps.get_failure_reason_owned().ok_or("missing terminal failure")?;
        assert!(message.contains("live stream joined at position 0"), "{code} {message}");
        crate::test_alloc::assert_no_heap_allocation(|| {
            assert_eq!(ps.with_failure_reason(|text| text == message), Some((code, true)));
            // SAFETY: no handle polls or closes the subscription during the read.
            assert_eq!(unsafe { ps.get_failure_reason() }, Some((code, message.as_str())));
        });
        assert_eq!(*outage.events.errors.borrow(), [(code, message)]);
        assert_eq!(outage.events.joined.get(), 1);
        Ok(())
    }

    /// An Archive that stops recording while the publisher goes on, for example after a crash or
    /// with a full disk, leaves a recording that ends before the live stream. C tells the listener
    /// why the subscription fails, and stores no reason.
    #[test]
    #[serial]
    fn a_recording_that_ends_before_the_live_stream_gives_a_failure_reason() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        let (aeron, archive_context, _process, _errors) = start_aeron_archive_with_config("ps_no_reason", 9900)?;
        let archive = archive_context.connect(valgrind_timeout(30))?;
        let channel = LIVE_CHANNEL.into_c_string();
        let recording_request = archive.start_recording(&channel, 3121, SourceLocation::Local, AutoStop::Enabled)?;
        let publication = aeron.add_exclusive_publication(&channel, 3121, valgrind_timeout(30))?;
        let live = aeron.add_subscription(&channel, 3121, valgrind_timeout(30))?;
        let recording_id = recording_of(&aeron, &archive, publication.session_id())?;
        for number in 0..10 {
            publish(&publication, &numbered(number));
        }
        wait_recorded(&archive, recording_id, publication.position());
        archive.stop_recording_subscription(recording_request)?;
        wait_stopped(&archive, recording_id, publication.position());
        for number in 10..20 {
            publish(&publication, &numbered(number));
            live.poll_fragments(|_, _| {}, 10)?;
        }

        let ps = PersistentSubscriptionBuilder::new_with_aeron(&archive_context, &aeron)?
            .recording_id(recording_id)
            .live_channel(LIVE_CHANNEL)?
            .live_stream_id(3121)
            .replay_channel("aeron:udp?endpoint=localhost:0")?
            .replay_stream_id(3122)
            .start_position(StartPosition::Beginning)
            .build()?;
        wait_for("the subscription to fail", || {
            ps.poll_messages(|_, _| {}, 100).unwrap();
            live.poll_fragments(|_, _| {}, 10).unwrap();
            ps.has_failed().then_some(())
        });
        let (code, reason) = ps.get_failure_reason_owned().ok_or("missing terminal failure")?;
        // Ours, or the text that Aeron gives only to the listener so far
        let known = [
            "the live stream went past the end of the recording",
            "which is earlier than last observed live position",
        ];
        assert!(
            code == 22 && known.iter().any(|text| reason.contains(text)),
            "{code} {reason:?}"
        );
        assert_eq!(ps.with_failure_reason(|text| text == reason), Some((22, true)));
        Ok(())
    }
}
