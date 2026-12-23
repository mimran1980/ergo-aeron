//! Compile-time trait checks and concurrent use of the native client.
use ergo_aeron::*;
use ergo_aeron::{AeronDriver, AeronDriverContext, testing::EmbeddedDriver};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

#[cfg(feature = "log-c-bindings")]
#[path = "../src/test_logger.rs"]
mod test_logger;

/// The most any test waits for an event that is about to happen. A passing run never gets near
/// it; it only ends a hang, and is long enough for a host where every test, with its own driver,
/// runs under heavy load.
const WAIT: Duration = Duration::from_secs(60);

// Ambiguous inference makes this fail to compile if the type gains the trait.
macro_rules! assert_not_impl {
    ($ty:ty, $bound:ident) => {
        const _: fn() = || {
            trait Ambiguous<A> {
                fn check() {}
            }
            impl<T: ?Sized> Ambiguous<()> for T {}
            struct HasTrait;
            impl<T: ?Sized + $bound> Ambiguous<HasTrait> for T {}
            let _ = <$ty as Ambiguous<_>>::check;
        };
    };
}
macro_rules! local {
    ($($ty:ty),+ $(,)?) => { $(assert_not_impl!($ty, Send); assert_not_impl!($ty, Sync);)+ };
}
local!(
    AeronContext,
    AeronExclusivePublication,
    AeronImage,
    FragmentAssembler<fn(&[u8], &AeronHeader)>,
    ControlledFragmentAssembler<fn(&[u8], &AeronHeader) -> bindings::aeron_controlled_fragment_handler_action_t>,
    AeronAsyncAddPublication,
    AeronAsyncAddSubscription,
    Handler<usize>,
    AeronClaim<'static>,
    AeronDriverContext,
    AeronDriver
);
// A subscription may move to one polling thread, but `Sync` would let two threads poll it
assert_not_impl!(AeronSubscription, Sync);
// A clone could be moved to a second thread and poll alongside the first
assert_not_impl!(AeronSubscription, Clone);
assert_not_impl!(FragmentAssembler<fn(&[u8], &AeronHeader)>, Clone);
assert_not_impl!(
    ControlledFragmentAssembler<fn(&[u8], &AeronHeader) -> bindings::aeron_controlled_fragment_handler_action_t>,
    Clone
);

assert_not_impl!(AeronPublicationRef, Clone);
assert_not_impl!(AeronSubscriptionRef, Clone);
assert_not_impl!(
    AeronCountersReaderBuffers<Inline<bindings::aeron_counters_reader_buffers_t>>,
    Clone
);
local!(
    AeronContextRef,
    AeronSubscriptionRef,
    AeronExclusivePublicationRef,
    AeronImageRef
);

#[test]
fn concurrent_handles_and_shared_callbacks_have_the_required_traits() {
    fn shared<T: Send + Sync>() {}
    shared::<Aeron>();
    shared::<AeronPublication>();
    shared::<AeronPublicationRef>();
    shared::<OwnedWithReference<Arc<()>, Aeron>>();
    shared::<AeronCounter>();
    shared::<AeronCountersReader>();
    // Callback state needs Send; the mutex supplies Sync.
    shared::<SharedHandler<Cell<usize>>>();
    fn movable<T: Send>() {}
    movable::<AeronSubscription>();
}

fn driver() -> EmbeddedDriver {
    // Tests run in parallel, so a clock reading alone can repeat and two drivers would share a directory
    static NEXT_DRIVER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let directory = std::env::temp_dir().join(format!(
        "ergo-aeron-threads-{}-{}-{}",
        std::process::id(),
        NEXT_DRIVER.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        Aeron::nano_clock()
    ));
    EmbeddedDriver::launch_with(|context| {
        context
            .set_dir(&directory.to_string_lossy().into_c_string())
            .map(|_| ())
    })
    .unwrap()
}

fn connect(driver: &EmbeddedDriver) -> Aeron {
    Aeron::connect_dir(driver.dir()).unwrap()
}

fn pair(client: &Aeron, stream: i32) -> (AeronPublication, AeronSubscription) {
    let publication = client.add_publication(AERON_IPC_STREAM, stream, WAIT).unwrap();
    let subscription = client.add_subscription(AERON_IPC_STREAM, stream, WAIT).unwrap();
    let deadline = Instant::now() + WAIT;
    while !publication.is_connected() {
        assert!(Instant::now() < deadline, "publication did not connect");
        std::thread::yield_now();
    }
    (publication, subscription)
}

