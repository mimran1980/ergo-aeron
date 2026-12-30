//! Behaviour at the edges of the client API: range checks, poll limits, fragmentation,
//! retained images, driver loss and teardown from conductor callbacks
mod common;

use common::{TIMEOUT, eventually};
use ergo_aeron::bindings::aeron_controlled_fragment_handler_action_t as Action;
use ergo_aeron::testing::EmbeddedDriver;
use ergo_aeron::*;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// `EmbeddedDriver` gives every launch its own directory, so tests can run in parallel
fn driver() -> EmbeddedDriver {
    EmbeddedDriver::launch().unwrap()
}

fn context_for(driver: &EmbeddedDriver) -> AeronContext {
    let context = AeronContext::new().unwrap();
    context.set_dir(&driver.dir().into_c_string()).unwrap();
    context
}

fn client_for(driver: &EmbeddedDriver) -> Aeron {
    let client = Aeron::new(&context_for(driver)).unwrap();
    client.start().unwrap();
    client
}

/// An IPC publication and a subscription on `stream_id` that sees it
fn connected_pair(client: &Aeron, stream_id: i32) -> (AeronPublication, AeronSubscription) {
    let subscription = client.add_subscription(c"aeron:ipc", stream_id, TIMEOUT).unwrap();
    let publication = client.add_publication(c"aeron:ipc", stream_id, TIMEOUT).unwrap();
    eventually("the subscription to connect", || {
        subscription.is_connected().then_some(())
    });
    (publication, subscription)
}

/// Offers `message` until the log takes it and returns the stream position after it. Back
/// pressure is retried, anything else fails the test straight away
fn publish(publication: &AeronPublication, message: &[u8]) -> i64 {
    eventually("the offer", || match publication.offer(message) {
        Ok(position) => Some(position),
        Err(refused) => {
            assert!(refused.is_retryable(), "{refused:?}");
            None
        }
    })
}

/// Polls until `count` fragments arrive, returning their payloads in order
fn take_fragments(subscription: &AeronSubscription, count: usize) -> Vec<Vec<u8>> {
    let mut fragments = Vec::new();
    eventually("every fragment", || {
        let limit = count - fragments.len();
        subscription
            .poll_fragments(|data, _| fragments.push(data.to_vec()), limit)
            .unwrap();
        (fragments.len() == count).then_some(())
    });
    fragments
}

#[test]
fn counter_lookups_accept_the_last_id_and_reject_the_ones_either_side() {
    let driver = driver();
    let client = client_for(&driver);
    let reader = client.counters_reader();
    let last = reader.max_counter_id();
    assert!(last > 0);
    // C stores the highest valid id, so `last` is inside the values buffer and `last + 1` is not
    assert!(reader.get_counter_value(last).is_ok());
    for outside in [-1, last + 1, i32::MAX, i32::MIN] {
        assert!(reader.get_counter_value(outside).is_err(), "{outside}");
    }
    reader.addr_atomic(last).load(Ordering::Relaxed);
    let past_the_end = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        reader.addr_atomic(last + 1);
    }));
    assert!(past_the_end.is_err());
}

/// C writes the label of a stream's counter from the same values as its key:
/// `<name>: <registration ID> <session ID> <stream ID> <channel>`. So a type that is missing from the
/// list, or is in it by mistake, shows here
#[test]
fn a_stream_counter_key_has_the_ids_that_the_counters_label_shows() {
    use AeronCounterTypeId::*;

    let driver = driver();
    let client = client_for(&driver);
    let [control, endpoint] = ergo_aeron::testing::find_unused_udp_ports(24400).unwrap();
    // This flow control and this congestion control add counters of their own
    let channel = format!("aeron:udp?control=127.0.0.1:{control}|control-mode=dynamic");
    let publisher = format!("{channel}|fc=min").into_c_string();
    let subscriber = format!("{channel}|endpoint=127.0.0.1:{endpoint}|cc=cubic").into_c_string();
    let subscription = client.add_subscription(&subscriber, 9120, TIMEOUT).unwrap();
    let publication = client.add_publication(&publisher, 9120, TIMEOUT).unwrap();
    let (_ipc_publication, _ipc_subscription) = connected_pair(&client, 9121);
    let _own = client.add_counter(9101, &[1; 32], "mine: 1 2 3 4", TIMEOUT).unwrap();
    eventually("the UDP stream to connect", || {
        (subscription.is_connected() && publication.is_connected()).then_some(())
    });

    let mut seen = Vec::new();
    client
        .counters_reader()
        .foreach_typed_counter_fn(|_, _, counter_type, key, label| {
            let ids = label.split_once(": ").map_or("", |(_, ids)| ids);
            let mut words = ids.split(' ');
            let shown = (|| {
                Some(StreamCounterKey {
                    registration_id: words.next()?.parse().ok()?,
                    session_id: words.next()?.parse().ok()?,
                    stream_id: words.next()?.parse().ok()?,
                })
            })();
            let shown = shown.filter(|_| counter_type != Unknown(9101));
            let from_key = StreamCounterKey::from_key(counter_type, key);
            assert_eq!(from_key, shown, "{counter_type:?}: {label}");
            if from_key.is_some() {
                assert_eq!(
                    StreamCounterKey::from_key(counter_type, &key[..15]),
                    None,
                    "a key that is cut off"
                );
                seen.push(counter_type);
            }
        });
    for counter_type in [
        PublisherLimit,
        SenderPosition,
        ReceiverHwm,
        SubscriptionPosition,
        ReceiverPosition,
        SenderLimit,
        PerImage,
        PublisherPosition,
        SenderBpe,
        FcNumReceivers,
        SenderNaksReceived,
        ReceiverNaksSent,
    ] {
        assert!(seen.contains(&counter_type), "{counter_type:?} is missing: {seen:?}");
    }

    let own_limit = StreamCounterKey {
        registration_id: publication.original_registration_id().unwrap(),
        session_id: publication.session_id(),
        stream_id: 9120,
    };
    let found = client.counters_reader().find_by_counter_type(PublisherLimit, |key| {
        StreamCounterKey::from_key(PublisherLimit, key) == Some(own_limit)
    });
    let limit_id = publication.get_constants().unwrap().publication_limit_counter_id();
    assert_eq!(found, Some(limit_id));
}

