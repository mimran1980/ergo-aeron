#[cfg(test)]
mod tests {
    //! A replay whose consumer falls far behind the recording must still deliver every message.

    use super::super::test_support::*;
    use super::super::*;
    use crate::testing::{find_unused_udp_ports, valgrind_timeout};
    use serial_test::serial;
    use std::error::Error;

    /// Records 20 terms while a replay's consumer, on another driver, reads one message per term.
    /// The consumer then reads the rest. Every message must arrive once and in order.
    ///
    /// This proves that the Archive holds a replay back for a stalled consumer and loses nothing,
    /// however far the recording runs ahead. It says nothing about sustained volume.
    ///
    /// `publication_params` and `receiver_params` extend the channel for each side.
    fn run_slow_consumer_test(
        publication_params: &str,
        receiver_params: &str,
        source_location: SourceLocation,
        replay_length: i64,
    ) -> Result<(), Box<dyn Error>> {
        const TERMS: u64 = 20;
        /// Numbered messages in a 64 KiB term
        const PER_TERM: u64 = 64 * 1024 / 64;

        crate::skip_unless_java!();
        let (aeron_archive, archive_context, _archive_process, _archive_errors) =
            start_aeron_archive_with_config("archive", 8000)?;
        let archive = archive_context.connect(valgrind_timeout(60))?;
        let (aeron_subscriber, _subscriber_context, _subscriber_process, _subscriber_errors) =
            start_aeron_archive_with_config("subscriber", 9000)?;

        let [recording_port, control_port] = find_unused_udp_ports(20_300).ok_or("no free UDP ports")?;
        let channel = if publication_params.contains("control-mode=dynamic") {
            format!("aeron:udp?endpoint=localhost:{recording_port}|control=localhost:{control_port}|term-length=64k")
        } else {
            format!("aeron:udp?endpoint=localhost:{recording_port}|term-length=64k")
        };
        let stream_id = 1001;
        archive.start_recording(
            &format!("{channel}{receiver_params}").into_c_string(),
            stream_id,
            source_location,
            AutoStop::Enabled,
        )?;
        let publication = aeron_archive.add_exclusive_publication(
            &format!("{channel}{publication_params}").into_c_string(),
            stream_id,
            valgrind_timeout(30),
        )?;
        let recording_id = recording_of(&aeron_archive, &archive, publication.get_constants()?.session_id())?;
        let mut sent = 0;
        let mut record_a_term = || {
            for _ in 0..PER_TERM {
                publish(&publication, &numbered(sent));
                sent += 1;
            }
            wait_recorded(&archive, recording_id, publication.position());
        };
        record_a_term();

        // Use localhost:0 to let the OS pick a port, then resolve it
        let replay_stream_id = 1002;
        let subscription = aeron_subscriber.add_subscription(
            c"aeron:udp?endpoint=localhost:0",
            replay_stream_id,
            valgrind_timeout(30),
        )?;
        let mut buffer = [0u8; 4096];
        let len = subscription.try_resolve_channel_endpoint_port(&mut buffer)?;
        let resolved_channel = String::from_utf8_lossy(&buffer[..len as usize]).to_string();
        let replay_params = AeronArchiveReplayParams::new(-1, i32::MAX, 0, replay_length, 0, 0)?;
        archive.start_replay(
            recording_id,
            &resolved_channel.into_c_string(),
            replay_stream_id,
            &replay_params,
        )?;

        let mut messages = InOrder::starting_at(0, numbered);
        let mut poll = |limit| {
            subscription
                .poll_fragments(|message, _| messages.take(message), limit)
                .unwrap();
            messages.next
        };
        for read in 1..TERMS {
            record_a_term();
            wait_for("one message", || (poll(1) == read).then_some(()));
        }

        wait_for("the messages the consumer had left", || {
            (poll(100) == TERMS * PER_TERM).then_some(())
        });
        assert_eq!(sent, TERMS * PER_TERM);
        assert_eq!(subscription.image_count()?, 1);
        Ok(())
    }

    #[test]
    #[serial]
    fn test_slow_consumer_replay_unicast_local_max() -> Result<(), Box<dyn Error>> {
        // `ssc=true`: only the Archive's spy takes the recorded stream
        run_slow_consumer_test("|ssc=true", "", SourceLocation::Local, i64::MAX)
    }

    #[test]
    #[serial]
    fn test_slow_consumer_replay_unicast_remote_neg1() -> Result<(), Box<dyn Error>> {
        run_slow_consumer_test("", "", SourceLocation::Remote, -1)
    }

    /// The Archive records through a spy on its own driver. A spy sends no status messages, so it
    /// joins no receiver group, and with `ssc=true` the publication follows the spy instead.
    #[test]
    #[serial]
    fn test_slow_consumer_replay_gtag_local_max() -> Result<(), Box<dyn Error>> {
        run_slow_consumer_test(
            "|control-mode=dynamic|fc=tagged,g:123|ssc=true",
            "|control-mode=dynamic",
            SourceLocation::Local,
            i64::MAX,
        )
    }

    /// The Archive records as a receiver with tag 123. `g:123/1` makes the publication wait for
    /// one receiver with that tag, so nothing is sent unless the tags match.
    #[test]
    #[serial]
    fn test_slow_consumer_replay_gtag_remote_neg1() -> Result<(), Box<dyn Error>> {
        run_slow_consumer_test(
            "|control-mode=dynamic|fc=tagged,g:123/1",
            "|control-mode=dynamic|gtag=123",
            SourceLocation::Remote,
            -1,
        )
    }
}