/// The unavailable callback is the last place that sees an image, so it must be able to save how
/// far the application consumed, also when the last thing consumed is the padding of a full term.
#[test]
fn an_unavailable_image_callback_reads_the_consumed_position() {
    const TERM: i64 = 64 * 1024;
    let driver = driver();
    let client = connect(&driver);
    let channel = c"aeron:ipc?term-length=64k";
    for (stream, fill_the_term) in [(8690, false), (8691, true)] {
        let saved = Arc::new(std::sync::Mutex::new(None));
        let save = saved.clone();
        let on_unavailable =
            SharedHandler::new_shared(move |_: &AeronSubscriptionLent<'_>, image: &AeronImageLent<'_>| {
                *save.lock().unwrap() = Some(image.position());
            });
        let publication = client.add_exclusive_publication(channel, stream, WAIT).unwrap();
        let subscription = client
            .add_subscription_with_handlers(channel, stream, Handlers::NONE, Some(&on_unavailable), WAIT)
            .unwrap();
        let deadline = Instant::now() + WAIT;
        let (mut sent, mut received) = (0, 0);
        while fill_the_term || sent < 3 {
            match publication.offer(&[7; 1000]) {
                Ok(_) => sent += 1,
                // The message does not fit, so the publication pads the term to its end
                Err(AeronOfferError::AdminAction) => break,
                Err(error) => assert!(error.is_retryable(), "{error:?}"),
            }
            subscription.poll_fragments(|_, _| received += 1, 10).unwrap();
            assert!(Instant::now() < deadline, "the publication stalled");
        }
        let end = publication.position();
        assert_eq!(end % TERM == 0, fill_the_term, "{end}");
        while subscription.image_at_index(0).unwrap().position() < end {
            subscription.poll_fragments(|_, _| received += 1, 10).unwrap();
            assert!(Instant::now() < deadline, "the subscription stalled");
        }
        assert_eq!(received, sent);

        publication.close().unwrap();
        let deadline = Instant::now() + WAIT;
        while saved.lock().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the image stayed available");
            std::thread::yield_now();
        }
        assert_eq!(*saved.lock().unwrap(), Some(end));
    }
}

#[test]
fn cloned_publications_publish_from_several_threads_and_keep_the_client_alive() {
    const THREADS: usize = 4;
    const MESSAGES: usize = 1000;
    let driver = driver();
    let client = connect(&driver);
    let (publication, subscription) = pair(&client, 8601);
    let start = Arc::new(Barrier::new(THREADS + 1));
    let deadline = Instant::now() + WAIT;
    let mut workers = Vec::new();
    for producer in 0..THREADS {
        let publication = publication.clone();
        let start = start.clone();
        workers.push(std::thread::spawn(move || {
            start.wait();
            for sequence in 0..MESSAGES {
                let id = (producer * MESSAGES + sequence) as u64;
                while publication.offer(&id.to_le_bytes()).is_err() {
                    assert!(Instant::now() < deadline, "publisher stalled");
                    std::thread::yield_now();
                }
            }
        }));
    }
    // Closing these clones must leave the workers' handles usable.
    publication.close().unwrap();
    client.close().unwrap();
    start.wait();
    let mut seen = vec![false; THREADS * MESSAGES];
    let mut received = 0;
    while received < seen.len() {
        subscription
            .poll_fragments(
                |bytes, _| {
                    let id = u64::from_le_bytes(bytes.try_into().unwrap()) as usize;
                    assert!(!seen[id], "duplicate message {id}");
                    seen[id] = true;
                    received += 1;
                },
                64,
            )
            .unwrap();
        assert!(Instant::now() < deadline, "receiver stalled at {received}");
    }
    for worker in workers {
        worker.join().unwrap();
    }
    assert!(seen.into_iter().all(|value| value));
}

#[test]
fn subscription_handoff_preserves_position_while_another_thread_publishes() {
    const MESSAGES: u64 = 1000;
    let driver = driver();
    let client = connect(&driver);
    let (publication, subscription) = pair(&client, 8610);
    let deadline = Instant::now() + WAIT;
    let handoff = Arc::new(Barrier::new(2));
    let publisher_handoff = handoff.clone();
    let publisher = std::thread::spawn(move || {
        for sequence in 0..MESSAGES {
            if sequence == MESSAGES / 2 {
                publisher_handoff.wait();
            }
            while let Err(error) = publication.offer(&sequence.to_le_bytes()) {
                assert!(error.is_retryable(), "{error}");
                assert!(Instant::now() < deadline, "publisher stalled");
                std::thread::yield_now();
            }
        }
    });
    let mut received = 0;
    while received < MESSAGES / 2 {
        let limit = (MESSAGES / 2 - received).min(64) as usize;
        subscription
            .poll_fragments(
                |bytes, _| {
                    assert_eq!(u64::from_le_bytes(bytes.try_into().unwrap()), received);
                    received += 1;
                },
                limit,
            )
            .unwrap();
        assert!(Instant::now() < deadline, "first polling thread stalled");
    }
    // Move the sole subscription owner, including its existing image positions.
    drop(client);
    let receiver = std::thread::spawn(move || {
        // The publisher sends the remaining half only after the handoff.
        handoff.wait();
        while received < MESSAGES {
            subscription
                .poll_fragments(
                    |bytes, _| {
                        assert_eq!(u64::from_le_bytes(bytes.try_into().unwrap()), received);
                        received += 1;
                    },
                    64,
                )
                .unwrap();
            assert!(Instant::now() < deadline, "second polling thread stalled");
        }
        received
    });
    publisher.join().unwrap();
    assert_eq!(receiver.join().unwrap(), MESSAGES);
}