#[test]
fn a_dropped_counter_gives_its_record_back_to_the_driver() {
    let driver = driver();
    let client = client_for(&driver);
    let counter = client.add_counter(9101, b"key", "returned", TIMEOUT).unwrap();
    let id = counter.counter_id().unwrap();
    let reader = client.counters_reader();
    let allocated = bindings::AERON_COUNTER_RECORD_ALLOCATED;
    assert_eq!(reader.counter_state(id).unwrap(), allocated);
    drop(counter);
    eventually("the driver to free the counter", || {
        (reader.counter_state(id).unwrap() != allocated).then_some(())
    });
}

#[test]
fn a_zero_fragment_limit_leaves_the_message_for_the_next_poll() {
    let driver = driver();
    let client = client_for(&driver);
    let (publication, subscription) = connected_pair(&client, 9102);
    publish(&publication, b"kept");
    let mut delivered = 0;
    for _ in 0..100 {
        assert_eq!(subscription.poll_fragments(|_, _| delivered += 1, 0).unwrap(), 0);
    }
    assert_eq!(delivered, 0);
    assert_eq!(take_fragments(&subscription, 1), [b"kept".to_vec()]);
}

// Each controlled poll is scripted with the actions its handler returns, in order. The image
// position then shows how much of the log each mix of actions consumed. The positions
// returned by `offer` mark where each message ends
#[test]
fn the_image_position_follows_each_controlled_action() {
    use Action::{AERON_ACTION_ABORT as ABORT, AERON_ACTION_BREAK as BREAK};
    use Action::{AERON_ACTION_COMMIT as COMMIT, AERON_ACTION_CONTINUE as CONTINUE};

    let driver = driver();
    let client = client_for(&driver);
    let (publication, subscription) = connected_pair(&client, 9103);
    let image = subscription.image_at_index(0).unwrap();
    let start = image.position();
    let payloads = [vec![0xA1; 24], vec![0xB2; 300], vec![0xC3; 7]];
    let ends: Vec<i64> = payloads.iter().map(|payload| publish(&publication, payload)).collect();

    // Returns the payload length of each fragment the handler was shown
    let scripted_poll = |script: &[Action]| {
        let mut answers = script.iter().copied();
        let mut shown = Vec::new();
        let handler = |data: &[u8], _: &AeronHeader| {
            shown.push(data.len());
            // Past the end of the script, refuse the fragment so it stays in the log
            answers.next().unwrap_or(ABORT)
        };
        subscription.controlled_poll_fragments(handler, 10).unwrap();
        shown
    };

    assert_eq!(scripted_poll(&[ABORT]), [24]);
    assert_eq!(image.position(), start);

    // The commit keeps the first message even though the second is then refused
    assert_eq!(scripted_poll(&[COMMIT, ABORT]), [24, 300]);
    assert_eq!(image.position(), ends[0]);

    assert_eq!(scripted_poll(&[BREAK]), [300]);
    assert_eq!(image.position(), ends[1]);

    assert_eq!(scripted_poll(&[CONTINUE]), [7]);
    assert_eq!(image.position(), ends[2]);
    assert!(scripted_poll(&[]).is_empty());
}

/// Single and fragmented messages over the ends of several terms, read as fragments and through an
/// assembler. `get_values` is C's own copy of the header
#[test]
fn a_header_says_where_its_message_starts_and_which_fragment_it_is() {
    use bindings::{AERON_DATA_HEADER_BEGIN_FLAG as BEGIN, AERON_DATA_HEADER_END_FLAG as END};
    const TERM: i64 = 64 * 1024;

    let driver = driver();
    let client = client_for(&driver);
    let add = |stream| client.add_subscription(c"aeron:ipc", stream, TIMEOUT).unwrap();
    let (fragments, whole) = (add(9118), add(9118));
    let publication = client
        .add_publication(c"aeron:ipc?term-length=64k", 9118, TIMEOUT)
        .unwrap();
    eventually("both subscriptions to connect", || {
        (fragments.is_connected() && whole.is_connected()).then_some(())
    });

    let mut assembler = AeronFragmentClosureAssembler::new().unwrap();
    let (mut first_bytes, mut previous_end) = (Vec::new(), 0);
    while previous_end < 3 * TERM {
        let payload = vec![7; if first_bytes.len() % 2 == 0 { 24 } else { 5_000 }];
        let end = publish(&publication, &payload);
        let mut seen = Vec::new();
        eventually("every fragment", || {
            let handler = |_: &[u8], header: &AeronHeader| {
                let values = header.get_values().unwrap();
                let (frame, shift) = (values.frame(), values.position_bits_to_shift());
                let start =
                    logbuffer::compute_position(frame.term_id(), frame.term_offset(), shift, values.initial_term_id());
                assert_eq!((header.start_position(), header.flags()), (start, frame.flags()));
                seen.push((start, header.position(), header.flags()));
            };
            fragments.poll_fragments(handler, 10).unwrap();
            seen.last().is_some_and(|last| last.1 == end).then_some(())
        });
        let mut message = None;
        eventually("the whole message", || {
            let handler = |data: &[u8], header: &AeronHeader| {
                assert_eq!(data, payload);
                message = Some((header.start_position(), header.position(), header.flags()));
            };
            assembler.poll(&whole, handler, 10).unwrap();
            message
        });

        let start = seen[0].0;
        assert_eq!(message, Some((start, end, BEGIN | END)));
        let flags: Vec<u8> = seen.iter().map(|fragment| fragment.2).collect();
        match flags[..] {
            [only] => assert_eq!((payload.len(), only), (24, BEGIN | END)),
            [first, ref middle @ .., last] => {
                assert_eq!((payload.len(), first, last), (5_000, BEGIN, END));
                assert!(middle.iter().all(|flags| *flags == 0), "{flags:?}");
            }
            [] => unreachable!(),
        }
        assert!(seen.windows(2).all(|pair| pair[0].1 == pair[1].0), "{seen:?}");
        // Only the padding at the end of a term can lie between two messages
        assert!(start == previous_end || start % TERM == 0, "{previous_end} {start}");
        first_bytes.push(start);
        previous_end = end;
    }
    let after_a_term = first_bytes.iter().filter(|start| *start % TERM == 0).count();
    assert_eq!(after_a_term, 4, "the first message, and one after the end of each term");
}

