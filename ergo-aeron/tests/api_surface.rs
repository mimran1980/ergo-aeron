//! The everyday client API as an application uses it: claims, reserved values, registration,
//! polling and URIs. Each test starts its own embedded driver.
use ergo_aeron::testing::EmbeddedDriver;
use ergo_aeron::*;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(5);

fn driver() -> EmbeddedDriver {
    EmbeddedDriver::launch().unwrap()
}

/// Waits until `ready`, failing the test after [`TIMEOUT`]
fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !ready() {
        assert!(Instant::now() < deadline, "{what} before the deadline");
        std::thread::yield_now();
    }
}

/// A connected IPC publication and subscription on `stream`, with room to offer: the driver
/// raises the publication limit after the image connects, so a loaded host can report
/// connected while an offer would still be back-pressured.
fn pair(client: &Aeron, stream: i32) -> (AeronPublication, AeronSubscription) {
    let publication = client.add_publication(AERON_IPC_STREAM, stream, TIMEOUT).unwrap();
    let subscription = client.add_subscription(AERON_IPC_STREAM, stream, TIMEOUT).unwrap();
    wait_for("no publication window", || {
        publication.is_connected() && publication.position_limit() > publication.position()
    });
    (publication, subscription)
}

/// The `(payload, reserved value)` of every message that arrives before the deadline
fn drain(subscription: &AeronSubscription, expected: usize) -> Vec<(Vec<u8>, i64)> {
    let mut received = Vec::new();
    let deadline = Instant::now() + TIMEOUT;
    while received.len() < expected {
        assert!(Instant::now() < deadline, "received {} of {expected}", received.len());
        subscription
            .poll_fragments(
                |payload, header| received.push((payload.to_vec(), header.reserved_value())),
                10,
            )
            .unwrap();
    }
    received
}

#[test]
fn offer_with_supplier_stamps_each_frame_from_a_borrowed_closure() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let (publication, subscription) = pair(&client, 9001);

    let mut calls = 0;
    // The closure borrows `calls` from this stack frame: no handler allocation
    publication
        .offer_with_supplier(b"supplied", |frame| {
            calls += 1;
            assert_eq!(frame.len(), b"supplied".len() + bindings::AERON_DATA_HEADER_LENGTH);
            41
        })
        .unwrap();
    publication.offer_reserved(b"constant", 42).unwrap();
    assert_eq!(calls, 1);

    assert_eq!(
        drain(&subscription, 2),
        [(b"supplied".to_vec(), 41), (b"constant".to_vec(), 42)]
    );
}

#[test]
fn exclusive_offer_with_supplier_stamps_each_frame() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let publication = client
        .add_exclusive_publication(AERON_IPC_STREAM, 9002, TIMEOUT)
        .unwrap();
    let subscription = client.add_subscription(AERON_IPC_STREAM, 9002, TIMEOUT).unwrap();
    wait_for("no publication window", || {
        publication.is_connected() && publication.position_limit() > publication.position()
    });
    publication.offer_with_supplier(b"supplied", |_| 7).unwrap();
    publication.offer_reserved(b"constant", 8).unwrap();
    assert_eq!(
        drain(&subscription, 2),
        [(b"supplied".to_vec(), 7), (b"constant".to_vec(), 8)]
    );
}

