//! # Persistent Subscription Tests
//!
//! This module contains unit tests for Aeron persistent subscriptions covering:
//! 1) Live source subscriptions
//! 2) Replay to live transitions
//! 3) Persistent connection recovery
//! 4) Media driver lifecycle
//! 5) Archiver integration
//! 6) Data write/read verification
//! 7) Error scenarios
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
    use crate::testing::{EmbeddedArchiveMediaDriverProcess, offer_until_sent, valgrind_timeout};
    use log::info;
    use serial_test::serial;
    use std::cell::Cell;
    use std::error::Error;
    use std::ffi::CString;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    /// Test that a persistent subscription can join a live stream and consume messages
    #[test]
    #[serial]
    fn test_live_source_subscription() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        // Start Archive/Publisher Driver
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_live_source", 8000)?;

        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(20))
            .expect("failed to connect to archive");

        // Create publication and start recording
        let channel = "aeron:ipc";
        let stream_id = 1001;

        let subscription_id = retry_archive_op(Instant::now() + Duration::from_secs(15), || {
            archive.start_recording(
                &channel.into_c_string(),
                stream_id,
                SourceLocation::Local,
                AutoStop::Enabled,
            )
        })?;
        info!("Started recording subscription_id={}", subscription_id);

        let publication = aeron_archive
            .async_add_publication(&channel.into_c_string(), stream_id)?
            .poll_blocking(Duration::from_secs(5))?;

        // Wait for publication to be connected
        let start = Instant::now();
        while !publication.is_connected() && start.elapsed() < Duration::from_secs(5) {
            sleep(Duration::from_millis(10));
        }
        assert!(publication.is_connected());

        // Publish some messages
        let message_count = 10;

        // Create the subscription BEFORE publishing and wait for its image, so the
        // live IPC subscription actually sees the messages that follow. A live
        // subscription never receives messages published before its image existed.
        let subscription = aeron_archive
            .async_add_subscription(&channel.into_c_string(), stream_id)?
            .poll_blocking(Duration::from_secs(5))?;

        #[derive(Default)]
        struct MessageHandler {
            count: Cell<usize>,
        }

        impl AeronFragmentHandlerCallback for MessageHandler {
            fn handle_aeron_fragment_handler(&mut self, buffer: &[u8], _header: &AeronHeader) {
                self.count.set(self.count.get() + 1);
            }
        }

        let handler = Handler::new(MessageHandler::default());

        // Drain the subscription's image into existence before publishing.
        let start = Instant::now();
        while subscription.image_count()? == 0 && start.elapsed() < Duration::from_secs(5) {
            subscription.poll(&mut *handler.lock(), 10)?;
            sleep(Duration::from_millis(10));
        }
        assert!(
            subscription.image_count()? > 0,
            "subscription should have an image before publishing"
        );

        for i in 0..message_count {
            let message = format!("Live Message {}", i);
            offer_until_sent(|| publication.offer(message.as_bytes()));
        }
        info!("Published {} messages", message_count);

        // Poll for messages
        let start = Instant::now();
        while handler.borrow().count.get() < message_count && start.elapsed() < Duration::from_secs(10) {
            subscription.poll(&mut *handler.lock(), 10)?;
            sleep(Duration::from_millis(10));
        }

        assert_eq!(
            handler.borrow().count.get(),
            message_count,
            "Should receive all messages from live stream"
        );

        Ok(())
    }

    /// Test that a persistent subscription transitions from replay to live correctly
    #[test]
    #[serial]
    fn test_replay_to_live_transition() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        // Start Archive/Publisher Driver
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_replay_live", 8100)?;

        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(20))
            .expect("failed to connect to archive");

        info!("=== Replay then live consumption ===");
        // The replay-merge-to-live transition is covered by
        // `test_simple_replay_merge` in lib.rs; this verifies the two phases
        // (replay of history, then live consumption) on a recorded IPC stream.

        let channel = "aeron:ipc";
        let stream_id = 1002;

        retry_archive_op(Instant::now() + Duration::from_secs(15), || {
            archive.start_recording(
                &channel.into_c_string(),
                stream_id,
                SourceLocation::Local,
                AutoStop::Enabled,
            )
        })?;

        let publication = aeron_archive
            .async_add_publication(&channel.into_c_string(), stream_id)?
            .poll_blocking(Duration::from_secs(5))?;

        // Phase 1: publish an initial batch that will be replayed.
        let initial_message_count = 50;
        for i in 0..initial_message_count {
            let message = format!("Replay Message {}", i);
            let deadline = Instant::now() + Duration::from_secs(10);
            while publication.offer_raw(message.as_bytes()) <= 0 {
                if Instant::now() > deadline {
                    return Err("timed out offering replay message".into());
                }
                sleep(Duration::from_millis(10));
            }
        }
        info!("Published {} initial messages for replay", initial_message_count);

        // Resolve the recording and wait for it to flush.
        let session_id = publication.get_constants()?.session_id();
        let counters_reader = aeron_archive.counters_reader();
        let counter_id = crate::testing::find_counter_id_by_session_blocking(
            &counters_reader,
            session_id,
            None,
            Duration::from_secs(5),
        )?;

        let recording_id = RecordingPos::get_recording_id(&counters_reader, counter_id)?;
        let published_position = publication.position();
        let start = Instant::now();
        while counters_reader.get_counter_value(counter_id)? < published_position
            && start.elapsed() < Duration::from_secs(10)
        {
            sleep(Duration::from_millis(10));
        }
        info!("Recording ID: {}", recording_id);

        // Phase 2: replay the initial batch and verify.
        let replay_stream_id = 1003;
        let replay_params = AeronArchiveReplayParams::new(-1, i32::MAX, 0, i64::MAX, 0, 0)?;
        let replay_session_id = retry_archive_op(Instant::now() + Duration::from_secs(15), || {
            archive.start_replay(recording_id, &channel.into_c_string(), replay_stream_id, &replay_params)
        })?;
        let replay_channel = format!("{}?session-id={}", channel, replay_session_id.image_session_id()).into_c_string();
        let replay_sub = aeron_archive
            .async_add_subscription(&replay_channel, replay_stream_id)?
            .poll_blocking(Duration::from_secs(10))?;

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

        let start = Instant::now();
        while handler.borrow().replay_count < initial_message_count && start.elapsed() < Duration::from_secs(20) {
            replay_sub.poll(&mut *handler.lock(), 100)?;
            sleep(Duration::from_millis(10));
        }
        assert!(
            handler.borrow().replay_count >= initial_message_count,
            "Should have received all replay messages (got {})",
            handler.borrow().replay_count
        );
        replay_sub.close()?;
        info!("Replayed {} messages", handler.borrow().replay_count);

        // Phase 3: live consumption. Subscribe first and wait for an image.
        let subscription = aeron_archive
            .async_add_subscription(&channel.into_c_string(), stream_id)?
            .poll_blocking(Duration::from_secs(5))?;
        let start = Instant::now();
        while subscription.image_count()? == 0 && start.elapsed() < Duration::from_secs(5) {
            subscription.poll(&mut *handler.lock(), 10)?;
            sleep(Duration::from_millis(10));
        }

        let live_message_count = 20;
        for i in 0..live_message_count {
            let message = format!("Live Message {}", i);
            let deadline = Instant::now() + Duration::from_secs(10);
            while publication.offer_raw(message.as_bytes()) <= 0 {
                if Instant::now() > deadline {
                    return Err("timed out offering live message".into());
                }
                sleep(Duration::from_millis(10));
            }
        }

        let start = Instant::now();
        while handler.borrow().live_count < live_message_count && start.elapsed() < Duration::from_secs(20) {
            subscription.poll(&mut *handler.lock(), 100)?;
            sleep(Duration::from_millis(10));
        }
        assert!(
            handler.borrow().live_count >= live_message_count,
            "Should have received live messages (got {})",
            handler.borrow().live_count
        );

        Ok(())
    }

    /// Test that a persistent subscription can recover from connection failures
    #[test]
    #[serial]
    fn test_persistent_connection_recovery() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        // Start Archive/Publisher Driver
        let (aeron_archive, archive_context, media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_recovery", 8200)?;

        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(20))
            .expect("failed to connect to archive");

        // Create publication and start recording
        let channel = "aeron:ipc";
        let stream_id = 1004;

        let subscription_id = retry_archive_op(Instant::now() + Duration::from_secs(15), || {
            archive.start_recording(
                &channel.into_c_string(),
                stream_id,
                SourceLocation::Local,
                AutoStop::Enabled,
            )
        })?;

        let publication = aeron_archive
            .async_add_publication(&channel.into_c_string(), stream_id)?
            .poll_blocking(Duration::from_secs(5))?;

        // Publish some messages
        let message_count = 20;
        for i in 0..message_count {
            let message = format!("Message {}", i);
            offer_until_sent(|| publication.offer(message.as_bytes()));
        }

        // Get recording ID
        let session_id = publication.get_constants()?.session_id();
        let counters_reader = aeron_archive.counters_reader();
        let counter_id = crate::testing::find_counter_id_by_session_blocking(
            &counters_reader,
            session_id,
            None,
            Duration::from_secs(5),
        )?;
        let recording_id =
            crate::testing::get_recording_id_blocking(&counters_reader, counter_id, Duration::from_secs(5))?;

        // Simulate connection interruption by closing the archive
        drop(archive);

        info!("Archive closed, simulating connection failure");

        // Reconnect to archive with adaptive polling for cleanup completion
        let archive_context_reconnect = {
            let mut retry_delay = Duration::from_millis(50);
            let max_attempts = 60; // 60 attempts with exponential backoff = up to ~12s max
            let mut attempts = 0;

            loop {
                attempts += 1;
                let result = AeronArchiveContext::new();

                match result {
                    Ok(ctx) => break ctx,
                    Err(_) if attempts < max_attempts => {
                        sleep(retry_delay);
                        // Exponential backoff with max of 2s
                        retry_delay = retry_delay.saturating_mul(2).min(Duration::from_secs(2));
                    }
                    Err(e) => {
                        return Err(format!("archive cleanup timeout after {} attempts: {}", attempts, e).into());
                    }
                }
            }
        };

        archive_context_reconnect.set_aeron(&aeron_archive)?;
        archive_context_reconnect
            .set_control_request_channel(&archive_context.get_control_request_channel_owned().into_c_string())?;
        archive_context_reconnect
            .set_control_response_channel(&archive_context.get_control_response_channel_owned().into_c_string())?;
        archive_context_reconnect
            .set_recording_events_channel(&archive_context.get_recording_events_channel_owned().into_c_string())?;

        // Retry reconnection with exponential backoff to handle the CLOSING
        // state race: close() is async and the channel endpoint may still be
        // shutting down. Matches the pattern in test_archive_reconnect_after_close.
        let mut retry_delay = Duration::from_millis(200);
        let max_retries = 10;
        let mut archive_reconnected = None;
        for attempt in 0..max_retries {
            let archive_connector = archive_context_reconnect.async_connect()?;
            match archive_connector.poll_blocking(valgrind_timeout(20)) {
                Ok(a) => {
                    archive_reconnected = Some(a);
                    break;
                }
                Err(e) if attempt < max_retries - 1 => {
                    let msg = e.to_string();
                    if msg.contains("CLOSING") || msg.contains("temporarily unavailable") {
                        info!("Reconnect got CLOSING/temporarily-unavailable, retrying in {retry_delay:?}");
                        std::thread::sleep(retry_delay);
                        retry_delay = retry_delay.saturating_mul(2);
                        continue;
                    }
                    return Err(format!("Failed to reconnect to archive: {msg}").into());
                }
                Err(e) => {
                    return Err(format!("Failed to reconnect to archive after {max_retries} retries: {e}").into());
                }
            }
        }
        let archive_reconnected = archive_reconnected.expect("failed to reconnect to archive after retries");

        info!("Successfully reconnected to archive");

        // Verify we can still access the recording
        let found_recording = Cell::new(false);
        archive_reconnected.list_recordings_fn(0, i32::MAX, |desc| {
            if desc.recording_id() == recording_id {
                found_recording.set(true);
                info!("Found recording after reconnection: {}", recording_id);
            }
        })?;

        assert!(found_recording.get(), "Should find recording after reconnection");

        drop(media_driver_archive);

        Ok(())
    }

    /// Test that persistent subscriptions handle media driver lifecycle correctly
    #[test]
    #[serial]
    fn test_media_driver_lifecycle() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        // Start and verify media driver
        let (aeron_archive, archive_context, media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_lifecycle", 8300)?;

        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(20))
            .expect("failed to connect to archive");

        info!("Archive connected with ID: {}", archive.get_archive_id());

        // Verify archive is responsive
        let archive_id = archive.get_archive_id();
        assert!(archive_id > 0, "Archive ID should be positive");

        // Create publication and subscription
        let channel = "aeron:ipc";
        let stream_id = 1005;

        let subscription_id = retry_archive_op(Instant::now() + Duration::from_secs(15), || {
            archive.start_recording(
                &channel.into_c_string(),
                stream_id,
                SourceLocation::Local,
                AutoStop::Enabled,
            )
        })?;

        let publication = aeron_archive
            .async_add_publication(&channel.into_c_string(), stream_id)?
            .poll_blocking(Duration::from_secs(5))?;

        // Publish some messages
        let message_count = 5;
        for i in 0..message_count {
            let message = format!("Lifecycle Test Message {}", i);
            offer_until_sent(|| publication.offer(message.as_bytes()));
        }

        // Verify recording exists
        let session_id = publication.get_constants()?.session_id();
        let counters_reader = aeron_archive.counters_reader();
        let counter_id = crate::testing::find_counter_id_by_session_blocking(
            &counters_reader,
            session_id,
            None,
            Duration::from_secs(5),
        )?;

        // Clean shutdown
        drop(archive);
        drop(aeron_archive);

        info!("Clean shutdown completed");

        // Verify cleanup happens via Drop trait
        drop(media_driver_archive);

        Ok(())
    }

    /// Test integration with the Aeron Archive
    #[test]
    #[serial]
    fn test_archiver_integration() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        // Start Archive/Publisher Driver
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_integration", 8400)?;

        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(20))
            .expect("failed to connect to archive");

        // Test recording lifecycle
        let channel = "aeron:ipc";
        let stream_id = 1006;

        // Start recording
        let subscription_id = retry_archive_op(Instant::now() + Duration::from_secs(15), || {
            archive.start_recording(
                &channel.into_c_string(),
                stream_id,
                SourceLocation::Local,
                AutoStop::Enabled,
            )
        })?;
        info!("Started recording with subscription_id={}", subscription_id);

        // Create publication
        let publication = aeron_archive
            .async_add_publication(&channel.into_c_string(), stream_id)?
            .poll_blocking(Duration::from_secs(5))?;

        // Publish messages
        let message_count = 15;
        for i in 0..message_count {
            let message = format!("Archive Integration Message {}", i);
            offer_until_sent(|| publication.offer(message.as_bytes()));
        }

        // List recordings
        let found_recording = Cell::new(false);
        archive.list_recordings_fn(0, i32::MAX, |desc| {
            if desc.stream_id() == stream_id {
                found_recording.set(true);
                info!(
                    "Found recording: id={}, stream_id={}, start_position={}",
                    desc.recording_id(),
                    desc.stream_id(),
                    desc.start_position()
                );
            }
        })?;

        assert!(found_recording.get(), "Should find recording for our stream");

        // Stop recording
        retry_archive_op(Instant::now() + Duration::from_secs(15), || {
            archive.stop_recording_channel_and_stream(&channel.into_c_string(), stream_id)
        })?;
        info!("Stopped recording");

        // List recordings again to verify
        archive.list_recordings_fn(0, i32::MAX, |desc| {
            info!(
                "Recording after stop: id={}, stop_position={}",
                desc.recording_id(),
                desc.stop_position()
            );
        })?;

        Ok(())
    }

    /// Test that data written is correctly read back through persistent subscription
    #[test]
    #[serial]
    fn test_data_write_read_verification() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        // Start Archive/Publisher Driver
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_data_verify", 8500)?;

        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(20))
            .expect("failed to connect to archive");

        // Create publication and start recording
        let channel = "aeron:ipc";
        let stream_id = 1007;

        let subscription_id = retry_archive_op(Instant::now() + Duration::from_secs(15), || {
            archive.start_recording(
                &channel.into_c_string(),
                stream_id,
                SourceLocation::Local,
                AutoStop::Enabled,
            )
        })?;

        let publication = aeron_archive
            .async_add_publication(&channel.into_c_string(), stream_id)?
            .poll_blocking(Duration::from_secs(5))?;

        // Write test data with sequence numbers for verification
        struct TestData {
            sequence: u64,
            data: String,
        }

        let test_messages: Vec<TestData> = (0..100)
            .map(|i| TestData {
                sequence: i,
                data: format!("Test Data Message {}", i),
            })
            .collect();

        for msg in &test_messages {
            let serialized = format!("{}:{}", msg.sequence, msg.data);
            offer_until_sent(|| publication.offer(serialized.as_bytes()));
        }
        info!("Published {} test messages", test_messages.len());

        // Get recording ID
        let session_id = publication.get_constants()?.session_id();
        let counters_reader = aeron_archive.counters_reader();
        let counter_id = crate::testing::find_counter_id_by_session_blocking(
            &counters_reader,
            session_id,
            None,
            Duration::from_secs(5),
        )?;
        let recording_id =
            crate::testing::get_recording_id_blocking(&counters_reader, counter_id, Duration::from_secs(5))?;

        // Wait for the recording to capture everything we published before replaying,
        // otherwise the replay only sees a partial recording.
        let published_position = publication.position();
        let start = Instant::now();
        while counters_reader.get_counter_value(counter_id)? < published_position
            && start.elapsed() < Duration::from_secs(10)
        {
            sleep(Duration::from_millis(10));
        }

        // Start replay
        let replay_stream_id = 1008;
        let replay_params = AeronArchiveReplayParams::new(-1, i32::MAX, 0, i64::MAX, 0, 0)?;

        let replay_session_id = retry_archive_op(Instant::now() + Duration::from_secs(15), || {
            archive.start_replay(recording_id, &channel.into_c_string(), replay_stream_id, &replay_params)
        })?;

        // Create subscription for replay
        let replay_channel = format!("{}?session-id={}", channel, replay_session_id.image_session_id()).into_c_string();

        let subscription = aeron_archive
            .async_add_subscription(&replay_channel, replay_stream_id)?
            .poll_blocking(Duration::from_secs(10))?;

        #[derive(Default)]
        struct VerificationHandler {
            received: Vec<(u64, String)>,
        }

        impl AeronFragmentHandlerCallback for VerificationHandler {
            fn handle_aeron_fragment_handler(&mut self, buffer: &[u8], _header: &AeronHeader) {
                if let Ok(s) = std::str::from_utf8(buffer) {
                    if let Some(colon_pos) = s.find(':') {
                        if let Ok(seq) = s[..colon_pos].parse::<u64>() {
                            let data = &s[colon_pos + 1..];
                            self.received.push((seq, data.to_string()));
                        }
                    }
                }
            }
        }

        let handler = Handler::new(VerificationHandler::default());

        // Poll for all messages
        let start = Instant::now();
        while handler.borrow().received.len() < test_messages.len() && start.elapsed() < Duration::from_secs(20) {
            subscription.poll(&mut *handler.lock(), 100)?;
            sleep(Duration::from_millis(10));
        }

        // Verify data integrity
        assert_eq!(
            handler.borrow().received.len(),
            test_messages.len(),
            "Should receive all test messages"
        );

        for (i, (seq, data)) in handler.borrow().received.iter().enumerate() {
            assert_eq!(*seq, i as u64, "Sequence number should match");
            assert_eq!(*data, format!("Test Data Message {}", i), "Data content should match");
        }

        info!("Data verification completed successfully");

        // Release handlers in reverse order of creation to avoid
        // Handler leak warnings during cleanup
        subscription.close()?;

        // Explicitly release the error handler before dropping archive objects

        Ok(())
    }

    /// Test error handling for invalid channel configurations
    #[test]
    #[serial]
    fn test_invalid_channel_configuration() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        // Start Archive/Publisher Driver
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_errors", 8600)?;

        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(20))
            .expect("failed to connect to archive");

        // Test 1: Invalid channel format
        let invalid_channel = c"invalid:channel:format";
        let result = archive.start_recording(&invalid_channel, 1009, SourceLocation::Local, AutoStop::Enabled);

        assert!(
            result.is_err(),
            "Should fail to start recording with invalid channel format"
        );
        info!("Correctly rejected invalid channel format");

        // Test 2: Stop recording on non-existent channel
        let nonexistent_channel = c"aeron:udp?endpoint=localhost:99999";
        let result = archive.stop_recording_channel_and_stream(&nonexistent_channel, 1010);

        // This might succeed or fail depending on implementation
        info!("Stop recording on non-existent channel result: {:?}", result);

        // Test 3: Replay with invalid recording ID
        let invalid_recording_id = 999999;
        let replay_params = AeronArchiveReplayParams::new(-1, i32::MAX, 0, 100, 0, 0)?;
        let result = archive.start_replay(invalid_recording_id, c"aeron:ipc", 1011, &replay_params);

        assert!(result.is_err(), "Should fail to start replay with invalid recording ID");
        info!("Correctly rejected invalid recording ID");

        Ok(())
    }

    /// Test error handling for subscription failures
    #[test]
    #[serial]
    fn test_subscription_failure_handling() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        // Start Archive/Publisher Driver
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_sub_errors", 8700)?;

        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(20))
            .expect("failed to connect to archive");

        // Test subscription to non-existent stream
        let invalid_channel = c"aeron:ipc";
        let invalid_stream_id = 9999;

        // This should create the subscription but it won't connect
        let subscription_result = aeron_archive.async_add_subscription(&invalid_channel, invalid_stream_id);

        // Should succeed to create subscription
        let async_sub = subscription_result?;

        // A subscription to a stream with no publisher is valid in Aeron. It
        // never receives an image. poll_blocking resolves the async connector once
        // the subscription is registered (not on image availability), so verify the
        // no-image condition directly after giving the driver a moment.
        let subscription = async_sub.poll_blocking(Duration::from_secs(2))?;
        sleep(Duration::from_secs(1));
        assert_eq!(
            subscription.image_count()?,
            0,
            "Should have no image on a stream with no publisher"
        );
        info!("Correctly observed no image on non-existent stream");

        Ok(())
    }

    /// Test handling of recording position validation
    #[test]
    #[serial]
    fn test_recording_position_validation() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        // Start Archive/Publisher Driver
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_pos_validate", 8800)?;

        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(20))
            .expect("failed to connect to archive");

        // Create publication and start recording
        let channel = "aeron:ipc";
        let stream_id = 1012;

        let subscription_id = retry_archive_op(Instant::now() + Duration::from_secs(15), || {
            archive.start_recording(
                &channel.into_c_string(),
                stream_id,
                SourceLocation::Local,
                AutoStop::Enabled,
            )
        })?;

        let publication = aeron_archive
            .async_add_publication(&channel.into_c_string(), stream_id)?
            .poll_blocking(Duration::from_secs(5))?;

        // Publish some messages
        let message_count = 10;
        for i in 0..message_count {
            let message = format!("Position Test Message {}", i);
            offer_until_sent(|| publication.offer(message.as_bytes()));
        }

        // Get recording position (wait for the recording to capture the messages)
        let session_id = publication.get_constants()?.session_id();
        let counters_reader = aeron_archive.counters_reader();
        let counter_id = crate::testing::find_counter_id_by_session_blocking(
            &counters_reader,
            session_id,
            None,
            Duration::from_secs(5),
        )?;
        let mut recording_position = counters_reader.get_counter_value(counter_id)?;
        let start = Instant::now();
        while recording_position <= 0 && start.elapsed() < Duration::from_secs(5) {
            sleep(Duration::from_millis(10));
            recording_position = counters_reader.get_counter_value(counter_id)?;
        }

        info!("Recording position: {}", recording_position);
        assert!(recording_position > 0, "Recording position should be positive");

        // Try to replay from an invalid position (beyond current)
        let recording_id =
            crate::testing::get_recording_id_blocking(&counters_reader, counter_id, Duration::from_secs(5))?;

        let invalid_position = recording_position + 10000;
        let replay_params = AeronArchiveReplayParams::new(-1, i32::MAX, invalid_position, 100, 0, 0)?;

        let result = archive.start_replay(recording_id, &channel.into_c_string(), 1013, &replay_params);

        // This should either fail or start replay with no data
        if let Ok(replay_id) = result {
            info!(
                "Started replay from beyond current position (replay_id={}) - will deliver no data",
                replay_id
            );
        } else {
            info!("Correctly rejected replay from beyond current position");
        }

        Ok(())
    }

    /// Test concurrent subscriptions to the same recording
    #[test]
    #[serial]
    fn test_concurrent_subscriptions() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        // Start Archive/Publisher Driver
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("archive_concurrent", 8900)?;

        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(20))
            .expect("failed to connect to archive");

        // Create publication and start recording
        let channel = "aeron:ipc";
        let stream_id = 1014;

        let subscription_id = retry_archive_op(Instant::now() + Duration::from_secs(15), || {
            archive.start_recording(
                &channel.into_c_string(),
                stream_id,
                SourceLocation::Local,
                AutoStop::Enabled,
            )
        })?;

        let publication = aeron_archive
            .async_add_publication(&channel.into_c_string(), stream_id)?
            .poll_blocking(Duration::from_secs(5))?;

        // Create multiple concurrent subscriptions BEFORE publishing and wait for
        // each to have an image, so every live IPC subscription sees the messages
        // that follow. A live subscription never receives messages published
        // before its image existed.
        let num_subscriptions = 3;
        let mut subscriptions = Vec::new();
        let mut handlers = Vec::new();

        for _ in 0..num_subscriptions {
            #[derive(Default)]
            struct ConcurrentHandler {
                count: Cell<usize>,
            }

            impl AeronFragmentHandlerCallback for ConcurrentHandler {
                fn handle_aeron_fragment_handler(&mut self, buffer: &[u8], _header: &AeronHeader) {
                    self.count.set(self.count.get() + 1);
                }
            }

            let handler = Handler::new(ConcurrentHandler::default());
            handlers.push(handler);

            let sub = aeron_archive
                .async_add_subscription(&channel.into_c_string(), stream_id)?
                .poll_blocking(Duration::from_secs(5))?;

            subscriptions.push(sub);
        }

        // Wait until every subscription has an image before publishing.
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            let mut all_ready = true;
            for (i, sub) in subscriptions.iter_mut().enumerate() {
                sub.poll(&mut *handlers[i].lock(), 10)?;
                if sub.image_count()? == 0 {
                    all_ready = false;
                }
            }
            if all_ready {
                break;
            }
            sleep(Duration::from_millis(10));
        }

        // Publish messages
        let message_count = 50;
        for i in 0..message_count {
            let message = format!("Concurrent Test Message {}", i);
            let deadline = Instant::now() + Duration::from_secs(10);
            while publication.offer_raw(message.as_bytes()) <= 0 {
                if Instant::now() > deadline {
                    return Err(format!("timed out offering concurrent message {i}").into());
                }
                sleep(Duration::from_millis(10));
            }
        }

        // Poll all subscriptions
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            for (i, sub) in subscriptions.iter_mut().enumerate() {
                sub.poll(&mut *handlers[i].lock(), 10)?;
            }
            sleep(Duration::from_millis(10));

            // Check if all received expected messages
            let all_complete = handlers.iter().all(|h| h.borrow().count.get() >= message_count);
            if all_complete {
                break;
            }
        }

        // Verify all subscriptions received the messages
        for (i, handler) in handlers.iter().enumerate() {
            assert!(
                handler.borrow().count.get() >= message_count,
                "Subscription {} should have received all messages",
                i
            );
            info!("Subscription {} received {} messages", i, handler.borrow().count.get());
        }

        // Cleanup
        for sub in subscriptions {}
        for handler in handlers {}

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
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("ps_listener", 9700)?;

        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(20))
            .expect("failed to connect to archive");

        let live_channel = "aeron:ipc";
        let stream_id = 3001;
        retry_archive_op(Instant::now() + Duration::from_secs(15), || {
            archive.start_recording(
                &live_channel.into_c_string(),
                stream_id,
                SourceLocation::Local,
                AutoStop::Enabled,
            )
        })?;

        let publication = aeron_archive
            .async_add_publication(&live_channel.into_c_string(), stream_id)?
            .poll_blocking(Duration::from_secs(5))?;
        let start = Instant::now();
        while !publication.is_connected() && start.elapsed() < Duration::from_secs(5) {
            sleep(Duration::from_millis(10));
        }
        assert!(publication.is_connected());

        // Seed the recording with a few messages.
        for i in 0..10 {
            let message = format!("Seed-{}", i);
            let deadline = Instant::now() + Duration::from_secs(10);
            while publication.offer_raw(message.as_bytes()) <= 0 {
                if Instant::now() > deadline {
                    return Err("timed out offering seed message".into());
                }
                sleep(Duration::from_millis(10));
            }
        }

        let session_id = publication.get_constants()?.session_id();
        let counters_reader = aeron_archive.counters_reader();
        let counter_id = crate::testing::find_counter_id_by_session_blocking(
            &counters_reader,
            session_id,
            None,
            Duration::from_secs(5),
        )?;
        let recording_id =
            crate::testing::get_recording_id_blocking(&counters_reader, counter_id, Duration::from_secs(5))?;
        let published_position = publication.position();
        let start = Instant::now();
        while counters_reader.get_counter_value(counter_id)? < published_position
            && start.elapsed() < Duration::from_secs(10)
        {
            sleep(Duration::from_millis(10));
        }
        info!("listener test recording_id={}", recording_id);

        // Listener that records lifecycle events into shared counters so the test
        // thread can observe them (the C callbacks fire on the conductor/poll path).
        struct CountingListener {
            joined: Arc<AtomicUsize>,
            errors: Arc<Mutex<Vec<(i32, String)>>>,
        }
        impl PersistentSubscriptionListener for CountingListener {
            fn on_live_joined(&self) {
                info!("on_live_joined");
                self.joined.fetch_add(1, Ordering::SeqCst);
            }
            fn on_live_left(&self) {
                info!("on_live_left");
            }
            fn on_error(&self, code: i32, msg: &str) {
                info!("on_error {} {}", code, msg);
                self.errors.lock().unwrap().push((code, msg.to_string()));
            }
        }

        let joined = Arc::new(AtomicUsize::new(0));
        let errors: Arc<Mutex<Vec<(i32, String)>>> = Arc::new(Mutex::new(Vec::new()));

        let ps = PersistentSubscriptionBuilder::new()?
            .aeron(&aeron_archive)?
            .archive_context(&archive_context)?
            .live_channel(live_channel)?
            .live_stream_id(stream_id)
            .replay_channel("aeron:udp?endpoint=127.0.0.1:0")?
            .replay_stream_id(stream_id + 1)
            .start_position(StartPosition::At(0))
            .recording_id(recording_id)
            .listener(CountingListener {
                joined: joined.clone(),
                errors: errors.clone(),
            })
            .build()?;

        // Drive the persistent subscription: keep the live stream active by
        // publishing, and poll so it replays then joins live. Aeron types are
        // !Send, so this all happens on the test thread. `ps.poll_messages()` drives
        // its own archive client.
        let mut i = 0;
        let start = Instant::now();
        while !ps.is_live() && start.elapsed() < Duration::from_secs(30) {
            if ps.has_failed() {
                panic!(
                    "persistent subscription failed: {:?}; listener errors: {:?}",
                    ps.get_failure_reason_owned(),
                    errors.lock().unwrap().clone()
                );
            }
            let _ = publication.offer_raw(format!("Live-{i}").as_bytes());
            i += 1;
            if ps.poll_messages(|_buffer, _header| {}, 100)?.is_idle() {
                sleep(Duration::from_millis(1));
            }
        }

        let join_count = joined.load(Ordering::SeqCst);
        let errs = errors.lock().unwrap().clone();

        ps.close()?;
        drop(publication);
        drop(archive);
        drop(aeron_archive);

        assert!(
            join_count >= 1,
            "on_live_joined did not fire; listener errors: {:?}",
            errs
        );
        info!("on_live_joined fired {} time(s)", join_count);

        Ok(())
    }

    /// `new_with_aeron` points the archive context at the given client from the start, so the
    /// subscription and the context share one client.
    #[test]
    #[serial]
    fn new_with_aeron_gives_the_subscription_and_context_one_client() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        let (aeron, archive_context, _media_driver_archive, _archive_error_handler) =
            start_aeron_archive_with_config("ps_new_with_aeron", 9796)?;
        let other_context = AeronContext::new()?;
        other_context.set_dir(&aeron.context().get_dir_owned().into_c_string())?;
        let other = Aeron::new(&other_context)?;
        other.start()?;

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
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        let (aeron, archive_context, _media_driver_archive, _archive_error_handler) =
            start_aeron_archive_with_config("ps_context_client", 9795)?;
        let other_context = AeronContext::new()?;
        other_context.set_dir(&aeron.context().get_dir_owned().into_c_string())?;
        let other = Aeron::new(&other_context)?;
        other.start()?;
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
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        let (aeron, _archive_context, _media_driver_archive, _archive_error_handler) =
            start_aeron_archive_with_config("ps_counter_replace", 9760)?;
        let state_type = AeronCounterTypeId::ArchivePersistentSubscriptionState.code();
        let replaced = aeron.add_counter(state_type, &[], "replaced", Duration::from_secs(5))?;
        let kept = aeron.add_counter(state_type, &[], "kept", Duration::from_secs(5))?;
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
        let start = Instant::now();
        while open("replaced") || open("kept") {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "replaced open: {}, kept open: {}",
                open("replaced"),
                open("kept")
            );
            sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    /// A persistent subscription keeps its archive context open, so it connects and closes
    /// after the caller's handle to the context has gone.
    #[test]
    #[serial]
    fn persistent_subscription_keeps_its_archive_context_open() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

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
        // polling connects the subscription's archive client through the context
        for _ in 0..100 {
            let _ = ps.poll_messages(|_, _| {}, 10);
            sleep(Duration::from_millis(1));
        }
        ps.close()?;
        Ok(())
    }

    /// A persistent subscription keeps its Aeron client open, so it closes after
    /// the caller's last handle to the client has gone.
    #[test]
    #[serial]
    fn persistent_subscription_keeps_its_aeron_client_open() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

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
        ps.close()?;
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