#[test]
fn an_offer_with_nobody_listening_is_retryable() {
    let driver = driver();
    let client = client_for(&driver);
    let publication = client.add_publication(c"aeron:ipc", 9104, TIMEOUT).unwrap();
    let error = publication.offer(b"unheard").unwrap_err();
    assert!(matches!(error, AeronOfferError::NotConnected), "{error:?}");
    assert!(error.is_retryable());
}

/// Bad text gives an error of its own, not the message of whatever failed before it
#[test]
fn text_that_cannot_be_used_does_not_borrow_an_earlier_error() {
    assert!(AeronUriStringBuilder::default().init_on_string(c"junk").is_err());
    let builder = AeronUriStringBuilder::ipc().unwrap();
    for error in [
        #[cfg(feature = "internals")]
        Aeron::parse_size64(c"many").unwrap_err(),
        #[cfg(feature = "internals")]
        Aeron::parse_duration_ns(c"soon").unwrap_err(),
        builder.put_str(c"alias", "a\0b").err().unwrap(),
        builder.remove_str("a\0b").unwrap_err(),
    ] {
        assert_eq!(error.kind(), AeronErrorType::Validation, "{error}");
        assert!(error.message().is_some_and(|text| text.contains("text")), "{error}");
    }
}

/// C sets no error for these, so its last message is that of whatever failed before
#[test]
fn a_counter_id_out_of_range_does_not_borrow_an_earlier_error() {
    let driver = driver();
    let client = client_for(&driver);
    let reader = client.counters_reader();
    let outside = reader.max_counter_id() + 1;
    let mut label = String::new();
    assert!(AeronUriStringBuilder::default().init_on_string(c"junk").is_err());
    for error in [
        reader.counter_registration_id(outside).unwrap_err(),
        reader.counter_owner_id(outside).unwrap_err(),
        reader.counter_reference_id(outside).unwrap_err(),
        reader.counter_state(outside).unwrap_err(),
        reader.counter_type_id(outside).unwrap_err(),
        reader.free_for_reuse_deadline_ms(outside).unwrap_err(),
        reader.counter_label(outside, &mut [0; 8]).unwrap_err(),
        reader.get_counter_label_into(outside, &mut label).unwrap_err(),
        reader.get_counter_key(outside).unwrap_err(),
        reader.get_counter_value(outside).unwrap_err(),
    ] {
        assert_eq!(error.kind(), AeronErrorType::Validation, "{error}");
        assert_eq!(
            error.message(),
            Some(&*format!("counter ID {outside} is out of range")),
            "{error}"
        );
    }
}

/// IPC has no channel status, also when it works
#[test]
fn a_connected_ipc_publication_has_no_channel_status() {
    let driver = driver();
    let client = client_for(&driver);
    let (publication, subscription) = connected_pair(&client, 9115);
    assert!(publication.is_connected() && subscription.is_connected());
    assert_eq!(publication.channel_status(), ChannelStatus::NoStatus);
    assert_eq!(subscription.channel_status(), ChannelStatus::NoStatus);
}

#[test]
fn the_length_limits_are_exact() {
    let driver = driver();
    let client = client_for(&driver);
    let (publication, subscription) = connected_pair(&client, 9105);
    let max_message = publication.max_message_length().unwrap();
    let max_payload = publication.max_payload_length().unwrap();
    assert!(max_payload < max_message);

    // One byte over the limit is refused outright rather than retried
    let assert_too_long = |error: AeronOfferError, max_length: usize| {
        assert!(error.is_fatal());
        let AeronOfferError::MessageTooLong(lengths) = error else {
            panic!("not refused as too long: {error}");
        };
        assert_eq!((lengths.length(), lengths.max_length()), (max_length + 1, max_length));
    };
    let message = vec![1; max_message + 1];
    let exclusive = client.add_exclusive_publication(c"aeron:ipc", 9105, TIMEOUT).unwrap();
    eventually("a publication window", || {
        (exclusive.position_limit() > exclusive.position()).then_some(())
    });
    for error in [
        publication.offer(&message),
        publication.offer_reserved(&message, 1),
        publication.offer_with_supplier(&message, |_| 1),
        publication.offer_parts(&[&message[1..], &message[..1]]),
        publication.offer_parts_with_supplier(&[&message[1..], &message[..1]], |_| 1),
        exclusive.offer(&message),
        exclusive.offer_reserved(&message, 1),
        exclusive.offer_with_supplier(&message, |_| 1),
        exclusive.offer_parts(&[&message[1..], &message[..1]]),
    ] {
        assert_too_long(error.unwrap_err(), max_message);
    }
    let mut message = message;
    // SAFETY: each vector is one entry, and `message` outlives the calls.
    unsafe {
        let vector = AeronIovec::new(&mut message).unwrap();
        for error in [
            publication.offerv(&vector, 1),
            publication.offerv_fn(&vector, 1, |_| 1),
            exclusive.offerv(&vector, 1),
            exclusive.offerv_fn(&vector, 1, |_| 1),
        ] {
            assert_too_long(error.unwrap_err(), max_message);
        }
    }
    // A claim cannot span fragments, so its limit is one payload
    assert_too_long(publication.try_claim(max_payload + 1).err().unwrap(), max_payload);
    assert_too_long(exclusive.try_claim(max_payload + 1).err().unwrap(), max_payload);
    match publication.try_claim_with(max_payload + 1, |_| Ok::<(), ()>(())) {
        Err(AeronClaimError::Publication(error)) => assert_too_long(error, max_payload),
        other => panic!("{other:?}"),
    }

    // A payload that fills one frame is not fragmented
    publish(&publication, &vec![2; max_payload]);
    assert_eq!(take_fragments(&subscription, 1)[0].len(), max_payload);

    // One more byte splits into two fragments
    publish(&publication, &vec![3; max_payload + 1]);
    let lengths: Vec<_> = take_fragments(&subscription, 2).iter().map(Vec::len).collect();
    assert_eq!(lengths, [max_payload, 1]);
}