#[test]
fn vector_offers_publish_with_and_without_a_supplier() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let (publication, subscription) = pair(&client, 9005);
    let exclusive = client
        .add_exclusive_publication(AERON_IPC_STREAM, 9006, TIMEOUT)
        .unwrap();
    let exclusive_subscription = client.add_subscription(AERON_IPC_STREAM, 9006, TIMEOUT).unwrap();
    wait_for("no publication window", || {
        exclusive.is_connected() && exclusive.position_limit() > exclusive.position()
    });

    let mut bytes = *b"vector";
    // More entries than `offer_parts` takes, wrapped as the docs say
    let mut entries = vec![
        bindings::aeron_iovec_t {
            iov_base: bytes.as_mut_ptr(),
            iov_len: 2,
        };
        MAX_OFFER_PARTS + 1
    ];
    // SAFETY: `bytes` outlives the records. `vector` is the one entry its offers count, and `many`
    // is the first of the entries that its offers count
    unsafe {
        let vector = AeronIovec::new(&mut bytes).unwrap();
        let many = AeronIovec::from_ptr(entries.as_mut_ptr());
        publication.offerv(&vector, 1).unwrap();
        publication.offerv_fn(&vector, 1, |_| 7).unwrap();
        exclusive.offerv(&vector, 1).unwrap();
        exclusive.offerv_fn(&vector, 1, |_| 8).unwrap();
        publication.offerv(&many, entries.len()).unwrap();
        exclusive.offerv_fn(&many, entries.len(), |_| 9).unwrap();
    }
    let gathered = b"ve".repeat(MAX_OFFER_PARTS + 1);
    assert_eq!(
        drain(&subscription, 3),
        [(b"vector".to_vec(), 0), (b"vector".to_vec(), 7), (gathered.clone(), 0)]
    );
    assert_eq!(
        drain(&exclusive_subscription, 3),
        [(b"vector".to_vec(), 0), (b"vector".to_vec(), 8), (gathered, 9)]
    );
}

#[test]
fn a_panicking_supplier_reaches_the_caller_and_leaves_the_publication_usable() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let (publication, subscription) = pair(&client, 9003);

    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = publication.offer_with_supplier(b"boom", |_| panic!("supplier failed"));
    }));
    assert!(panic.is_err(), "the closure's panic must reach the caller");

    publication.offer_reserved(b"after", 9).unwrap();
    // The frame that panicked was still written, with a zero reserved value
    let received = drain(&subscription, 2);
    assert_eq!(received.last(), Some(&(b"after".to_vec(), 9)));
}

/// A message of `payload` bytes made of a repeating pattern, so reassembly errors show
fn pattern(payload: usize) -> Vec<u8> {
    (0..payload).map(|index| (index % 251) as u8).collect()
}

#[test]
fn an_assembler_delivers_whole_messages_and_poll_fragments_sees_raw_fragments() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let (publication, whole_subscription) = pair(&client, 9401);
    let raw_subscription = client.add_subscription(AERON_IPC_STREAM, 9401, TIMEOUT).unwrap();
    let large = pattern(publication.max_payload_length().unwrap() * 2 + 5);
    publication.offer(b"tiny").unwrap();
    publication.offer(&large).unwrap();

    // Complete messages: one fragment for the first, three for the second
    let mut assembler = AeronFragmentClosureAssembler::new().unwrap();
    let mut delivered: Vec<Vec<u8>> = Vec::new();
    let mut fragments = 0;
    let deadline = Instant::now() + TIMEOUT;
    while delivered.len() < 2 {
        assert!(Instant::now() < deadline, "got {} of 2 messages", delivered.len());
        fragments += assembler
            .poll(&whole_subscription, |message, _| delivered.push(message.to_vec()), 10)
            .unwrap();
    }
    assert_eq!(fragments, 4);
    assert_eq!(delivered, [b"tiny".to_vec(), large.clone()]);

    // The same stream read raw: every fragment, none reassembled
    let mut raw = Vec::new();
    let deadline = Instant::now() + TIMEOUT;
    while raw.len() < 4 {
        assert!(Instant::now() < deadline, "got {} of 4 fragments", raw.len());
        raw_subscription
            .poll_fragments(|fragment, _| raw.push(fragment.len()), 10)
            .unwrap();
    }
    assert_eq!(raw.iter().sum::<usize>(), 4 + large.len());
    assert!(
        raw.iter()
            .all(|&length| length <= publication.max_payload_length().unwrap())
    );
}

#[test]
fn add_subscription_takes_no_handlers_and_with_handlers_reports_images() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let publication = client.add_publication(AERON_IPC_STREAM, 9301, TIMEOUT).unwrap();

    let plain = client.add_subscription(AERON_IPC_STREAM, 9301, TIMEOUT).unwrap();

    let (sender, receiver) = std::sync::mpsc::channel();
    let on_available = SharedHandler::new_shared(move |_: &AeronSubscriptionLent<'_>, image: &AeronImageLent<'_>| {
        let _ = sender.send(image.session_id().unwrap());
    });
    let observed = client
        .add_subscription_with_handlers(AERON_IPC_STREAM, 9301, Some(&on_available), Handlers::NONE, TIMEOUT)
        .unwrap();

    let session = receiver.recv_timeout(TIMEOUT).expect("image available callback");
    assert_eq!(session, publication.session_id());
    assert!(plain.is_connected() || observed.is_connected());
}