#[test]
fn exclusive_publication_is_created_and_claimed_on_its_own_thread() {
    const MESSAGES: u64 = 1000;
    let driver = driver();
    let client = connect(&driver);
    let subscription = client.add_subscription(c"aeron:ipc", 8611, WAIT).unwrap();
    let deadline = Instant::now() + WAIT;
    let publisher = std::thread::spawn(move || {
        // Aeron is shared, but this exclusive publication and its clone stay local.
        let publication = client.add_exclusive_publication(c"aeron:ipc", 8611, WAIT).unwrap();
        let local = publication.clone();
        drop(publication);
        drop(client);
        for sequence in 0..MESSAGES {
            loop {
                match local.try_claim(8) {
                    Ok(mut claim) => {
                        claim.data().copy_from_slice(&sequence.to_le_bytes());
                        claim.commit();
                        break;
                    }
                    Err(error) => assert!(error.is_retryable(), "{error}"),
                }
                assert!(Instant::now() < deadline, "exclusive publisher stalled");
                std::thread::yield_now();
            }
        }
    });
    let mut received = 0;
    while received < MESSAGES {
        subscription
            .poll_fragments(
                |bytes, _| {
                    assert_eq!(u64::from_le_bytes(bytes.try_into().unwrap()), received);
                    received += 1;
                },
                64,
            )
            .unwrap();
        assert!(Instant::now() < deadline, "receiver stalled at {received}");
    }
    publisher.join().unwrap();
    assert_eq!(received, MESSAGES);
}

#[test]
fn closing_a_publication_clone_does_not_invalidate_an_active_claim() {
    let driver = driver();
    let client = connect(&driver);
    let (publication, subscription) = pair(&client, 8602);
    let other = publication.clone();
    let mut claim = publication.try_claim(8).unwrap();
    other.close().unwrap();
    claim.data().copy_from_slice(b"claimed!");
    claim.commit();
    let deadline = Instant::now() + WAIT;
    let mut received = false;
    while !received {
        subscription
            .poll_fragments(
                |bytes, _| {
                    assert_eq!(bytes, b"claimed!");
                    received = true;
                },
                10,
            )
            .unwrap();
        assert!(Instant::now() < deadline);
    }
}

#[test]
fn native_assembler_delivers_fragmented_messages_after_a_delegate_panic() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::rc::Rc;

    let driver = driver();
    let client = connect(&driver);
    let (publication, subscription) = pair(&client, 8605);
    let length = publication.max_payload_length().unwrap() + 17;
    let payload = vec![7u8; length];
    let calls = Rc::new(Cell::new(0));
    let callback_calls = calls.clone();
    let mut assembler = FragmentAssembler::new(move |bytes: &[u8], _: &AeronHeader| {
        assert_eq!(bytes.len(), length);
        assert_eq!(bytes.first(), Some(&7));
        assert_eq!(bytes.last(), Some(&7));
        let call = callback_calls.get() + 1;
        callback_calls.set(call);
        assert_ne!(call, 1, "delegate panic for recovery test");
    })
    .unwrap();
    let deadline = Instant::now() + WAIT;
    for message in 1..=2 {
        while publication.offer(&payload).is_err() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        while calls.get() < message {
            let result = catch_unwind(AssertUnwindSafe(|| assembler.poll(&subscription, 64).unwrap()));
            assert_eq!(result.is_err(), message == 1 && calls.get() == 1);
            assert!(Instant::now() < deadline);
        }
    }
    assert_eq!(calls.get(), 2);
}

#[test]
fn counter_output_getters_handle_success_and_unwritten_error_outputs() {
    #[cfg(feature = "log-c-bindings")]
    test_logger::init(log::LevelFilter::Info);
    let driver = driver();
    let client = connect(&driver);
    let counter = client.add_counter(86, &[], "output-initialization", WAIT).unwrap();
    let constants = counter.get_constants().unwrap();
    let reader = client.counters_reader();
    let id = constants.counter_id();
    assert_eq!(reader.counter_registration_id(id).unwrap(), constants.registration_id());
    assert_eq!(reader.counter_owner_id(id).unwrap(), client.client_id());
    assert_eq!(reader.counter_reference_id(id).unwrap(), 0);
    assert_eq!(reader.counter_type_id(id).unwrap(), 86);
    assert_eq!(reader.counter_type(id).unwrap(), AeronCounterTypeId::from_code(86));
    assert_eq!(reader.counter_record_state(id).unwrap(), AeronCounterState::Allocated);
    assert_eq!(
        reader.counter_state(id).unwrap(),
        bindings::AERON_COUNTER_RECORD_ALLOCATED
    );
    assert_eq!(
        reader.free_for_reuse_deadline_ms(id).unwrap(),
        bindings::AERON_COUNTER_NOT_FREE_TO_REUSE
    );

    // These native error paths return without writing the output pointer.
    for invalid in [-1, i32::MAX] {
        assert!(reader.counter_registration_id(invalid).is_err());
        assert!(reader.counter_owner_id(invalid).is_err());
        assert!(reader.counter_reference_id(invalid).is_err());
        assert!(reader.counter_type_id(invalid).is_err());
        assert!(reader.counter_state(invalid).is_err());
        assert!(reader.counter_type(invalid).is_err());
        assert!(reader.counter_record_state(invalid).is_err());
        assert!(reader.free_for_reuse_deadline_ms(invalid).is_err());
    }
}