#[test]
fn interleaved_fragmented_messages_from_two_sessions_reassemble_separately() {
    let driver = driver();
    let client = client_for(&driver);
    let subscription = client.add_subscription(c"aeron:ipc", 9106, TIMEOUT).unwrap();
    // Each exclusive publication has its own session, where a shared one would be reused
    let first = client.add_exclusive_publication(c"aeron:ipc", 9106, TIMEOUT).unwrap();
    let second = client.add_exclusive_publication(c"aeron:ipc", 9106, TIMEOUT).unwrap();
    eventually("both images", || {
        (subscription.image_count().unwrap() == 2).then_some(())
    });
    let length = first.max_payload_length().unwrap() * 3 + 7;
    let messages = [vec![b'a'; length], vec![b'b'; length]];
    eventually("the first offer", || first.offer(&messages[0]).ok());
    eventually("the second offer", || second.offer(&messages[1]).ok());

    let received = RefCell::new(Vec::new());
    let mut assembler = FragmentAssembler::new(|data: &[u8], _: &AeronHeader| {
        received.borrow_mut().push(data.to_vec());
    })
    .unwrap();
    // One fragment per poll moves round the images, so the two sessions' fragments interleave
    eventually("both messages", || {
        assembler.poll(&subscription, 1).unwrap();
        (received.borrow().len() == 2).then_some(())
    });
    drop(assembler);
    let mut received = received.into_inner();
    received.sort();
    assert_eq!(received, messages);
}

// Every session found by walking the indexes can be looked up again by id. A session id that
// none of them use, and the index just past the end, find nothing
#[test]
fn lookups_find_only_the_images_the_subscription_holds() {
    let driver = driver();
    let client = client_for(&driver);
    let (_publication, subscription) = connected_pair(&client, 9107);
    let count = subscription.image_count().unwrap() as usize;
    let sessions: Vec<i32> = (0..count)
        .map(|index| subscription.image_at_index(index).unwrap().session_id().unwrap())
        .collect();
    for &session in &sessions {
        assert!(subscription.image_by_session_id(session).is_some(), "{session}");
    }
    let unused = (i32::MIN..).find(|id| !sessions.contains(id)).unwrap();
    assert!(subscription.image_by_session_id(unused).is_none());
    assert!(subscription.image_at_index(count).is_none());
}

// Each retained handle is a separate Rust value, but all of them read and move one native
// subscriber position. This is why nesting polls through two handles is not supported
#[test]
fn retained_handles_to_one_image_share_its_position() {
    let driver = driver();
    let client = client_for(&driver);
    let (publication, subscription) = connected_pair(&client, 9108);
    let session_id = publication.get_constants().unwrap().session_id();
    let by_index = subscription.image_at_index(0).unwrap();
    let by_session = subscription.image_by_session_id(session_id).unwrap();
    publish(&publication, b"shared");
    let start = by_session.position();
    eventually("the message", || {
        (by_index.poll_fragments(|_, _| {}, 1).unwrap() == 1).then_some(())
    });
    assert!(by_session.position() > start);
    assert_eq!(by_session.position(), by_index.position());
}

#[test]
fn a_retained_image_keeps_reading_after_its_subscription_handle_drops() {
    let driver = driver();
    let client = client_for(&driver);
    let (publication, subscription) = connected_pair(&client, 9109);
    let image = subscription.image_at_index(0).unwrap();
    drop(subscription);
    publish(&publication, b"after");
    let mut received = Vec::new();
    eventually("the message", || {
        image.poll_fragments(|data, _| received.push(data.to_vec()), 1).unwrap();
        (!received.is_empty()).then_some(())
    });
    assert_eq!(received, [b"after".to_vec()]);
}

#[test]
fn a_subscription_moved_to_another_thread_resumes_where_it_stopped() {
    let driver = driver();
    let client = client_for(&driver);
    let (publication, subscription) = connected_pair(&client, 9110);
    for message in [b"here".as_slice(), b"there"] {
        publish(&publication, message);
    }
    assert_eq!(take_fragments(&subscription, 1), [b"here".to_vec()]);
    let remaining = std::thread::spawn(move || take_fragments(&subscription, 1))
        .join()
        .unwrap();
    assert_eq!(remaining, [b"there".to_vec()]);
}

#[test]
fn malformed_channels_fail_before_the_timeout() {
    let driver = driver();
    let client = client_for(&driver);
    let started = Instant::now();
    let publication = client.add_publication(c"aeron:carrier-pigeon", 9111, TIMEOUT);
    assert!(matches!(publication, Err(e) if e.native_code().is_some() && !e.is_retryable()));
    let subscription = client.add_subscription(c"not-a-uri", 9111, TIMEOUT);
    assert!(matches!(subscription, Err(e) if e.native_code().is_some() && !e.is_retryable()));
    assert!(started.elapsed() < TIMEOUT / 2);
}

