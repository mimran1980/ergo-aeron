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
//! cargo test --package ergo-aeron --lib test_recorded_messages_replay_then_live_ones_arrive -- --nocapture
//! ```

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::super::*;
    use crate::testing::{find_unused_udp_ports, valgrind_timeout};
    use serial_test::serial;
    use std::error::Error;

    use std::rc::Rc;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    /// `PersistentSubscriptionListener` with all-noop callbacks (the trait supplies
    /// default impls). Used by tests that don't assert on listener events.
    struct NoopPsListener;
    impl PersistentSubscriptionListener for NoopPsListener {}

    /// A replay gives back every message recorded before it, and a live subscription every
    /// message after it
    #[test]
    #[serial]
    fn test_recorded_messages_replay_then_live_ones_arrive() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("e2e_test", 9000)?;
        let archive = archive_context.connect(valgrind_timeout(20))?;
        let channel = c"aeron:ipc";
        let stream_id = 2001;
        let (publication, recording_id) = recorded_publication(&aeron_archive, &archive, channel, stream_id)?;
        let historical: Vec<Vec<u8>> = (0..100).map(|i| format!("Historical-{i}").into_bytes()).collect();
        for message in &historical {
            publish(&publication, message);
        }
        wait_recorded(&archive, recording_id, publication.position());
        let replayed = replay_all(&aeron_archive, &archive, recording_id, publication.position(), 2002)?;
        assert_eq!(replayed, historical, "replay should deliver all historical messages");

        // Wait for an image, so the live subscription sees the messages that follow.
        let live_sub = aeron_archive.add_subscription(channel, stream_id, valgrind_timeout(5))?;
        wait_for("the live image", || (live_sub.image_count().unwrap() > 0).then_some(()));
        let live: Vec<Vec<u8>> = (0..50).map(|i| format!("Live-{i}").into_bytes()).collect();
        for message in &live {
            publish(&publication, message);
        }
        let mut received = Vec::new();
        wait_for("all live messages", || {
            let handler = |message: &[u8], _: &AeronHeader| received.push(message.to_vec());
            live_sub.poll_fragments(handler, 100).unwrap();
            (received.len() >= live.len()).then_some(())
        });
        assert_eq!(received, live, "should receive all live messages");

        Ok(())
    }

    /// Test persistent subscription with rapid message flow
    ///
    /// This test verifies the system can handle high-throughput scenarios
    #[test]
    #[serial]
    fn test_replay_delivers_a_burst_of_messages() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("throughput_test", 9200)?;
        let archive = archive_context.connect(valgrind_timeout(20))?;
        let channel = c"aeron:ipc";
        let (publication, recording_id) = recorded_publication(&aeron_archive, &archive, channel, 2005)?;
        let message_count = 1000;
        for i in 0..message_count {
            publish(&publication, format!("Throughput-Test-{i}").as_bytes());
        }

        // The replay starts at once, so it can overtake the recording and must then follow it
        let replay_params = AeronArchiveReplayParams::new(-1, i32::MAX, 0, i64::MAX, 0, 0)?;
        let replay_session_id = archive.start_replay(recording_id, channel, 2006, &replay_params)?;
        let replay_channel = format!("aeron:ipc?session-id={}", replay_session_id.image_session_id()).into_c_string();
        let subscription = aeron_archive.add_subscription(&replay_channel, 2006, valgrind_timeout(10))?;
        let mut received = 0;
        wait_for("every replayed message", || {
            subscription.poll_fragments(|_, _| received += 1, 1000).unwrap();
            (received >= message_count).then_some(())
        });
        assert_eq!(received, message_count, "Should receive all messages");
        Ok(())
    }

    /// Messages of many sizes, sent by an ordinary publication in two batches with an idle gap
    /// between them, replay from one recording byte for byte.
    #[test]
    #[serial]
    fn test_replay_keeps_messages_of_many_sizes_byte_for_byte() -> Result<(), Box<dyn Error>> {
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
    fn test_a_restarted_recording_begins_where_the_first_stopped() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        let (aeron, archive_context, _driver, _errors) = start_aeron_archive_with_config("lifecycle_test", 9400)?;
        let archive = archive_context.connect(valgrind_timeout(60))?;
        let channel = c"aeron:ipc?term-length=64k";
        let stream_id = 2009;
        archive.start_recording(channel, stream_id, SourceLocation::Local, AutoStop::Enabled)?;
        let publication = aeron.add_publication(channel, stream_id, valgrind_timeout(30))?;

        let phase1_count = 20;
        for i in 0..phase1_count {
            publish(&publication, format!("Phase1-{i}").as_bytes());
        }
        let first_id = recording_of(&aeron, &archive, publication.session_id())?;
        let first_end = publication.position();
        wait_recorded(&archive, first_id, first_end);

        archive.stop_recording_channel_and_stream(channel, stream_id)?;
        wait_stopped(&archive, first_id, first_end);
        wait_for("the publication to lose its recorder", || {
            (!publication.is_connected()).then_some(())
        });

        archive.start_recording(channel, stream_id, SourceLocation::Local, AutoStop::Enabled)?;

        let phase2_count = 20;
        for i in 0..phase2_count {
            publish(&publication, format!("Phase2-{i}").as_bytes());
        }

        let mut recording_found = false;
        archive.list_recordings_fn(0, i32::MAX, |desc| recording_found |= desc.stream_id() == stream_id)?;
        assert!(recording_found, "Should find recording for our stream");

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
    fn test_each_stream_gets_its_own_recording() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("multi_stream_test", 9500)?;
        let archive = archive_context.connect(valgrind_timeout(20))?;
        // Kept open, because a recording stops with its publication
        let mut publications = Vec::new();
        let mut recording_ids = Vec::new();
        for stream_id in 3000..3003 {
            let (publication, recording_id) = recorded_publication(&aeron_archive, &archive, c"aeron:ipc", stream_id)?;
            for i in 0..10 {
                publish(&publication, format!("Stream-{stream_id}-Message-{i}").as_bytes());
            }
            publications.push(publication);
            recording_ids.push((stream_id, recording_id));
        }

        let mut listed = Vec::new();
        let count =
            archive.list_recordings_fn(0, i32::MAX, |desc| listed.push((desc.stream_id(), desc.recording_id())))?;
        assert_eq!(count as usize, listed.len());
        listed.sort_unstable();
        assert_eq!(listed, recording_ids, "each stream should have its own recording");
        Ok(())
    }

    /// Test persistent subscription error recovery
    ///
    /// This test verifies the system can recover from various error conditions
    #[test]
    #[serial]
    fn test_the_archive_records_after_refused_requests() -> Result<(), Box<dyn Error>> {
        crate::skip_unless_java!();
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("error_recovery_test", 9600)?;
        let archive = archive_context.connect(valgrind_timeout(20))?;
        let fake_recording_id = 999999;
        let replay_params = AeronArchiveReplayParams::new(-1, i32::MAX, 0, 100, 0, 0)?;

        let error = archive
            .start_replay(fake_recording_id, c"aeron:ipc", 4001, &replay_params)
            .expect_err("replay of a recording that does not exist should fail");
        assert_eq!(error.code, AeronArchiveErrorCode::UnknownRecording, "{error}");

        let invalid_counter_id = 9999;
        let result = RecordingPos::get_recording_id(&aeron_archive.counters_reader(), invalid_counter_id);
        assert!(result.is_err(), "Should fail to get recording ID for invalid counter");

        // The same Archive connection still records after the refused requests
        let (publication, recording_id) = recorded_publication(&aeron_archive, &archive, c"aeron:ipc", 4002)?;
        for i in 0..5 {
            publish(&publication, format!("Recovery-Test-{i}").as_bytes());
        }
        wait_recorded(&archive, recording_id, publication.position());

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
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron_archive, archive_context, _media_driver_archive, archive_error_handler) =
            start_aeron_archive_with_config("purge_test", 9900)?;
        let archive = archive_context.connect(valgrind_timeout(20))?;

        let channel = c"aeron:ipc";
        let stream_id = 5001;
        let (publication, recording_id) = recorded_publication(&aeron_archive, &archive, channel, stream_id)?;
        for i in 0..100 {
            publish(&publication, format!("msg-{i}").as_bytes());
        }
        let published_position = publication.position();
        wait_recorded(&archive, recording_id, published_position);

        // Truncate/purge operate on a *stopped* recording. Stop recording, close the stream,
        // then wait for the stop to take effect (stop_position becomes non-null) before
        // truncating. Otherwise the archive rejects it with "cannot truncate active recording".
        // Stop before closing: the recording auto-stops when its publication closes, and a
        // stop request that arrives after that finds no recording.
        archive.stop_recording_channel_and_stream(channel, stream_id)?;
        drop(publication);
        wait_stopped(&archive, recording_id, published_position);

        let halfway = published_position / 2;
        retry_archive_op(Instant::now() + Duration::from_secs(20), || {
            archive.truncate_recording(recording_id, halfway)
        })?;
        assert_eq!(archive.get_stop_position(recording_id)?, Some(halfway));

        // Purge deletes the recording entirely.
        retry_archive_op(Instant::now() + Duration::from_secs(20), || {
            archive.purge_recording(recording_id)
        })?;
        let error = archive
            .get_stop_position(recording_id)
            .expect_err("a purged recording should be unknown");
        assert_eq!(error.code, AeronArchiveErrorCode::UnknownRecording, "{error}");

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
        crate::test_logger::init(log::LevelFilter::Info);
        let (aeron_archive, archive_context, _media, _eh) = start_aeron_archive_with_config(name, port)?;
        let archive = archive_context.connect(valgrind_timeout(20))?;
        let (publication, recording_id) = recorded_publication(&aeron_archive, &archive, c"aeron:ipc", stream_id)?;

        // >MTU so the driver fragments it (default MTU is 1408)
        let small = vec![0x5a_u8; 32];
        let large: Vec<u8> = (0..5000_u32).map(|i| (i & 0xff) as u8).collect();
        for message in [&small, &large] {
            publish(&publication, message);
        }
        wait_recorded(&archive, recording_id, publication.position());

        let mut ps = PersistentSubscriptionBuilder::new()?
            .aeron(&aeron_archive)?
            .archive_context(&archive_context)?
            .live_channel("aeron:ipc")?
            .live_stream_id(stream_id)
            .replay_channel("aeron:udp?endpoint=localhost:0")?
            .replay_stream_id(stream_id + 1)
            .start_position(StartPosition::Beginning)
            .recording_id(recording_id)
            .listener(NoopPsListener)
            .build()?;

        wait_for("both messages", || {
            poll(&mut ps).unwrap();
            (received.borrow().len() >= 2).then_some(())
        });
        // Further polls must not redeliver anything
        for _ in 0..10 {
            poll(&mut ps)?;
        }
        ps.close()?;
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