#[test]
fn typed_counter_reader_methods_match_the_raw_ones() {
    let driver = driver();
    let client = connect(&driver);
    let reader = client.counters_reader();

    // The driver allocates system counter ids from the enum values
    let version = reader
        .system_counter_value(AeronSystemCounterType::ControlProtocolVersion)
        .unwrap();
    assert_eq!(
        version,
        reader
            .get_counter_value(AeronSystemCounterType::ControlProtocolVersion as i32)
            .unwrap()
    );
    assert!(version > 0);
    assert_eq!(
        reader.counter_type(AeronSystemCounterType::BytesSent as i32).unwrap(),
        AeronCounterTypeId::SystemCounter
    );

    // The driver adds the client heartbeat counter, keyed by the client id, on the first
    // client command, so it exists once `add_counter` returns
    let counter = client.add_counter(1_000_001, &[], "application type", WAIT).unwrap();
    let id = counter.get_constants().unwrap().counter_id();
    let heartbeat = reader.find_by_counter_type_and_stream_registration_id(
        AeronCounterTypeId::ClientHeartbeatTimestamp,
        client.client_id(),
    );
    assert!(heartbeat.is_some());
    assert_eq!(
        heartbeat,
        reader.find_by_stream_registration_id(AeronCounterTypeId::ClientHeartbeatTimestamp.code(), client.client_id())
    );
    assert_eq!(
        reader.find_by_counter_type(AeronCounterTypeId::ClientHeartbeatTimestamp, |_| false),
        None
    );

    // The client's conductor thread appends its name and version to the heartbeat label on its
    // own schedule. Wait for that, or it can land between the two scans below.
    let heartbeat = heartbeat.unwrap();
    let deadline = Instant::now() + WAIT;
    while !reader
        .get_counter_label_owned(heartbeat, 256)
        .unwrap()
        .contains(" version=")
    {
        assert!(Instant::now() < deadline, "the heartbeat label was never extended");
        std::thread::yield_now();
    }

    // Values are live (the driver keeps updating its cycle-time counters), so compare the rest
    let mut raw = Vec::new();
    reader.foreach_counter_fn(|_, id, type_id, _, label| raw.push((id, type_id, label.to_owned())));
    let mut typed = Vec::new();
    reader.foreach_typed_counter_fn(|_, id, counter_type, _, label| {
        typed.push((id, counter_type.code(), label.to_owned()))
    });
    assert_eq!(raw, typed);
    let mut application = None;
    reader.foreach_typed_counter_fn(|_, counter_id, counter_type, _, _| {
        if counter_id == id {
            application = Some(counter_type);
        }
    });
    assert_eq!(application, Some(AeronCounterTypeId::Unknown(1_000_001)));
    assert_eq!(
        reader.find_by_counter_type(AeronCounterTypeId::Unknown(1_000_001), |_| true),
        Some(id)
    );
}