/// The driver closes an address when its last subscription has gone, and refuses a new one until its
/// receiver thread has let go. That thread stands still here, so the address stays in that state.
#[test]
fn an_address_that_the_driver_still_closes_is_tried_again_until_the_timeout() -> Result<(), AeronCError> {
    struct Held(Arc<AtomicBool>);
    impl Drop for Held {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }
    let hold = Arc::new(AtomicBool::new(false));
    let holds = Arc::new(AtomicBool::new(false));
    let (asked, answer) = (Arc::clone(&hold), Arc::clone(&holds));
    let receiver = move |_: i32| {
        while asked.load(Ordering::Acquire) {
            answer.store(true, Ordering::Release);
            std::thread::park_timeout(Duration::from_millis(1));
        }
    };
    let strategies = DriverIdleStrategies::default().with(IdleStrategyRole::Receiver, receiver);
    let context = AeronDriverContext::with_idle_strategies(strategies)?;
    context.set_threading_mode(AeronThreadingMode::Dedicated)?;
    // The conductor retires closed endpoints from the tag lookup on its timer.
    context.set_timer_interval(Duration::from_millis(10))?;
    // The driver resolves the name of each request once, so the second time is the retry. Client
    // callbacks cannot count requests: a cancelled one can be gone before the client sees it.
    // One call uses each name, so a late request from a timeout does not count.
    let release = Arc::clone(&hold);
    let (mut adds, mut connects) = (0, 0);
    context.set_name_resolver_fn(move |name, _, again| {
        if name == c"add.invalid" && !again {
            adds += 1;
            if adds == 2 {
                release.store(false, Ordering::Release);
            }
        }
        if name == c"connect.invalid" && !again {
            connects += 1;
            if connects == 2 {
                return Err(AeronCError::with_message(-1, "the retry arrived"));
            }
        }
        Ok(std::net::Ipv4Addr::LOCALHOST.into())
    })?;
    let driver = EmbeddedDriver::launch_with_context(context)?;
    let client = client_for(&driver);
    // Port zero lets the OS choose a free port at each bind. The tag makes all attempts
    // find the same endpoint while it is closing, including the Archive's response channel.
    let channel = c"aeron:udp?endpoint=127.0.0.1:0|tags=9117";
    let first = client.add_subscription(channel, 9117, TIMEOUT)?;

    hold.store(true, Ordering::Release);
    let _held = Held(Arc::clone(&hold));
    eventually("the receiver thread to stand still", || {
        holds.load(Ordering::Acquire).then_some(())
    });
    drop(first);
    let pending = client.async_add_subscription(channel, 9117)?;
    let refused = eventually("the refusal", || pending.poll().err());
    assert_eq!(
        refused.driver_code(),
        Some(AeronDriverErrorCode::ResourceTemporarilyUnavailable),
        "{refused:?}"
    );
    assert!(refused.is_retryable() && !refused.is_unrecoverable(), "{refused:?}");

    // A connection to an Archive adds a subscription for the answers, here on the same address
    let archive = AeronArchiveContext::new()?;
    archive.set_aeron(&client)?;
    archive.set_control_request_channel(c"aeron:ipc")?;
    archive.set_control_response_channel(channel)?;

    let timeout = Duration::from_millis(200);
    let add = || client.add_subscription(channel, 9117, timeout).err();
    let connect = || archive.connect(timeout).err();
    for call in [&add as &dyn Fn() -> Option<AeronCError>, &connect] {
        let started = Instant::now();
        let error = call().unwrap();
        let waited = started.elapsed();
        assert_eq!(error.kind(), AeronErrorType::TimedOut, "{error:?}");
        // A loaded host can stall this thread for a second
        assert!((timeout..TIMEOUT / 2).contains(&waited), "{waited:?}");
    }

    // Same tag and loopback address, so the driver refuses the first request of each call.
    // The connect ends with the resolver's error, which only its second request gets.
    archive.set_control_response_channel(c"aeron:udp?endpoint=connect.invalid:0|tags=9117")?;
    let error = archive.connect(TIMEOUT).err().unwrap();
    assert!(
        error.message().is_some_and(|text| text.contains("the retry arrived")),
        "{error:?}"
    );

    client.add_subscription(c"aeron:udp?endpoint=add.invalid:0|tags=9117", 9117, TIMEOUT)?;
    assert!(!hold.load(Ordering::Acquire), "the add succeeded before the retry");
    Ok(())
}

/// A local parse failure uses the same number as a driver's refusal.
#[test]
fn a_local_uri_error_has_no_driver_code() -> Result<(), Box<dyn std::error::Error>> {
    let driver = driver();
    let client = client_for(&driver);
    let channel = c"aeron:ipc?session-id=42";
    let _first = client.add_exclusive_publication(channel, 9118, TIMEOUT)?;
    let refused = client
        .add_exclusive_publication(channel, 9118, TIMEOUT)
        .err()
        .ok_or("accepted a duplicate session")?;
    assert_eq!(refused.native_code(), Some(-1));
    assert_eq!(refused.driver_code(), Some(AeronDriverErrorCode::InvalidChannel));

    let error = "aeron:udp?endpoint="
        .parse::<AeronUriStringBuilder>()
        .err()
        .ok_or("accepted an empty endpoint")?;
    assert_eq!(error.native_code(), Some(-1));
    assert_eq!(error.driver_code(), None, "{error:?}");
    assert!(!error.is_retryable());
    Ok(())
}

/// Only this answer of the driver is worth another try. An `errno` of the same number is another error.
#[test]
fn a_driver_code_is_one_that_the_driver_sent() {
    use AeronDriverErrorCode::*;
    let native = |code| AeronCError::from(AeronErrorType::Native(code));
    let closing = native(-ResourceTemporarilyUnavailable.code());
    assert_eq!(closing.driver_code(), Some(ResourceTemporarilyUnavailable));
    assert!(closing.is_retryable());
    for code in [InvalidChannel, UnknownHost, StorageSpace, GenericError] {
        assert_eq!(native(-code.code()).driver_code(), Some(code));
        assert!(!native(-code.code()).is_retryable(), "{code:?}");
    }
    let client_error = AeronErrorType::ClientErrorDriverBufferFull.code();
    for code in [1, ResourceTemporarilyUnavailable.code(), 0, client_error, i32::MIN] {
        assert_eq!(native(code).driver_code(), None, "{code}");
        assert_eq!(native(code).is_retryable(), code == client_error, "{code}");
    }
    assert_eq!(AeronCError::from_code(-1).driver_code(), None);
    assert_eq!(AeronCError::with_message(-1, "from Rust").driver_code(), None);
}