#[test]
fn try_claim_is_the_owned_guard_and_commit_cannot_fail() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let (publication, subscription) = pair(&client, 9201);

    let mut claim = publication.try_claim(5).unwrap();
    claim.data().copy_from_slice(b"claim");
    claim.set_reserved_value(11);
    let position: i64 = claim.commit();
    assert!(position > 0);

    // abort takes the claim and returns nothing
    publication.try_claim(4).unwrap().abort();

    assert_eq!(drain(&subscription, 1), [(b"claim".to_vec(), 11)]);
}

#[test]
fn try_claim_with_commits_on_ok_and_aborts_on_error_or_unwind() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let (publication, subscription) = pair(&client, 9202);

    let first = publication
        .try_claim_with(5, |buffer| {
            buffer.copy_from_slice(b"first");
            Ok::<(), &str>(())
        })
        .unwrap();
    assert!(first > 0);

    // The closure's own error comes back as Encode, and its claim is aborted
    let failed = publication.try_claim_with(6, |buffer| {
        buffer.copy_from_slice(b"failed");
        Err("encoder failed")
    });
    assert_eq!(failed, Err(AeronClaimError::Encode("encoder failed")));

    // An unwind aborts the claim too
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = publication.try_claim_with(6, |_| -> Result<(), &str> { panic!("encoder panicked") });
    }));
    assert!(unwound.is_err());

    publication
        .try_claim_with(4, |buffer| {
            buffer.copy_from_slice(b"last");
            Ok::<(), &str>(())
        })
        .unwrap();

    // Subscribers never see the aborted claims
    let payloads: Vec<_> = drain(&subscription, 2)
        .into_iter()
        .map(|(payload, _)| payload)
        .collect();
    assert_eq!(payloads, [b"first".to_vec(), b"last".to_vec()]);
}

#[test]
fn try_claim_with_tells_a_refused_claim_from_an_encoder_error() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    // No subscriber: the claim is refused and the closure never runs
    let publication = client
        .add_exclusive_publication(AERON_IPC_STREAM, 9203, TIMEOUT)
        .unwrap();
    let mut ran = false;
    let refused = publication.try_claim_with(8, |_| {
        ran = true;
        Ok::<(), &str>(())
    });
    assert_eq!(
        refused,
        Err(AeronClaimError::Publication(AeronOfferError::NotConnected))
    );
    assert!(!ran);
    assert!(matches!(publication.try_claim(8), Err(AeronOfferError::NotConnected)));
    // Too long for any frame: also a publication error, not an encoder one
    assert!(matches!(
        publication.try_claim_with(usize::MAX, |_| Ok::<(), &str>(())),
        Err(AeronClaimError::Publication(_))
    ));
}

#[test]
fn uri_build_sizes_itself_and_registers_without_conversion() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();

    // Longer than the 256 and 1024 bytes the old `build(max)` examples guessed
    let alias = "a".repeat(1500);
    let builder = AeronUriStringBuilder::ipc().unwrap();
    builder.put_str(c"alias", &alias).unwrap();
    let channel = builder.build().unwrap();
    assert_eq!(channel.to_str().unwrap(), format!("aeron:ipc?alias={alias}"));

    // The CString goes straight into a registration
    let publication = client.add_publication(&channel, 9101, TIMEOUT).unwrap();
    assert!(publication.is_connected() || !publication.is_closed());

    // The reusable form keeps its allocation once it is big enough
    let mut text = String::new();
    builder.build_into(&mut text).unwrap();
    assert_eq!(text, channel.to_str().unwrap());
    let capacity = text.capacity();
    builder.build_into(&mut text).unwrap();
    assert_eq!((text.as_str(), text.capacity()), (channel.to_str().unwrap(), capacity));

    let closed = AeronUriStringBuilder::default();
    assert!(closed.build().is_err(), "a builder with no media has no URI");
}