#[test]
fn shared_counter_updates_are_atomic_after_the_client_handle_is_dropped() {
    let driver = driver();
    let client = connect(&driver);
    let counter = client.add_counter(86, &[], "thread-safety", WAIT).unwrap();
    drop(client);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            let counter = &counter;
            scope.spawn(move || {
                for _ in 0..10_000 {
                    counter.addr_atomic().fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });
    assert_eq!(counter.addr_atomic().load(Ordering::Relaxed), 40_000);
}

#[test]
fn a_context_belongs_to_one_client() {
    let driver = driver();
    let context = AeronContext::new().unwrap();
    context.set_dir(&driver.dir().into_c_string()).unwrap();
    let alias = context.clone();
    let client = Aeron::new(&context).unwrap();
    assert!(Aeron::new(&alias).is_err());
    client.start().unwrap();
}

/// C copies the error handler when it creates the client. It never calls one set later, and the
/// first must stay alive for as long as the client can call it
#[test]
fn a_client_keeps_the_error_handler_it_was_created_with() {
    fn count(context: &AeronContext) -> Arc<AtomicUsize> {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        context
            .set_error_handler(Some(move |_: i32, _: &str| {
                counter.fetch_add(1, Ordering::Relaxed);
            }))
            .unwrap();
        calls
    }
    let driver = driver();
    let context = AeronContext::new().unwrap();
    context.set_dir(&driver.dir().into_c_string()).unwrap();
    let first = count(&context);
    let client = Aeron::new(&context).unwrap();
    client.start().unwrap();
    let second = count(&context);
    // AddressSanitizer does not see a Rust callback that reads freed memory, so check the owner
    assert_eq!(Arc::strong_count(&first), 2, "the client still calls the first handler");
    driver.stop().unwrap();
    let deadline = Instant::now() + WAIT;
    while first.load(Ordering::Relaxed) == 0 {
        assert!(
            Instant::now() < deadline,
            "the client did not report the stopped driver"
        );
        std::thread::yield_now();
    }
    assert_eq!(second.load(Ordering::Relaxed), 0);
}

#[test]
fn failed_client_initialization_leaves_the_context_configurable() {
    let context = AeronContext::new().unwrap();
    let directory = std::env::temp_dir().join(format!("ergo-aeron-missing-{}", Aeron::nano_clock()));
    context.set_dir(&directory.to_string_lossy().into_c_string()).unwrap();
    context.set_driver_timeout_ms(1).unwrap();
    assert!(Aeron::new(&context).is_err());
    context.set_driver_timeout_ms(2).unwrap();
}

#[test]
fn borrowed_driver_context_cannot_retain_native_pointers() {
    let context = AeronDriverContext::new().unwrap();
    let context = context.as_ref();
    // SAFETY: the borrowed setter rejects this empty value before passing it to C.
    let tracker = unsafe { ergo_aeron::AeronDutyCycleTracker::new_zeroed_on_heap() };
    assert!(context.set_sender_duty_cycle_tracker(&tracker).is_err());
    // SAFETY: the borrowed setter rejects this empty value before passing it to C.
    let manager = unsafe { ergo_aeron::AeronPortManager::new_zeroed_on_heap() };
    assert!(context.set_sender_port_manager(&manager).is_err());
}

#[test]
fn a_shared_callback_can_be_called_by_several_native_conductors() {
    let driver = driver();
    let calls = Arc::new(AtomicUsize::new(0));
    let state = calls.clone();
    // Reuse the same mutable callback on two native conductor threads.
    let handler = SharedHandler::new_shared(move |_: &AeronCountersReaderRef, _: i64, _: i32| {
        state.fetch_add(1, Ordering::Relaxed);
    });
    let mut clients = Vec::new();
    for _ in 0..2 {
        let context = AeronContext::new().unwrap();
        context.set_dir(&driver.dir().into_c_string()).unwrap();
        context.set_on_available_counter(Some(handler.clone())).unwrap();
        let client = Aeron::new(&context).unwrap();
        client.start().unwrap();
        clients.push(client);
    }
    let counter = clients[0].add_counter(86, &[], "callback-safety", WAIT).unwrap();
    let deadline = Instant::now() + WAIT;
    while calls.load(Ordering::Relaxed) < 2 {
        assert!(
            Instant::now() < deadline,
            "both conductors did not deliver the callback"
        );
        std::thread::yield_now();
    }
    drop(counter);
    drop(clients);
}

#[test]
fn committed_claims_publish_payload_and_headers_to_another_thread() {
    const MESSAGES: u64 = 2000;
    let driver = driver();
    let client = connect(&driver);
    let (publication, subscription) = pair(&client, 8606);
    let deadline = Instant::now() + WAIT;
    let publisher = std::thread::spawn(move || {
        for sequence in 0..MESSAGES {
            loop {
                if let Ok(mut claim) = publication.try_claim(32) {
                    claim.data().fill(sequence as u8);
                    claim.data()[..8].copy_from_slice(&sequence.to_le_bytes());
                    claim.set_reserved_value(sequence as i64);
                    claim.commit();
                    break;
                }
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
        }
    });
    let mut received = 0;
    while received < MESSAGES {
        subscription
            .poll_fragments(
                |bytes, header| {
                    assert_eq!(u64::from_le_bytes(bytes[..8].try_into().unwrap()), received);
                    assert!(bytes[8..].iter().all(|&b| b == received as u8));
                    assert_eq!(header.reserved_value(), received as i64);
                    received += 1;
                },
                64,
            )
            .unwrap();
        assert!(Instant::now() < deadline);
    }
    publisher.join().unwrap();
}

#[test]
fn vectored_offers_handle_empty_parts_capacity_and_fragmentation() {
    let driver = driver();
    let client = connect(&driver);
    let (publication, subscription) = pair(&client, 8607);
    let exclusive = client.add_exclusive_publication(AERON_IPC_STREAM, 8607, WAIT).unwrap();
    let deadline = Instant::now() + WAIT;
    while !exclusive.is_connected() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let large = vec![9; publication.max_payload_length().unwrap() + 17];
    let cases: Vec<Vec<&[u8]>> = vec![
        vec![],
        vec![b""],
        vec![b"", b"a", b"", b"bc", b""],
        vec![b"a"; MAX_OFFER_PARTS],
        vec![b"", &large[..10], b"", &large[10..], b""],
    ];
    for (exclusive_lane, supplied) in [(false, false), (false, true), (true, false), (true, true)] {
        for parts in &cases {
            let expected = parts.concat();
            let received = std::rc::Rc::new(Cell::new(false));
            let callback_received = received.clone();
            let mut assembler = FragmentAssembler::new(move |bytes: &[u8], header: &AeronHeader| {
                assert_eq!(bytes, expected);
                assert_eq!(header.reserved_value(), if supplied { 77 } else { 0 });
                assert!(!callback_received.replace(true), "duplicate message");
            })
            .unwrap();
            loop {
                let result = match (exclusive_lane, supplied) {
                    (true, false) => exclusive.offer_parts(parts),
                    (true, true) => exclusive.offer_parts_with_supplier(parts, |_| 77),
                    (false, false) => publication.offer_parts(parts),
                    (false, true) => publication.offer_parts_with_supplier(parts, |_| 77),
                };
                match result {
                    Ok(_) => break,
                    Err(error) => assert!(error.is_retryable(), "{error}"),
                }
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            while !received.get() {
                assembler.poll(&subscription, 64).unwrap();
                assert!(Instant::now() < deadline);
            }
        }
    }
    let too_many = [b"".as_slice(); MAX_OFFER_PARTS + 1];
    assert!(matches!(
        publication.offer_parts(&too_many),
        Err(AeronOfferError::TooManyParts)
    ));
    assert!(matches!(
        exclusive.offer_parts_with_supplier(&too_many, |_| 0),
        Err(AeronOfferError::TooManyParts)
    ));
}

#[test]
fn owned_assembler_borrows_callback_state_and_recovers_after_a_fragmented_panic() {
    struct Capture<'a> {
        seen: &'a mut Vec<Vec<u8>>,
        calls: usize,
        panic_next: bool,
    }
    impl AeronFragmentHandlerCallback for Capture<'_> {
        fn handle_aeron_fragment_handler(&mut self, bytes: &[u8], header: &AeronHeader) {
            assert_eq!(header.stream_id(), 8608);
            self.calls += 1;
            if std::mem::take(&mut self.panic_next) {
                panic!("owned assembler recovery");
            }
            self.seen.push(bytes.to_vec());
        }
    }
    let driver = driver();
    let client = connect(&driver);
    let (publication, subscription) = pair(&client, 8608);
    let mut seen = Vec::new();
    let large = vec![7; publication.max_payload_length().unwrap() * 3 + 17];
    let deadline = Instant::now() + WAIT;
    {
        let mut assembler = FragmentAssembler::new(Capture {
            seen: &mut seen,
            calls: 0,
            panic_next: false,
        })
        .unwrap();
        for (index, bytes) in [b"small".as_slice(), large.as_slice(), large.as_slice()]
            .into_iter()
            .enumerate()
        {
            assembler.handler_mut().panic_next = index == 1;
            while publication.offer(bytes).is_err() {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            let mut panicked = false;
            while assembler.handler().calls <= index {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    assembler.poll(&subscription, 1).unwrap();
                }));
                if let Err(payload) = result {
                    assert_eq!(payload.downcast_ref::<&str>(), Some(&"owned assembler recovery"));
                    assert!(!panicked);
                    panicked = true;
                }
                assert!(Instant::now() < deadline);
            }
            assert_eq!(panicked, index == 1);
        }
        assert_eq!(assembler.handler().seen.len(), 2);
    }
    assert_eq!(seen, [b"small".to_vec(), large]);
}

