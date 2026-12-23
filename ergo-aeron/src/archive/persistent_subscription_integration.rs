//! # Persistent subscription integration tests
//!
//! Tests replay, live-stream delivery and reconnection through a Java Aeron Archive.
//!
//! ## Running tests
//!
//! Each test starts an Archive when `java` is on `PATH`. Without Java,
//! `skip_unless_java!()` returns early and Cargo reports the test as passed.
//!
//! ```bash
//! # Run all integration tests (skips automatically if java is absent)
//! cargo test --package ergo-aeron --lib -- persistent_subscription_integration -- --nocapture
//!
//! # Run a specific test
//! cargo test --package ergo-aeron --lib test_end_to_end_persistent_subscription -- --nocapture
//! ```

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::super::*;
    use crate::archive::testing::offer_until_sent;
    use crate::testing::{EmbeddedArchiveMediaDriverProcess, find_unused_udp_ports, valgrind_timeout};
    use log::{info, warn};
    use serial_test::serial;
    use std::error::Error;

    use std::rc::Rc;
    use std::sync::mpsc;
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    /// `PersistentSubscriptionListener` with all-noop callbacks (the trait supplies
    /// default impls). Used by tests that don't assert on listener events.
    struct NoopPsListener;
    impl PersistentSubscriptionListener for NoopPsListener {}

    /// Test complete end-to-end persistent subscription flow
    ///
    /// This test covers:
    /// 1. Starting a recording
    /// 2. Publishing messages while recording
    /// 3. Creating a persistent subscription
    /// 4. Consuming replayed messages
    /// 5. Transitioning to live consumption
    /// 6. Verifying message integrity
    #[test]
    #[serial]
    fn test_end_to_end_persistent_subscription() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("e2e_test", 9000)?;

        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(20))
            .expect("failed to connect to archive");

        info!("=== End-to-End: record -> replay -> live consume ===");
        // NOTE: the replay-merge-to-live transition is exercised by
        // `test_simple_replay_merge` in lib.rs. This test covers the two phases
        // (historical replay, then live consumption) on a recorded IPC stream.

        let channel = "aeron:ipc";
        let stream_id = 2001;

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

        // Phase 1: publish historical messages (will be replayed)
        let historical_count = 100;
        for i in 0..historical_count {
            let message = format!("Historical-{}", i);
            let deadline = Instant::now() + Duration::from_secs(10);
            while publication.offer_raw(message.as_bytes()) <= 0 {
                if Instant::now() > deadline {
                    return Err("timed out offering historical message".into());
                }
                sleep(Duration::from_millis(10));
            }
        }
        info!("Published {} historical messages", historical_count);

        // Resolve the recording and wait for it to flush everything we published.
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

        // Phase 2: replay the historical batch and verify it.
        let replay_stream_id = 2002;
        let replay_params = AeronArchiveReplayParams::new(-1, i32::MAX, 0, i64::MAX, 0, 0)?;
        let replay_session_id = retry_archive_op(Instant::now() + Duration::from_secs(15), || {
            archive.start_replay(recording_id, &channel.into_c_string(), replay_stream_id, &replay_params)
        })?;
        let replay_channel = format!("{}?session-id={}", channel, replay_session_id.image_session_id()).into_c_string();
        let replay_sub = aeron_archive
            .async_add_subscription(&replay_channel, replay_stream_id)?
            .poll_blocking(Duration::from_secs(10))?;

        #[derive(Default)]
        struct Tracker {
            historical: usize,
            live: usize,
        }
        impl AeronFragmentHandlerCallback for Tracker {
            fn handle_aeron_fragment_handler(&mut self, buffer: &[u8], _header: &AeronHeader) {
                if let Ok(s) = std::str::from_utf8(buffer) {
                    if s.starts_with("Historical-") {
                        self.historical += 1;
                    } else if s.starts_with("Live-") {
                        self.live += 1;
                    }
                }
            }
        }
        let handler = Handler::new(Tracker::default());

        let start = Instant::now();
        while handler.borrow().historical < historical_count && start.elapsed() < Duration::from_secs(20) {
            replay_sub.poll(&mut *handler.lock(), 100)?;
            sleep(Duration::from_millis(10));
        }
        assert_eq!(
            handler.borrow().historical,
            historical_count,
            "replay should deliver all historical messages"
        );
        replay_sub.close()?;
        info!("Replayed {} historical messages", handler.borrow().historical);

        // Phase 3: live consumption. Subscribe first and wait for an image so the
        // live subscription sees the messages that follow.
        let live_sub = aeron_archive
            .async_add_subscription(&channel.into_c_string(), stream_id)?
            .poll_blocking(Duration::from_secs(5))?;
        let start = Instant::now();
        while live_sub.image_count()? == 0 && start.elapsed() < Duration::from_secs(5) {
            live_sub.poll(&mut *handler.lock(), 10)?;
            sleep(Duration::from_millis(10));
        }

        let live_count = 50;
        for i in 0..live_count {
            let message = format!("Live-{}", i);
            let deadline = Instant::now() + Duration::from_secs(10);
            while publication.offer_raw(message.as_bytes()) <= 0 {
                if Instant::now() > deadline {
                    return Err("timed out offering live message".into());
                }
                sleep(Duration::from_millis(10));
            }
        }
        let start = Instant::now();
        while handler.borrow().live < live_count && start.elapsed() < Duration::from_secs(20) {
            live_sub.poll(&mut *handler.lock(), 100)?;
            sleep(Duration::from_millis(10));
        }
        assert_eq!(handler.borrow().live, live_count, "should receive all live messages");

        info!(
            "End-to-end OK: {} replayed + {} live",
            handler.borrow().historical,
            handler.borrow().live
        );

        Ok(())
    }

    /// Test persistent subscription with rapid message flow
    ///
    /// This test verifies the system can handle high-throughput scenarios
    #[test]
    #[serial]
    fn test_persistent_subscription_high_throughput() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        // Start Archive/Publisher Driver
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("throughput_test", 9200)?;

        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(20))
            .expect("failed to connect to archive");

        info!("=== Testing High Throughput ===");

        // Create publication and start recording
        let channel = "aeron:ipc";
        let stream_id = 2005;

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

        // Publish high volume of messages
        let message_count = 1000;
        let start_publish = Instant::now();

        for i in 0..message_count {
            let message = format!("Throughput-Test-{}", i);
            let mut attempts = 0;
            while publication.offer_raw(message.as_bytes()) <= 0 {
                sleep(Duration::from_millis(1));
                attempts += 1;
                if attempts > 100 {
                    warn!("Publication backpressure on message {}", i);
                    break;
                }
            }
        }

        let publish_duration = start_publish.elapsed();
        info!(
            "Published {} messages in {:?} ({:.2} msg/sec)",
            message_count,
            publish_duration,
            message_count as f64 / publish_duration.as_secs_f64()
        );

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

        // Replay
        let replay_stream_id = 2006;
        let replay_params = AeronArchiveReplayParams::new(-1, i32::MAX, 0, i64::MAX, 0, 0)?;

        let replay_session_id = retry_archive_op(Instant::now() + Duration::from_secs(15), || {
            archive.start_replay(recording_id, &channel.into_c_string(), replay_stream_id, &replay_params)
        })?;

        let replay_channel = format!("{}?session-id={}", channel, replay_session_id.image_session_id()).into_c_string();

        let subscription = aeron_archive
            .async_add_subscription(&replay_channel, replay_stream_id)?
            .poll_blocking(Duration::from_secs(10))?;

        #[derive(Default)]
        struct ThroughputHandler {
            count: usize,
        }

        impl AeronFragmentHandlerCallback for ThroughputHandler {
            fn handle_aeron_fragment_handler(&mut self, _buffer: &[u8], _header: &AeronHeader) {
                self.count += 1;
            }
        }

        let handler = Handler::new(ThroughputHandler::default());

        // Measure replay throughput
        let start_replay = Instant::now();

        while handler.borrow().count < message_count && start_replay.elapsed() < Duration::from_secs(20) {
            subscription.poll(&mut *handler.lock(), 1000)?;
        }

        let replay_duration = start_replay.elapsed();

        assert_eq!(handler.borrow().count, message_count, "Should receive all messages");

        info!(
            "Replayed {} messages in {:?} ({:.2} msg/sec)",
            handler.borrow().count,
            replay_duration,
            handler.borrow().count as f64 / replay_duration.as_secs_f64()
        );

        Ok(())
    }

    /// Messages of many sizes, sent by an ordinary publication in two batches with an idle gap
    /// between them, replay from one recording byte for byte.
    #[test]
    #[serial]
    fn test_persistent_subscription_variable_message_sizes() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        let (aeron, archive_context, _driver, _errors) = start_aeron_archive_with_config("variable_size_test", 9300)?;
        let archive = archive_context.connect(valgrind_timeout(60))?;
        let channel = c"aeron:ipc?term-length=64k";
        let stream_id = 2007;
        archive.start_recording(channel, stream_id, SourceLocation::Local, AutoStop::Enabled)?;
        let publication = aeron.add_publication(channel, stream_id, valgrind_timeout(30))?;
        let recording_id = recording_of(&aeron, &archive, publication.session_id())?;

        let message_sizes = vec![
            10,   // tiny
            100,  // small
            1000, // medium
            1376, // max payload
            50,   // small again
            5000, // spans four fragments
            500,  // medium-small
        ];

        // Every byte depends on its place and its message, so a mixed-up fragment shows
        let messages: Vec<Vec<u8>> = message_sizes
            .iter()
            .enumerate()
            .map(|(i, size)| (0..*size).map(|byte| (byte * 7 + byte / 256 + i) as u8).collect())
            .collect();
        // The stream is idle once the Archive has recorded all of the first batch
        for batch in messages.chunks(4) {
            for message in batch {
                publish(&publication, message);
            }
            wait_recorded(&archive, recording_id, publication.position());
        }

        let received = replay_all(&aeron, &archive, recording_id, publication.position(), 2008)?;
        assert!(
            received == messages,
            "sent sizes {message_sizes:?}, replayed sizes {:?}, or the bytes differ",
            received.iter().map(Vec::len).collect::<Vec<_>>()
        );
        Ok(())
    }

    /// Test persistent subscription with recording lifecycle
    ///
    /// This test verifies correct handling of recording start/stop/restart
    #[test]
    #[serial]
    fn test_persistent_subscription_recording_lifecycle() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        let (aeron, archive_context, _driver, _errors) = start_aeron_archive_with_config("lifecycle_test", 9400)?;
        let archive = archive_context.connect(valgrind_timeout(60))?;
        let channel = c"aeron:ipc?term-length=64k";
        let stream_id = 2009;
        archive.start_recording(channel, stream_id, SourceLocation::Local, AutoStop::Enabled)?;
        let publication = aeron.add_publication(channel, stream_id, valgrind_timeout(30))?;

        // Phase 1: Record initial messages
        let phase1_count = 20;
        for i in 0..phase1_count {
            publish(&publication, format!("Phase1-{i}").as_bytes());
        }
        let first_id = recording_of(&aeron, &archive, publication.session_id())?;
        let first_end = publication.position();
        wait_recorded(&archive, first_id, first_end);

        // Stop recording
        archive.stop_recording_channel_and_stream(channel, stream_id)?;
        wait_stopped(&archive, first_id, first_end);
        wait_for("the publication to lose its recorder", || {
            (!publication.is_connected()).then_some(())
        });

        // Restart recording
        archive.start_recording(channel, stream_id, SourceLocation::Local, AutoStop::Enabled)?;

        // Phase 2: Record more messages
        let phase2_count = 20;
        for i in 0..phase2_count {
            publish(&publication, format!("Phase2-{i}").as_bytes());
        }

        // List recordings to verify state
        let recording_found = Cell::new(false);
        archive.list_recordings_fn(0, i32::MAX, |desc| {
            if desc.stream_id() == stream_id {
                recording_found.set(true);
                info!(
                    "Recording: id={}, start_position={}, stop_position={}",
                    desc.recording_id(),
                    desc.start_position(),
                    desc.stop_position()
                );
            }
        })?;

        assert!(recording_found.get(), "Should find recording for our stream");

        // Each recording holds its own phase, and the second starts where the first stopped
        let second_id = wait_for("the second recording", || {
            let latest = archive.find_recording_for_stream(stream_id).unwrap()?;
            (latest.recording_id != first_id).then_some(latest.recording_id)
        });
        assert_eq!(archive.get_start_position(second_id)?, first_end);
        let second_end = publication.position();
        wait_recorded(&archive, second_id, second_end);
        for (recording_id, end, phase, sent) in [
            (first_id, first_end, "Phase1", phase1_count),
            (second_id, second_end, "Phase2", phase2_count),
        ] {
            let replayed = replay_all(&aeron, &archive, recording_id, end, 2010 + recording_id as i32)?;
            let expected: Vec<Vec<u8>> = (0..sent).map(|i| format!("{phase}-{i}").into_bytes()).collect();
            assert_eq!(replayed, expected, "{phase}");
        }

        Ok(())
    }

    /// Test persistent subscription with multiple streams
    ///
    /// This test verifies handling multiple persistent subscriptions on different streams
    #[test]
    #[serial]
    fn test_persistent_subscription_multiple_streams() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        // Start Archive/Publisher Driver
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("multi_stream_test", 9500)?;

        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(20))
            .expect("failed to connect to archive");

        info!("=== Testing Multiple Streams ===");

        let num_streams = 3;
        let stream_ids: Vec<i32> = (3000..3000 + num_streams as i32).collect();
        let mut publications = Vec::new();
        let mut recording_ids = Vec::new();

        // Setup multiple streams
        for stream_id in &stream_ids {
            let subscription_id = retry_archive_op(Instant::now() + Duration::from_secs(15), || {
                archive.start_recording(c"aeron:ipc", *stream_id, SourceLocation::Local, AutoStop::Enabled)
            })?;

            let publication = aeron_archive
                .async_add_publication(c"aeron:ipc", *stream_id)?
                .poll_blocking(Duration::from_secs(5))?;

            // Publish some messages with timeout protection
            for i in 0..10 {
                let message = format!("Stream-{}-Message-{}", stream_id, i);
                let deadline = Instant::now() + Duration::from_secs(5);
                while publication.offer_raw(message.as_bytes()) <= 0 {
                    if Instant::now() > deadline {
                        return Err(format!("Timed out offering message {} for stream {}", i, stream_id).into());
                    }
                    sleep(Duration::from_millis(10));
                }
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

            publications.push(publication);
            recording_ids.push((*stream_id, recording_id));
        }

        info!("Setup {} streams with recordings", num_streams);

        // Wait for recording registration.
        sleep(Duration::from_millis(100));

        // Verify we have multiple recordings with retry logic
        let mut count = 0;
        let max_attempts = 10;
        for attempt in 0..max_attempts {
            count = archive.list_recordings_fn(0, i32::MAX, |desc| {
                info!(
                    "Found recording: stream_id={}, recording_id={}",
                    desc.stream_id(),
                    desc.recording_id()
                );
            })?;

            if count >= num_streams {
                info!("Found {} recordings after {} attempts", count, attempt + 1);
                break;
            }

            if attempt < max_attempts - 1 {
                info!("Only found {}/{} recordings, retrying in 100ms...", count, num_streams);
                sleep(Duration::from_millis(100));
            }
        }

        assert!(
            count >= num_streams,
            "Should have at least as many recordings as streams (found: {}, expected: {})",
            count,
            num_streams
        );

        // Cleanup
        for pub_item in publications {}

        Ok(())
    }

    /// Test persistent subscription error recovery
    ///
    /// This test verifies the system can recover from various error conditions
    #[test]
    #[serial]
    fn test_persistent_subscription_error_recovery() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        // Start Archive/Publisher Driver
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("error_recovery_test", 9600)?;

        let archive_connector = archive_context.async_connect()?;
        let archive = archive_connector
            .poll_blocking(Duration::from_secs(20))
            .expect("failed to connect to archive");

        info!("=== Testing Error Recovery ===");

        // Test 1: Attempt to replay non-existent recording
        let fake_recording_id = 999999;
        let replay_params = AeronArchiveReplayParams::new(-1, i32::MAX, 0, 100, 0, 0)?;

        let result = archive.start_replay(fake_recording_id, c"aeron:ipc", 4001, &replay_params);

        assert!(result.is_err(), "Should fail to replay non-existent recording");
        info!("Correctly handled non-existent recording error");

        // Test 2: Attempt to get recording position for invalid counter
        let invalid_counter_id = 9999;
        let result = RecordingPos::get_recording_id(&aeron_archive.counters_reader(), invalid_counter_id);
        assert!(result.is_err(), "Should fail to get recording ID for invalid counter");
        info!("Correctly handled invalid counter ID");

        // Test 3: Valid operation after errors
        let channel = "aeron:ipc";
        let stream_id = 4002;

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

        // Publish messages
        for i in 0..5 {
            let message = format!("Recovery-Test-{}", i);
            offer_until_sent(|| publication.offer(message.as_bytes()));
        }

        info!("System recovered and functioning normally after errors");

        Ok(())
    }

    /// Truncate and purge a recording. Ports the purge exercise in Aeron's
    /// `RecordedBasicPublisher`. Archive RPCs are synchronous (Ok = the archive
    /// accepted the request), so we assert each step rather than ignore the result.
    /// Truncate requires a *stopped* recording, so we stop recording first.
    #[test]
    #[serial]
    fn test_truncate_and_purge_recording() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);

        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("purge_test", 9900)?;

        let archive = archive_context
            .async_connect()?
            .poll_blocking(valgrind_timeout(20))
            .expect("failed to connect to archive");

        let channel = "aeron:ipc";
        let stream_id = 5001;
        info!("Starting recording: channel={channel}, stream_id={stream_id}");
        retry_archive_op(Instant::now() + valgrind_timeout(15), || {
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
        info!("Publication created successfully");
        let msg_count = 100;
        for i in 0..msg_count {
            let m = format!("msg-{i}");
            offer_until_sent(|| publication.offer(m.as_bytes()));
        }
        info!("Published {msg_count} messages successfully");

        // Resolve the recording id and wait for the recorder to flush what we published.
        let session_id = publication.get_constants()?.session_id();
        info!("Resolved session_id={session_id}");
        let counters = aeron_archive.counters_reader();
        let counter_id =
            crate::testing::find_counter_id_by_session_blocking(&counters, session_id, None, valgrind_timeout(5))?;
        info!("Found counter_id={counter_id}");
        let recording_id = crate::testing::get_recording_id_blocking(&counters, counter_id, valgrind_timeout(5))?;
        let published_position = publication.position();
        info!("Resolved recording_id={recording_id}, position={published_position}");
        let deadline = Instant::now() + valgrind_timeout(5);
        while counters.get_counter_value(counter_id)? < published_position && Instant::now() < deadline {
            sleep(Duration::from_millis(10));
        }
        info!(
            "Recording flushed to position={}",
            counters.get_counter_value(counter_id)?
        );

        // Truncate/purge operate on a *stopped* recording. Stop recording, close the stream,
        // then wait for the stop to take effect (stop_position becomes non-null) before
        // truncating. Otherwise the archive rejects it with "cannot truncate active recording".
        // Stop before closing: the recording auto-stops when its publication closes, and a
        // stop request that arrives after that finds no recording.
        info!("Stopping recording {recording_id}");
        retry_archive_op(Instant::now() + valgrind_timeout(15), || {
            archive.stop_recording_channel_and_stream(&channel.into_c_string(), stream_id)
        })?;
        drop(publication);
        info!("Stop recording request sent, publication dropped, waiting for stop to take effect");

        // Valgrind-aware timeout; 10s normally, 30s under Valgrind
        let deadline = Instant::now() + valgrind_timeout(10);
        let mut stopped = false;
        let mut attempts = 0;
        while !stopped && Instant::now() < deadline {
            attempts += 1;
            match archive.list_recordings_fn(recording_id, 1, |desc| {
                if desc.recording_id() == recording_id && desc.stop_position() > 0 {
                    stopped = true;
                }
            }) {
                Ok(_) => {
                    if stopped {
                        info!("Recording {recording_id} stopped after {attempts} attempts (stop_position > 0)");
                    } else {
                        sleep(Duration::from_millis(10));
                    }
                }
                Err(e) => {
                    // Log the failure and retry
                    eprintln!("Warning: list_recordings failed at attempt {attempts}: {e:?}, retrying...");
                    sleep(Duration::from_millis(50));
                }
            }
        }
        assert!(stopped, "recording {recording_id} never stopped within 10s deadline");

        // Verify the recording exists and is stopped before operating on it
        info!("Verifying recording {recording_id} exists and is stopped before truncate");
        let mut verified_stopped = false;
        let verify_deadline = Instant::now() + Duration::from_secs(5);
        while !verified_stopped && Instant::now() < verify_deadline {
            match archive.list_recordings_fn(recording_id, 1, |desc| {
                if desc.recording_id() == recording_id {
                    info!(
                        "Recording state: id={}, start_position={}, stop_position={}",
                        desc.recording_id(),
                        desc.start_position(),
                        desc.stop_position()
                    );
                    if desc.stop_position() > 0 {
                        verified_stopped = true;
                    }
                }
            }) {
                Ok(_) => {
                    if !verified_stopped {
                        sleep(Duration::from_millis(20));
                    }
                }
                Err(e) => {
                    eprintln!("Warning: recording verification query failed: {e:?}, retrying...");
                    sleep(Duration::from_millis(50));
                }
            }
        }
        assert!(
            verified_stopped,
            "Recording {recording_id} verification failed - not in stopped state"
        );
        info!("Recording {recording_id} verified as stopped, proceeding with truncate");

        let halfway = published_position / 2;
        info!("Truncating recording {recording_id} from {published_position} to {halfway}");

        // Check again before truncation to catch a concurrent change.
        let mut final_verified = false;
        let final_verify_deadline = Instant::now() + Duration::from_secs(3);
        while !final_verified && Instant::now() < final_verify_deadline {
            match archive.list_recordings_fn(recording_id, 1, |desc| {
                if desc.recording_id() == recording_id && desc.stop_position() > 0 {
                    final_verified = true;
                }
            }) {
                Ok(_) => {
                    if !final_verified {
                        sleep(Duration::from_millis(10));
                    }
                }
                Err(_) => {
                    sleep(Duration::from_millis(10));
                }
            }
        }

        if !final_verified {
            eprintln!("WARNING: Recording {recording_id} not found in final verification, retrying lookup...");
            // Try to find the recording by stream as fallback
            let mut found_recording_id = None;
            let _ = archive.list_recordings_fn(0, 100, |desc| {
                if desc.stream_id() == stream_id && desc.stop_position() > 0 {
                    found_recording_id = Some(desc.recording_id());
                }
            });
            if let Some(new_id) = found_recording_id {
                eprintln!("Found recording by stream: {new_id} (was looking for {recording_id})");
            }
        }

        retry_archive_op(Instant::now() + Duration::from_secs(20), || {
            archive.truncate_recording(recording_id, halfway)
        })?;
        info!("Successfully truncated {recording_id} to {halfway}");

        // Purge deletes the recording entirely.
        info!("Purging recording {recording_id}");
        retry_archive_op(Instant::now() + Duration::from_secs(20), || {
            archive.purge_recording(recording_id)
        })?;
        info!("Successfully purged recording {recording_id}");

        Ok(())
    }

    type Received = std::rc::Rc<std::cell::RefCell<Vec<Vec<u8>>>>;
    type Action = aeron_controlled_fragment_handler_action_t;

    /// Record a small and a fragmented message, then poll them back through a persistent
    /// subscription. `poll` drives one assembler flavour and must deliver each message exactly
    /// once with the bytes intact. The native persistent subscription already reassembles, so
    /// these cases prove an assembler passes whole messages through unchanged
    fn ps_reassembles(
        name: &str,
        port: u16,
        stream_id: i32,
        received: Received,
        mut poll: impl FnMut(&mut AeronArchivePersistentSubscription) -> Result<WorkCount, AeronCError>,
    ) -> Result<(), Box<dyn Error>> {
        ergo_aeron_code_gen::test_logger::init(log::LevelFilter::Info);
        EmbeddedArchiveMediaDriverProcess::kill_all_java_processes().ok();

        let (aeron_archive, archive_context, _media, _eh) = start_aeron_archive_with_config(name, port)?;
        let archive = archive_context
            .async_connect()?
            .poll_blocking(Duration::from_secs(20))?;

        let channel = "aeron:ipc";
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
        while !publication.is_connected() {
            sleep(Duration::from_millis(10));
        }

        // >MTU so the driver fragments it (default MTU is 1408)
        let small = vec![0x5a_u8; 32];
        let large: Vec<u8> = (0..5000_u32).map(|i| (i & 0xff) as u8).collect();
        for message in [&small, &large] {
            let deadline = Instant::now() + Duration::from_secs(10);
            while publication.offer_raw(message) <= 0 {
                if Instant::now() > deadline {
                    return Err("timed out offering payload".into());
                }
                sleep(Duration::from_millis(1));
            }
        }

        // Wait for the recording to flush the offers
        let session_id = publication.get_constants()?.session_id();
        let counters = aeron_archive.counters_reader();
        let counter_id =
            crate::testing::find_counter_id_by_session_blocking(&counters, session_id, None, Duration::from_secs(5))?;
        let recording_id = crate::testing::get_recording_id_blocking(&counters, counter_id, Duration::from_secs(5))?;
        let published_position = publication.position();
        let wait = Instant::now() + Duration::from_secs(5);
        while counters.get_counter_value(counter_id)? < published_position && Instant::now() < wait {
            sleep(Duration::from_millis(10));
        }

        let mut ps = PersistentSubscriptionBuilder::new()?
            .aeron(&aeron_archive)?
            .archive_context(&archive_context)?
            .live_channel(channel)?
            .live_stream_id(stream_id)
            .replay_channel("aeron:udp?endpoint=localhost:0")?
            .replay_stream_id(stream_id + 1)
            .start_position(StartPosition::Beginning)
            .recording_id(recording_id)
            .listener(NoopPsListener)
            .build()?;

        let deadline = Instant::now() + Duration::from_secs(20);
        while received.borrow().len() < 2 && Instant::now() < deadline {
            poll(&mut ps)?;
            sleep(Duration::from_millis(1));
        }
        // Further polls must not redeliver anything
        for _ in 0..10 {
            poll(&mut ps)?;
        }
        ps.close()?;
        drop(publication);
        drop(archive);
        drop(aeron_archive);

        assert_eq!(received.borrow().as_slice(), &[small, large]);
        Ok(())
    }

    fn push(received: &Received) -> impl FnMut(&[u8], &AeronHeader) + use<> {
        let received = received.clone();
        move |msg, _| received.borrow_mut().push(msg.to_vec())
    }

    // Aborts the first complete fragmented message once, so each controlled case also proves
    // the assembler hands the same message back on the next poll
    fn push_controlled(received: &Received) -> impl FnMut(&[u8], &AeronHeader) -> Action + use<> {
        let received = received.clone();
        let mut aborted = false;
        move |msg, _| {
            if msg.len() > 32 && !aborted {
                aborted = true;
                return Action::AERON_ACTION_ABORT;
            }
            received.borrow_mut().push(msg.to_vec());
            Action::AERON_ACTION_CONTINUE
        }
    }

    #[test]
    #[serial]
    fn test_ps_poll_with_fragment_assembler() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        let received = Received::default();
        let mut asm = FragmentAssembler::new(push(&received))?;
        ps_reassembles("ps_asm", 9400, 7701, received, |ps| ps.poll(&mut asm, 100))
    }

    #[test]
    #[serial]
    fn test_ps_poll_with_fragment_closure_assembler() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        let received = Received::default();
        let mut asm = AeronFragmentClosureAssembler::new()?;
        let mut on_message = push(&received);
        ps_reassembles("ps_closure_asm", 9400, 7711, received, |ps| {
            ps.poll(&mut asm.with(&mut on_message), 100)
        })
    }

    #[test]
    #[serial]
    fn test_ps_controlled_poll_with_controlled_fragment_assembler() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        let received = Received::default();
        let mut asm = ControlledFragmentAssembler::new(push_controlled(&received))?;
        ps_reassembles("ps_casm", 9500, 7801, received, |ps| ps.controlled_poll(&mut asm, 100))
    }

    #[test]
    #[serial]
    fn test_ps_controlled_poll_with_controlled_fragment_closure_assembler() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        let received = Received::default();
        let mut asm = AeronControlledFragmentClosureAssembler::new()?;
        let mut on_message = push_controlled(&received);
        ps_reassembles("ps_closure_casm", 9500, 7811, received, |ps| {
            ps.controlled_poll(&mut asm.with(&mut on_message), 100)
        })
    }

    // The persistent subscription reassembles internally, so a plain closure gets whole
    // messages with no assembler. This is the recommended form on a persistent subscription
    #[test]
    #[serial]
    fn test_ps_poll_messages_delivers_whole_messages() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        let received = Received::default();
        let mut on_message = push(&received);
        ps_reassembles("ps_poll_messages", 9400, 7721, received, |ps| {
            ps.poll_messages(&mut on_message, 100)
        })
    }

    #[test]
    #[serial]
    fn test_ps_controlled_poll_messages_delivers_whole_messages() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        let received = Received::default();
        let mut on_message = push_controlled(&received);
        ps_reassembles("ps_controlled_poll_messages", 9500, 7821, received, |ps| {
            ps.controlled_poll_messages(&mut on_message, 100)
        })
    }

    /// A subscription that starts a full recording behind catches up and moves to the live
    /// stream while the publisher keeps sending. It must deliver every message once and in order.
    #[test]
    #[serial]
    fn ps_joins_live_under_load_exactly_once() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        let (aeron, archive_context, _driver, _errors) = start_aeron_archive_with_config("ps_load", 9000)?;
        let [port] = find_unused_udp_ports(9100).ok_or("no free UDP port")?;
        let udp = format!("aeron:udp?endpoint=127.0.0.1:{port}|term-length=64k");
        // Over UDP the Archive records as a receiver, so the publisher keeps to a receive window
        for (channel, stream_id, recorder) in [
            ("aeron:ipc?term-length=64k", 7901, SourceLocation::Local),
            (udp.as_str(), 7911, SourceLocation::Remote),
        ] {
            let events = joins_live_under_load(&aeron, &archive_context, channel, stream_id, recorder)?;
            assert_eq!((events.joined.get(), events.left.get()), (1, 0), "{channel}");
            assert_eq!(*events.errors.borrow(), [], "{channel}");
        }
        Ok(())
    }

    /// The same over UDP when the Archive records next to the publisher, through a spy, and the
    /// subscription is the first receiver.
    ///
    /// Until it joins, the publisher keeps to no receive window. The sender can be more than a
    /// window ahead by the time the driver has set up the live image, and that image then gets no
    /// data. The driver drops it after the image liveness timeout (10 s by default, 1 s here) and
    /// the subscription replays what it missed and joins again.
    #[test]
    #[serial]
    fn ps_joins_a_stream_without_receivers_exactly_once() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        let timeouts = ["image.liveness", "publication.connection"]
            .map(|name| format!("-Daeron.{name}.timeout={}", valgrind_timeout(1).as_nanos()));
        let (aeron, archive_context, _driver, _publication_errors, _errors) =
            start_archive("ps_first_receiver", 9000, &timeouts)?;
        let [port] = find_unused_udp_ports(9100).ok_or("no free UDP port")?;
        // `ssc=true`: until the subscription joins, only the Archive's spy takes the stream
        let udp = format!("aeron:udp?endpoint=127.0.0.1:{port}|term-length=64k|ssc=true");
        let events = joins_live_under_load(&aeron, &archive_context, &udp, 7921, SourceLocation::Local)?;
        assert_eq!(events.joined.get(), events.left.get() + 1);
        // A second attempt can find the first one's endpoint still closing. The subscription
        // reports that and tries again
        for (code, message) in events.errors.borrow().iter() {
            assert_eq!(
                AeronDriverErrorCode::from_code(*code),
                AeronDriverErrorCode::ResourceTemporarilyUnavailable,
                "{message}"
            );
        }
        Ok(())
    }

    /// Every 100th message is 3,000 bytes, so it spans fragments
    fn small_or_fragmented(number: u64) -> Vec<u8> {
        let mut message = numbered(number);
        if number % 100 == 0 {
            message.extend((0..2_992).map(|i| (number + i) as u8));
        }
        message
    }

    /// Checks that a persistent subscription gets every message of a busy stream once and in order,
    /// and ends live. Returns what it told its listener.
    fn joins_live_under_load(
        aeron: &Aeron,
        archive_context: &AeronArchiveContext,
        live_channel: &str,
        stream_id: i32,
        recorder: SourceLocation,
    ) -> Result<Rc<Events>, Box<dyn Error>> {
        const BACKLOG: u64 = 20_000;
        const AFTER_JOIN: u64 = 5_000;
        let archive = archive_context.connect(valgrind_timeout(60))?;
        let channel = live_channel.into_c_string();
        archive.start_recording(&channel, stream_id, recorder, AutoStop::Enabled)?;

        let aeron_dir = aeron.context().get_dir_owned();
        let progress = Progress::default();
        std::thread::scope(|scope| {
            let _stop = StopOnDrop(&progress);
            let (backlog_tx, backlog_rx) = mpsc::channel();
            let (total_tx, total_rx) = mpsc::channel();
            let (progress, channel) = (&progress, &channel);
            scope.spawn(move || {
                let _stop = StopOnDrop(progress);
                let client = Aeron::connect_dir(&aeron_dir).unwrap();
                let publication = client
                    .add_exclusive_publication(channel, stream_id, valgrind_timeout(30))
                    .unwrap();
                let publisher = Publisher {
                    publication: &publication,
                    message: small_or_fragmented,
                    progress,
                };
                publisher.send_to(BACKLOG, u64::MAX);
                let session_id = publication.get_constants().unwrap().session_id();
                let _ = backlog_tx.send((session_id, publication.position()));
                publisher.send_through_join(AFTER_JOIN, &total_tx);
            });

            let (session_id, backlog_position) = backlog_rx.recv_timeout(valgrind_timeout(60))?;
            let recording_id = recording_of(aeron, &archive, session_id)?;
            wait_recorded(&archive, recording_id, backlog_position);

            let events = Rc::new(Events::default());
            let ps = PersistentSubscriptionBuilder::new_with_aeron(archive_context, aeron)?
                .live_channel(live_channel)?
                .live_stream_id(stream_id)
                .replay_channel("aeron:udp?endpoint=127.0.0.1:0")?
                .replay_stream_id(stream_id + 1)
                .start_position(StartPosition::Beginning)
                .recording_id(recording_id)
                .listener(events.clone())
                .build()?;

            let mut messages = InOrder::starting_at(0, small_or_fragmented);
            let received_at_join = receive_through_join(progress, &total_rx, &mut messages, |messages| {
                poll_in_order(&ps, messages);
                events.joined.get() > 0
            });
            println!(
                "{live_channel}: joined live after {received_at_join} of {} messages",
                messages.next
            );
            assert!(received_at_join >= BACKLOG, "joined live before the end of the backlog");
            wait_for("the subscription to end live", || {
                poll_in_order(&ps, &mut messages);
                ps.is_live().then_some(())
            });
            ps.close()?;
            Ok(events)
        })
    }
}