#[test]
fn resolved_endpoint_is_none_until_the_socket_is_bound() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();

    let ipc = client.add_subscription(AERON_IPC_STREAM, 9102, TIMEOUT).unwrap();
    assert_eq!(ipc.resolved_endpoint_owned().unwrap(), None);

    let udp = client
        .add_subscription(c"aeron:udp?endpoint=127.0.0.1:0", 9103, TIMEOUT)
        .unwrap();
    let mut endpoint = None;
    wait_for("the endpoint did not resolve", || {
        endpoint = udp.resolved_endpoint_owned().unwrap();
        endpoint.is_some()
    });
    let address: std::net::SocketAddr = endpoint.unwrap().parse().unwrap();
    assert_eq!(address.ip(), std::net::Ipv4Addr::LOCALHOST);
    assert_ne!(address.port(), 0);
}

/// The local addresses of a channel, once the driver has bound `count` sockets
fn bound(
    count: usize,
    addresses: impl Fn() -> Result<Vec<std::net::SocketAddr>, AeronCError>,
) -> Vec<std::net::SocketAddr> {
    let mut found = Vec::new();
    wait_for("not every socket is bound", || {
        found = addresses().unwrap();
        found.len() >= count
    });
    assert_eq!(found.len(), count);
    for address in &found {
        assert_eq!(address.ip(), std::net::Ipv4Addr::LOCALHOST);
        assert_ne!(address.port(), 0);
    }
    found
}

#[test]
fn local_addresses_lists_every_destination_of_a_subscription() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();

    let subscription = client
        .add_subscription(c"aeron:udp?control-mode=manual", 9104, TIMEOUT)
        .unwrap();
    for _ in 0..2 {
        subscription
            .add_destination(c"aeron:udp?endpoint=127.0.0.1:0", TIMEOUT)
            .unwrap();
    }

    let found = bound(2, || subscription.local_addresses());
    assert_ne!(found[0].port(), found[1].port());
    // A monitor finds the same addresses from the channel status counter
    let status = subscription.channel_status_indicator_id().unwrap();
    assert_eq!(bound(2, || client.counters_reader().local_addresses(status)), found);
}

#[test]
fn local_addresses_gives_the_port_a_publication_was_bound_to() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let channel = c"aeron:udp?control-mode=manual|control=127.0.0.1:0";

    let publication = client.add_publication(channel, 9105, TIMEOUT).unwrap();
    bound(1, || publication.local_addresses());
    let exclusive = client.add_exclusive_publication(channel, 9106, TIMEOUT).unwrap();
    bound(1, || exclusive.local_addresses());

    // IPC binds no socket, and no channel has an unused counter id
    let ipc = client.add_publication(AERON_IPC_STREAM, 9107, TIMEOUT).unwrap();
    assert!(ipc.local_addresses().unwrap().is_empty());
    for unused in [-1, i32::MAX] {
        assert!(client.counters_reader().local_addresses(unused).unwrap().is_empty());
    }
}

/// A call that would send a request sends nothing with no time left, so the change never happens
#[test]
fn a_zero_timeout_sends_no_request() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let subscription = client
        .add_subscription(c"aeron:udp?control-mode=manual", 9110, TIMEOUT)
        .unwrap();
    let channel = c"aeron:udp?endpoint=127.0.0.1:0";

    let refused = subscription.add_destination(channel, Duration::ZERO).unwrap_err();
    assert_eq!(refused.kind(), AeronErrorType::TimedOut);
    // The driver takes requests in order, so a sent one would be there when this returns
    subscription.add_destination(channel, TIMEOUT).unwrap();
    bound(1, || subscription.local_addresses());
}

#[test]
fn a_zero_timeout_still_polls_once() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();

    let pending = client.async_add_publication(AERON_IPC_STREAM, 9108).unwrap();
    // The driver answers in order, so `pending` is complete when this one is
    client.add_publication(AERON_IPC_STREAM, 9109, TIMEOUT).unwrap();
    let publication = pending.poll_blocking(Duration::ZERO).unwrap();
    assert_eq!(publication.stream_id(), 9108);
}