#[test]
fn owned_assembler_drops_its_callback_once() {
    struct Counted(Arc<AtomicUsize>);
    impl AeronFragmentHandlerCallback for Counted {
        fn handle_aeron_fragment_handler(&mut self, _: &[u8], _: &AeronHeader) {}
    }
    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
    let drops = Arc::new(AtomicUsize::new(0));
    let assembler = FragmentAssembler::new(Counted(drops.clone())).unwrap();
    assert_eq!(drops.load(Ordering::Relaxed), 0);
    drop(assembler);
    assert_eq!(drops.load(Ordering::Relaxed), 1);
}

#[test]
fn controlled_owned_assembler_retries_a_fragmented_message_after_abort() {
    use bindings::aeron_controlled_fragment_handler_action_t::{AERON_ACTION_ABORT, AERON_ACTION_CONTINUE};

    struct Capture<'a> {
        seen: &'a mut Vec<Vec<u8>>,
        abort_next: bool,
    }
    impl AeronControlledFragmentHandlerCallback for Capture<'_> {
        fn handle_aeron_controlled_fragment_handler(
            &mut self,
            bytes: &[u8],
            _: &AeronHeader,
        ) -> bindings::aeron_controlled_fragment_handler_action_t {
            self.seen.push(bytes.to_vec());
            if std::mem::take(&mut self.abort_next) {
                AERON_ACTION_ABORT
            } else {
                AERON_ACTION_CONTINUE
            }
        }
    }

    let driver = driver();
    let client = connect(&driver);
    let (publication, subscription) = pair(&client, 8610);
    let large = vec![0x5a; publication.max_payload_length().unwrap() * 2 + 17];
    let deadline = Instant::now() + WAIT;
    while publication.offer(&large).is_err() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }

    let mut seen = Vec::new();
    {
        let mut assembler = ControlledFragmentAssembler::new(Capture {
            seen: &mut seen,
            abort_next: true,
        })
        .unwrap();
        assert!(!assembler.delete_session_buffer(publication.session_id()));
        while assembler.handler().seen.len() < 2 {
            assembler.poll(&subscription, 1).unwrap();
            assert!(
                Instant::now() < deadline,
                "controlled assembler did not retry the final fragment"
            );
        }
        assert!(!assembler.handler().abort_next);
    }
    assert_eq!(seen, [large.clone(), large]);
}