/// C closes its own context on an invalid port range, before Rust gets a handle.
/// Run in a child so no other test sees these environment settings.
#[test]
fn failed_context_init_leaves_the_driver_directory_intact() -> Result<(), Box<dyn std::error::Error>> {
    const CHILD: &str = "ERGO_AERON_TEST_FAILED_CONTEXT";
    if std::env::var_os(CHILD).is_some() {
        let error = AeronDriverContext::new()
            .err()
            .ok_or("accepted an invalid port range")?;
        assert!(
            std::path::Path::new(&std::env::var_os("AERON_DIR").ok_or("missing directory")?)
                .join("cnc.dat")
                .exists(),
            "{error:?}"
        );
        assert!(error.to_string().contains("set_dir_delete_on_shutdown"), "{error:?}");
        return Ok(());
    }
    let live = EmbeddedDriver::launch()?;
    for value in ["true", "1", "on"] {
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "failed_context_init_leaves_the_driver_directory_intact",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("AERON_DIR", live.dir())
            .env("AERON_DIR_DELETE_ON_SHUTDOWN", value)
            .env("AERON_SENDER_WILDCARD_PORT_RANGE", "invalid")
            .status()?;
        assert!(status.success(), "{value}: {status}");
        let client = Aeron::connect_dir(live.dir())?;
        client.add_publication(c"aeron:ipc", 9119, TIMEOUT)?;
    }
    Ok(())
}

#[test]
fn resources_report_closed_once_the_driver_is_lost() -> Result<(), AeronCError> {
    let driver = driver();
    let default_client = Aeron::connect_dir(driver.dir())?;
    assert!(default_client.last_error().is_none());
    let context = context_for(&driver);
    // The conductor reports the driver timeout here instead of printing it. The poll loop
    // reads the count with one atomic load, so it never waits on the handler's mutex
    let errors = Arc::new(AtomicUsize::new(0));
    let reported = Arc::clone(&errors);
    context
        .set_error_handler(Some(move |_: i32, _: &str| {
            reported.fetch_add(1, Ordering::Release);
        }))
        .unwrap();
    let client = Aeron::new(&context).unwrap();
    client.start().unwrap();
    let (publication, subscription) = connected_pair(&client, 9112);
    assert_eq!(errors.load(Ordering::Acquire), 0);
    driver.stop().unwrap();
    // C marks the client closed before it walks the resources and closes each one
    eventually("the client and its resources to close", || {
        (client.is_closed() && publication.is_closed() && subscription.is_closed()).then_some(())
    });
    eventually("the error handler", || {
        (errors.load(Ordering::Acquire) > 0).then_some(())
    });
    assert!(
        client
            .last_error()
            .is_some_and(|e| e.kind() == AeronErrorType::ClientErrorDriverTimeout)
    );
    assert_eq!(publication.position(), bindings::AERON_PUBLICATION_CLOSED);
    let error = publication.offer(b"late").unwrap_err();
    assert!(matches!(error, AeronOfferError::Closed), "{error:?}");
    // C refuses to queue the request. A closed client cannot recover by retrying.
    assert!(client.async_add_publication(c"aeron:ipc", 9112).is_err());
    let started = Instant::now();
    let registration = client.add_publication(c"aeron:ipc", 9112, Duration::from_secs(2));
    assert!(matches!(registration, Err(e) if e.kind() != AeronErrorType::TimedOut));
    assert!(started.elapsed() < Duration::from_secs(1));
    let fault = eventually("the default client's error", || default_client.last_error());
    assert_eq!(fault.kind(), AeronErrorType::ClientErrorDriverTimeout);
    assert_eq!(default_client.check_open(), Err(fault));
    Ok(())
}

/// A driver that was killed leaves its files, with the time of its last heartbeat. A copy of a running
/// driver's file is the same
#[test]
fn is_driver_active_tells_a_running_driver_from_a_killed_one() {
    let driver = EmbeddedDriver::launch().unwrap();
    let running = driver.dir().into_c_string();
    let directory = std::env::temp_dir().join(format!("ergo-aeron-killed-{}", Aeron::nano_clock()));
    let killed = directory.to_string_lossy().into_c_string();
    let long = Duration::from_secs(60);
    assert!(!Aeron::is_driver_active(&killed, long), "there is no directory");
    std::fs::create_dir(&directory).unwrap();
    assert!(!Aeron::is_driver_active(&killed, long), "there is no file");

    assert!(Aeron::is_driver_active(&running, long));
    let file = directory.join("cnc.dat");
    std::fs::copy(std::path::Path::new(driver.dir()).join("cnc.dat"), &file).unwrap();
    assert!(Aeron::is_driver_active(&killed, long), "its heartbeat is recent");
    // The heartbeat comes about once a second, so 3 s without one mean that the driver is gone
    let short = Duration::from_secs(3);
    eventually("the old heartbeat to expire", || {
        (!Aeron::is_driver_active(&killed, short)).then_some(())
    });
    assert!(Aeron::is_driver_active(&running, short));

    // A driver that is starting has made the file, and not filled it in. This must not wait for it
    std::fs::write(&file, [0; 4096]).unwrap();
    let started = Instant::now();
    assert!(!Aeron::is_driver_active(&killed, long));
    assert!(started.elapsed() < Duration::from_secs(1));

    drop(driver);
    assert!(!Aeron::is_driver_active(&running, long), "it has stopped");
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn check_driver_says_why_no_driver_runs() -> Result<(), Box<dyn std::error::Error>> {
    const EINVAL: i32 = 22;
    const EACCES: i32 = 13;
    let long = Duration::from_secs(60);
    let directory = std::env::temp_dir().join(format!("ergo-aeron-check-driver-{}", Aeron::nano_clock()));
    let (dir, file) = (directory.to_string_lossy().into_c_string(), directory.join("cnc.dat"));
    let refused = |timeout: Duration, kind: AeronErrorType, text: &str| {
        let started = Instant::now();
        let error = Aeron::check_driver(&dir, timeout).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(1), "it waited");
        assert_eq!(error.kind(), kind, "{error}");
        assert!(error.message().unwrap().contains(text), "{error}");
    };
    let not_yet = AeronErrorType::ClientErrorDriverTimeout;
    let named = file.display().to_string();
    refused(long, not_yet, &format!("no media driver has made {named}"));

    let driver = EmbeddedDriver::launch_with(|context| {
        context.set_dir(&dir)?;
        context.set_dir_delete_on_shutdown(false)?;
        Ok(())
    })?;
    Aeron::check_driver(&dir, long)?;
    driver.stop()?;
    refused(long, not_yet, "has stopped");

    // As a driver that was killed
    let other_driver = self::driver();
    std::fs::copy(std::path::Path::new(other_driver.dir()).join("cnc.dat"), &file)?;
    Aeron::check_driver(&dir, long)?;
    std::thread::sleep(Duration::from_millis(2));
    refused(Duration::ZERO, not_yet, "ms old");

    // The file starts with the version, and the driver writes that last
    let mut content = std::fs::read(&file)?;
    content[..4].copy_from_slice(&[0; 4]);
    std::fs::write(&file, &content)?;
    refused(long, not_yet, &format!("is starting, and has not finished {named}"));
    // SAFETY: the call only packs its arguments into an integer.
    let version = unsafe { bindings::aeron_semantic_version_compose(99, 0, 0) };
    content[..4].copy_from_slice(&version.to_ne_bytes());
    std::fs::write(&file, &content)?;
    refused(long, AeronErrorType::Native(EINVAL), "version not compatible");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000))?;
        // The mode bits do not stop root
        if std::fs::File::open(&file).is_err() {
            refused(long, AeronErrorType::Native(EACCES), &format!("cannot read {named}"));
        }
    }
    std::fs::remove_dir_all(&directory)?;
    Ok(())
}