/// The names that three or more examples use come with the prelude. Two kinds do not: those of `testing`,
/// and `SessionId`, which a program's own messages can have too
#[cfg(all(feature = "archive", feature = "media-driver"))]
mod prelude_only {
    use ergo_aeron::prelude::*;

    #[test]
    fn has_the_names_that_examples_use() {
        fn named<T: ?Sized>() {}
        let port = 40123;
        let channel = cformat!("aeron:udp?endpoint=localhost:{port}");
        assert_eq!(channel.as_c_str(), c"aeron:udp?endpoint=localhost:40123");
        named::<ControlMode>();
        named::<SourceLocation>();
        named::<AeronFragmentClosureAssembler>();
        named::<AeronUriStringBuilder>();
        named::<AeronImageLent<'static>>();
        named::<AeronSubscriptionLent<'static>>();
        named::<SharedHandler<()>>();
        named::<AeronDriverContext>();
        named::<AutoStop>();
        named::<RecordingPos>();
        named::<RecordingProgress>();
        named::<RecordingState>();
        named::<StartPosition>();
        named::<&dyn PersistentSubscriptionListener>();
    }
}

/// With a handler, nothing else tells a program of a late error. Most programs do not log below `warn`
#[test]
fn a_logged_error_shows_at_the_error_level() {
    struct Seen(std::sync::Mutex<Vec<String>>);
    impl log::Log for Seen {
        fn enabled(&self, _: &log::Metadata<'_>) -> bool {
            true
        }
        fn log(&self, record: &log::Record<'_>) {
            self.0.lock().unwrap().push(record.args().to_string());
        }
        fn flush(&self) {}
    }
    static SEEN: Seen = Seen(std::sync::Mutex::new(Vec::new()));
    log::set_logger(&SEEN).unwrap();
    log::set_max_level(log::LevelFilter::Error);

    AeronErrorHandlerLogger.handle_aeron_error_handler(-209, "cannot extend recording 7");
    let seen = SEEN.0.lock().unwrap();
    let shown = |line: &String| line.contains("-209") && line.contains("cannot extend recording 7");
    assert!(seen.iter().any(shown), "{seen:?}");
}

#[test]
fn resolved_channel_grows_past_its_first_buffer() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();

    // A wildcard port and a URI longer than the 256 bytes the first try holds
    let alias = "b".repeat(600);
    let channel = format!("aeron:udp?endpoint=127.0.0.1:0|alias={alias}");
    let udp = client
        .add_subscription(&channel.into_c_string(), 9104, TIMEOUT)
        .unwrap();
    let mut resolved = None;
    wait_for("the port did not resolve", || {
        resolved = udp.resolved_channel_owned().unwrap();
        resolved.is_some()
    });
    let resolved = resolved.unwrap();
    assert!(resolved.len() > 600, "cut at {} bytes", resolved.len());
    assert!(resolved.ends_with(&alias), "{resolved}");
    assert!(
        !resolved.contains("127.0.0.1:0|"),
        "the wildcard port is still there: {resolved}"
    );

    // A channel with no wildcard comes back unchanged, however long
    let fixed = format!("aeron:udp?endpoint=127.0.0.1:40461|alias={alias}");
    let subscription = client
        .add_subscription(&fixed.clone().into_c_string(), 9105, TIMEOUT)
        .unwrap();
    assert!(matches!(
        subscription.with_resolved_channel(|channel| channel == fixed),
        Ok(Some(true))
    ));
    assert_eq!(subscription.resolved_channel_owned().unwrap(), Some(fixed));

    // So does a spy, which Aeron's URI parser does not accept
    let spy = "aeron-spy:aeron:udp?endpoint=127.0.0.1:40462".to_string();
    let subscription = client
        .add_subscription(&spy.clone().into_c_string(), 9106, TIMEOUT)
        .unwrap();
    assert_eq!(subscription.resolved_channel_owned().unwrap(), Some(spy));
}