#[test]
fn controlled_owned_assembler_resumes_panic_and_retries() {
    struct Capture<'a> {
        seen: &'a mut Vec<Vec<u8>>,
        panic_next: bool,
    }
    impl AeronControlledFragmentHandlerCallback for Capture<'_> {
        fn handle_aeron_controlled_fragment_handler(
            &mut self,
            bytes: &[u8],
            _: &AeronHeader,
        ) -> bindings::aeron_controlled_fragment_handler_action_t {
            self.seen.push(bytes.to_vec());
            if std::mem::take(&mut self.panic_next) {
                panic!("controlled owned assembler panic");
            }
            bindings::aeron_controlled_fragment_handler_action_t::AERON_ACTION_CONTINUE
        }
    }

    let driver = driver();
    let client = connect(&driver);
    let (publication, subscription) = pair(&client, 8611);
    let large = vec![0x4b; publication.max_payload_length().unwrap() * 2 + 17];
    let deadline = Instant::now() + WAIT;
    while publication.offer(&large).is_err() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }

    let mut seen = Vec::new();
    {
        let mut assembler = ControlledFragmentAssembler::new(Capture {
            seen: &mut seen,
            panic_next: true,
        })
        .unwrap();
        let panic_payload = loop {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| assembler.poll(&subscription, 1))) {
                Ok(result) => {
                    result.unwrap();
                }
                Err(payload) => break payload,
            }
            assert!(Instant::now() < deadline, "fragmented message was not delivered");
        };
        assert_eq!(
            panic_payload.downcast_ref::<&str>(),
            Some(&"controlled owned assembler panic")
        );
        while assembler.handler().seen.len() < 2 {
            assembler.poll(&subscription, 1).unwrap();
            assert!(Instant::now() < deadline, "panicked message was not retried");
        }
    }
    assert_eq!(seen, [large.clone(), large]);
}

#[test]
fn controlled_owned_assembler_drops_its_callback_once() {
    struct Counted(Arc<AtomicUsize>);
    impl AeronControlledFragmentHandlerCallback for Counted {
        fn handle_aeron_controlled_fragment_handler(
            &mut self,
            _: &[u8],
            _: &AeronHeader,
        ) -> bindings::aeron_controlled_fragment_handler_action_t {
            bindings::aeron_controlled_fragment_handler_action_t::AERON_ACTION_CONTINUE
        }
    }
    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
    let drops = Arc::new(AtomicUsize::new(0));
    let assembler = ControlledFragmentAssembler::new(Counted(drops.clone())).unwrap();
    assert_eq!(drops.load(Ordering::Relaxed), 0);
    drop(assembler);
    assert_eq!(drops.load(Ordering::Relaxed), 1);
}

/// The raw claim exposes the claimed term buffer, `try_claim` maps its native sentinels to
/// errors, and the fragment header of a polled message points back to its image
#[test]
fn typed_claims_map_errors_and_write_through_the_claimed_buffer() {
    let driver = driver();
    let client = connect(&driver);
    let lonely = client.add_exclusive_publication(AERON_IPC_STREAM, 8701, WAIT).unwrap();
    let claim = AeronBufferClaim::default();
    assert!(matches!(lonely.try_claim(8), Err(AeronOfferError::NotConnected)));
    assert_eq!(lonely.try_claim_raw(8, &claim), -1);

    let (publication, subscription) = pair(&client, 8702);
    let mut claim = AeronBufferClaim::default();
    assert!(AeronOfferError::from_position(publication.try_claim_raw(4, &claim)).unwrap() > 0);
    // SAFETY: the claim succeeded, the publication is open and nothing else borrows the claim
    unsafe {
        assert_eq!(claim.data().len(), 4);
        claim.data().copy_from_slice(b"ping");
        claim.frame_header_mut().expect("claimed frame header").reserved_value = 77;
        claim.commit().unwrap();
    }

    let mut received = None;
    let deadline = Instant::now() + WAIT;
    while received.is_none() {
        assert!(Instant::now() < deadline, "claimed message did not arrive");
        subscription
            .poll_fragments(
                |buffer, header| {
                    assert!(header.image().is_some());
                    received = Some((buffer.to_vec(), header.reserved_value()));
                },
                10,
            )
            .unwrap();
    }
    assert_eq!(received, Some((b"ping".to_vec(), 77)));
}