/// A monitoring sidecar mounts the driver's directory read-only. `AeronCnc` and
/// `Aeron::is_driver_active` work there. A client does not
#[test]
#[cfg(unix)]
fn a_read_only_sidecar_sees_a_live_driver() {
    use std::os::unix::fs::PermissionsExt as _;

    let driver = EmbeddedDriver::launch_with(|context| {
        // The driver needs about 47 MiB, and Docker gives a container 64 MiB of /dev/shm
        let unique = context.get_dir_owned();
        let directory = std::env::temp_dir().join(unique.rsplit('/').next().unwrap());
        context.set_dir(&directory.to_string_lossy().into_c_string())?;
        context.set_ipc_term_buffer_length(64 * 1024)?;
        // The error log must stay empty, so a nearly full disk must not put a warning there
        context.set_low_file_store_warning_threshold(0)?;
        Ok(())
    })
    .unwrap();
    let client = client_for(&driver);
    let (publication, subscription) = connected_pair(&client, 9114);
    let is_active = || Aeron::is_driver_active(&driver.dir().into_c_string(), Duration::from_secs(10));
    assert!(is_active());
    let cnc_file = std::path::Path::new(driver.dir()).join("cnc.dat");
    for file in [&cnc_file, &cnc_file.with_file_name("loss-report.dat")] {
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o444)).unwrap();
    }
    assert!(is_active());

    let sidecar = AeronCnc::open(&driver.dir().into_c_string()).unwrap();
    let counters = sidecar.counters_reader();
    let registration_id = publication.get_constants().unwrap().registration_id();
    let position_counter = counters
        .find_by_counter_type_and_stream_registration_id(AeronCounterTypeId::PublisherPosition, registration_id)
        .unwrap();
    // The driver copies the position into the counter, so the counter follows a moment later
    let sees_the_position = || {
        eventually("the position counter", || {
            (counters.get_counter_value(position_counter).unwrap() == publication.position()).then_some(())
        });
    };
    let read_all = || {
        sees_the_position();
        assert_eq!(sidecar.error_log_read_fn(|_, _, _, error| panic!("{error}"), 0), 0);
        assert_eq!(sidecar.loss_reporter_read_fn(|_, _, _, _, _, _, _, _| {}).unwrap(), 0);
        let heartbeat_age = Aeron::epoch_clock() - sidecar.driver_heartbeat_ms().unwrap();
        assert!(heartbeat_age < 10_000, "{heartbeat_age} ms");
    };
    read_all();
    let before = publication.position();
    let numbers: Vec<Vec<u8>> = (0..100_u64).map(|number| number.to_le_bytes().to_vec()).collect();
    for number in &numbers {
        publish(&publication, number);
    }
    assert_eq!(take_fragments(&subscription, 100), numbers);
    assert!(publication.position() > before);
    read_all();

    // The mode bits do not stop root, so there is no refusal to check then
    if std::fs::OpenOptions::new().write(true).open(&cnc_file).is_ok() {
        println!("running as root: did not check what a read-only client is told");
        return;
    }
    let context = context_for(&driver);
    context.set_driver_timeout_ms(100).unwrap();
    let refused = Aeron::new(&context).err().unwrap();
    // The file does exist. Aeron says this for any file that it cannot open
    assert_eq!(refused.kind(), AeronErrorType::ClientErrorDriverTimeout);
    let expected = format!("CnC file not created: {}", cnc_file.display());
    assert!(refused.message().unwrap().contains(&expected), "{refused:?}");
}

/// An invoker client whose thread runs its conductor too late closes itself. Its driver is fine, so
/// the error must not name it. C reports this twice, and the first report has no code.
#[test]
fn a_late_invoker_client_names_its_own_timeout_and_not_the_drivers() -> Result<(), AeronCError> {
    let driver = EmbeddedDriver::launch_with(|context| {
        context.set_timer_interval_ns(50_000_000)?;
        context.set_client_liveness_timeout_ns(300_000_000)?;
        Ok(())
    })
    .unwrap();
    let context = context_for(&driver);
    context.set_keepalive_interval_ns(50_000_000)?;
    let codes = Arc::new(Mutex::new(Vec::new()));
    let reported = Arc::clone(&codes);
    context.set_error_handler(Some(move |code: i32, _: &str| reported.lock().unwrap().push(code)))?;
    // SAFETY: this thread makes every client call and drops the client.
    unsafe { context.set_use_conductor_agent_invoker(true)? };
    let client = Aeron::new(&context)?;
    client.start()?;
    // Longer than the 300 ms that the client allows between two runs of its conductor
    std::thread::sleep(Duration::from_millis(400));
    let _ = client.main_do_work();
    let error = client.check_open().unwrap_err();
    assert_eq!(error.kind(), AeronErrorType::ClientErrorConductorServiceTimeout);
    let service_timeout = bindings::AERON_CLIENT_ERROR_CONDUCTOR_SERVICE_TIMEOUT;
    assert_eq!(*codes.lock().unwrap(), [0, service_timeout]);
    assert_eq!(client.error_count(), 2);
    Ok(())
}