#[test]
fn connect_times_out_without_a_driver() -> Result<(), Box<dyn std::error::Error>> {
    let directory = std::env::temp_dir().join(format!("ergo-aeron-no-driver-{}", Aeron::nano_clock()));
    let context = AeronContext::new()?;
    context.set_dir(&directory.to_string_lossy().into_c_string())?;
    context.set_driver_timeout(Duration::from_millis(50))?;
    let start = Instant::now();
    let error = Aeron::new(&context).err().ok_or("unexpected connection")?;
    // The 50 ms timeout is honoured: without it the wait is the 10 s default. A loaded host can
    // stall a thread for seconds, so the bound is half the default, not a multiple of 50 ms.
    let elapsed = start.elapsed();
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    let code = -bindings::AERON_CLIENT_ERROR_DRIVER_TIMEOUT;
    assert_eq!(Aeron::errcode(), code);
    // SAFETY: it only clears this thread's error.
    unsafe { bindings::aeron_err_clear() };
    let error = error.clone();
    std::thread::spawn(move || {
        assert_eq!(error.code, -1);
        assert_eq!(error.native_code(), Some(code));
        assert_eq!(error.kind(), AeronErrorType::ClientErrorDriverTimeout);
        assert!(error.to_string().contains("CnC file not created"));
        assert!(
            error
                .message()
                .is_some_and(|message| message.contains("ergo-aeron-no-driver"))
        );
    })
    .join()
    .map_err(|_| "native error did not survive the thread handoff")?;
    Ok(())
}

/// Does nothing in a normal run. `killed_driver_...` starts this test binary again with the
/// variable set, which turns this test into a driver process the other test can kill.
#[test]
fn driver_child_process() {
    if std::env::var_os("ERGO_AERON_TEST_DRIVER_PROCESS").is_some() {
        // Takes the directory from the AERON_DIR the parent set; ends only when the parent kills it.
        let _ = run_aeronmd([std::ffi::OsString::from("aeronmd")]);
    }
}

#[test]
fn killed_driver_leaves_a_live_process_and_a_readable_client_error() -> Result<(), Box<dyn std::error::Error>> {
    // The client reports the driver lost this long after the kill, and that wait is the behaviour
    // under test. The two registration checks below must finish inside it, so it leaves room for a
    // loaded host that stalls a thread for a second.
    const DRIVER_TIMEOUT: Duration = Duration::from_secs(5);
    struct Driver(std::process::Child, std::path::PathBuf);
    impl Drop for Driver {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
            let _ = std::fs::remove_dir_all(&self.1);
        }
    }

    let dir = std::env::temp_dir().join(format!(
        "ergo-aeron-kill-{}-{}",
        std::process::id(),
        Aeron::nano_clock()
    ));
    let mut driver = Driver(
        std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "driver_child_process", "--nocapture"])
            .env("ERGO_AERON_TEST_DRIVER_PROCESS", "1")
            .env("AERON_DIR", &dir)
            .stdout(std::process::Stdio::null())
            .spawn()?,
        dir,
    );
    let context = AeronContext::new()?;
    context.set_dir(&driver.1.to_string_lossy().into_c_string())?;
    context.set_driver_timeout(DRIVER_TIMEOUT)?;
    context.set_keepalive_interval(Duration::from_millis(50))?;
    // The driver is a whole test process that may still be starting when the 2 s driver timeout ends
    let deadline = Instant::now() + WAIT;
    let client = loop {
        match Aeron::new(&context) {
            Ok(client) => break client,
            Err(_) if Instant::now() < deadline => {}
            Err(error) => return Err(error.into()),
        }
    };
    client.start()?;
    drop(context);
    // Takes about 20 ms unloaded, but a child process on a loaded host can need over a second.
    let publication = client.add_publication(c"aeron:ipc", 100, WAIT)?;
    assert!(client.last_error().is_none());
    driver.0.kill()?;
    driver.0.wait()?;

    // The CnC mapping is still present but the driver cannot answer a registration.
    let budget = Duration::from_millis(40);
    let start = Instant::now();
    let error = client
        .add_publication(c"aeron:ipc", 101, budget)
        .err()
        .ok_or("unexpected registration")?;
    let elapsed = start.elapsed();
    assert_eq!(error.kind(), AeronErrorType::TimedOut);
    // The wait ends at the budget, not at the driver timeout. A loaded host can stall the thread
    // for most of a second, so the budget is a lower bound only.
    assert!(elapsed >= budget && elapsed < DRIVER_TIMEOUT, "{elapsed:?}");
    assert!(error.native_code().is_none());

    let mut idle = BackoffIdleStrategy::new();
    let start = Instant::now();
    loop {
        if let Some(error) = client.last_error()
            && error.kind() == AeronErrorType::ClientErrorDriverTimeout
        {
            // The conductor reports the timeout it enforces, so a client that ignored
            // `set_driver_timeout` and used Aeron's 10 s default would say so here.
            let enforced = format!("timeout={}ms", DRIVER_TIMEOUT.as_millis());
            assert!(
                error
                    .message()
                    .is_some_and(|message| message.contains("keepalive") && message.contains(&enforced)),
                "{error:?}"
            );
            assert_eq!(client.last_error(), Some(error));
            assert!(client.is_closed() && publication.is_closed());
            return Ok(());
        }
        assert!(start.elapsed() < WAIT, "{:?}", client.last_error());
        idle.idle(0);
    }
}

#[test]
fn addr_atomic_rejects_ids_outside_the_counters_buffer() {
    let driver = driver();
    let client = connect(&driver);
    let reader = client.counters_reader();
    for id in [-1, reader.max_counter_id() + 1] {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            reader.addr_atomic(id);
        }));
        assert!(result.is_err(), "counter id {id}");
    }
    reader.addr_atomic(reader.max_counter_id());
}