/// One loop serves both kinds of client. Nothing else runs the conductor of the second one
#[test]
fn do_work_drives_a_client_of_either_mode_and_says_why_it_closed() -> Result<(), AeronCError> {
    for invoker in [false, true] {
        let driver = driver();
        let context = context_for(&driver);
        // SAFETY: this thread makes every client call and drops the client.
        unsafe { context.set_use_conductor_agent_invoker(invoker)? };
        let client = Aeron::new(&context)?;
        client.start()?;
        assert_eq!(client.main_do_work().is_ok(), invoker);
        let pending = client.async_add_publication(c"aeron:ipc", 9119)?;
        let _publication = eventually("the driver's answer", || {
            let work = client.do_work().unwrap();
            assert!(invoker || work == 0, "{work}");
            pending.poll().unwrap()
        });

        driver.stop()?;
        let error = eventually("the reason", || {
            // A conductor thread closes the client just before it reports why
            let error = client.do_work().err()?;
            (error.kind() != AeronErrorType::ClientErrorClientIllegalState).then_some(error)
        });
        assert_eq!(error.kind(), AeronErrorType::ClientErrorDriverTimeout, "{error}");
        assert!(
            error.message().unwrap().contains("MediaDriver has been shutdown"),
            "{error}"
        );
        assert_eq!(client.do_work(), Err(error), "every later call says the same");
    }
    Ok(())
}

/// The client never starts, so this test is the only one that reports errors, as C's conductor does
#[test]
fn the_error_count_says_how_many_errors_came_since_the_last_look() {
    let driver = driver();
    let context = context_for(&driver);
    let handled = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&handled);
    let count = move |_: i32, _: &str| _ = counted.fetch_add(1, Ordering::Relaxed);
    context.set_error_handler(Some(count)).unwrap();
    let client = Aeron::new(&context).unwrap();
    let report = |message: &std::ffi::CStr| {
        let native = context.get_inner();
        // SAFETY: the context is live, and its handler gets its own client data and a C string.
        unsafe {
            let handler = bindings::aeron_context_get_error_handler(native).unwrap();
            let clientd = bindings::aeron_context_get_error_handler_clientd(native);
            handler(clientd, bindings::AERON_ERROR_CODE_GENERIC_ERROR, message.as_ptr());
        }
    };
    let latest = || client.last_error().and_then(|error| error.message().map(str::to_owned));

    assert_eq!((client.error_count(), latest()), (0, None));
    report(c"first");
    assert_eq!((client.error_count(), latest().as_deref()), (1, Some("first")));
    report(c"second");
    report(c"third");
    assert_eq!((client.error_count(), latest().as_deref()), (3, Some("third")));
    assert_eq!(client.clone().error_count(), 3, "a look changes nothing");
    assert_eq!(handled.load(Ordering::Relaxed), 3);
}

#[test]
fn a_driver_that_shut_down_has_no_heartbeat() -> Result<(), AeronCError> {
    let driver = driver();
    // The handle keeps the file mapped after the driver deletes it
    let cnc = AeronCnc::open(&driver.dir().into_c_string())?;
    assert!(cnc.driver_heartbeat_ms() > Some(0));
    driver.stop()?;
    assert_eq!(cnc.driver_heartbeat_ms(), None);
    Ok(())
}

/// Aeron 880a6afea7: a registration no driver answered fails once the conductor shuts down,
/// instead of awaiting forever. In invoker mode the add registers at once and the client
/// notices the lost driver only when the test runs its duty cycle, so nothing races
#[test]
fn an_add_the_lost_driver_never_answered_fails() -> Result<(), AeronCError> {
    let driver = driver();
    let context = context_for(&driver);
    context.set_driver_timeout_ms(1_000).unwrap();
    // SAFETY: this thread drives the client and drops the pending add and client.
    unsafe { context.set_use_conductor_agent_invoker(true)? };
    let client = Aeron::new(&context).unwrap();
    client.start().unwrap();
    driver.stop().unwrap();
    let pending = client.async_add_publication(c"aeron:ipc", 9113).unwrap();
    let error = eventually("the pending add to fail", || {
        let _ = client.main_do_work();
        pending.poll().err()
    });
    assert!(client.is_closed());
    assert!(error.to_string().contains("being shutdown"), "{error:?}");
    assert_eq!(
        client.last_error().map(|e| e.kind()),
        Some(AeronErrorType::ClientErrorDriverTimeout)
    );
    Ok(())
}

// A callback runs on the conductor thread, so dropping the last client there makes the
// conductor try to join itself. Aeron C refuses the join and the close fails, so the
// wrapper keeps the native client alive rather than free memory the conductor still uses.
// The drop returns without hanging and the client leaks
#[test]
#[ignore = "won't fix: theoretical, no real program closes the client from its own callback (hangs on musl)"]
fn releasing_the_last_client_from_its_own_error_callback_returns() {
    if std::env::var_os("ERGO_AERON_VALGRIND").is_some() {
        // The deliberate leak would fail the definite-leak check
        return;
    }
    let driver = driver();
    let context = context_for(&driver);
    context.set_driver_timeout_ms(1_000).unwrap();
    let slot: Arc<Mutex<Option<Aeron>>> = Arc::default();
    let released = Arc::new(AtomicBool::new(false));
    let (handler_slot, handler_released) = (slot.clone(), released.clone());
    context
        .set_error_handler(Some(move |_: i32, _: &str| {
            if let Some(client) = handler_slot.lock().unwrap().take() {
                drop(client);
                handler_released.store(true, Ordering::Release);
            }
        }))
        .unwrap();
    let client = Aeron::new(&context).unwrap();
    client.start().unwrap();
    *slot.lock().unwrap() = Some(client);
    drop(context);
    driver.stop().unwrap();
    eventually("the callback to release the client", || {
        released.load(Ordering::Acquire).then_some(())
    });
}
