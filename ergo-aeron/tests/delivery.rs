//! What a subscriber receives when something goes wrong in the middle of a stream: a stalled
//! consumer, a network cut, a lost path, a publisher that stops. Every test compares the numbers
//! that arrived with the numbers that were accepted, so a lost, repeated or reordered message fails it
use ergo_aeron::extensions::*;
use ergo_aeron::testing::{EmbeddedDriver, find_unused_udp_ports};
use ergo_aeron::*;
use std::collections::HashSet;
use std::ffi::CString;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

#[allow(dead_code)]
#[path = "../examples/extensions/packet_loss.rs"]
mod packet_loss;

const STREAM: i32 = 2001;
const TERM: i64 = 64 * 1024;
/// The log space of an 8-byte message: a 32-byte header, then padding to a multiple of 32
const FRAME: i64 = 64;

/// How long one test may take. Only a hang reaches this: every wait ends when its condition holds
fn hang_limit() -> Duration {
    let slower = if std::env::var_os("ERGO_AERON_VALGRIND").is_some() {
        10
    } else {
        1
    };
    Duration::from_secs(30) * slower
}

fn deadline() -> Instant {
    Instant::now() + hang_limit()
}

fn left(by: Instant) -> Duration {
    by.saturating_duration_since(Instant::now())
}

fn driver_with(configure: impl FnOnce(&AeronDriverContext) -> Result<(), AeronCError>) -> EmbeddedDriver {
    EmbeddedDriver::launch_with(|context| {
        // Each driver needs about 47 MiB, and Docker gives a container 64 MiB of /dev/shm
        let unique = context.get_dir_owned();
        let directory = std::env::temp_dir().join(unique.rsplit('/').next().unwrap());
        context.set_dir(&directory.to_string_lossy().into_c_string())?;
        // How often the driver checks its timeouts. The default is 1 s
        context.set_timer_interval(Duration::from_millis(10))?;
        configure(context)
    })
    .unwrap()
}

fn client_for(dir: &str) -> Aeron {
    let context = AeronContext::new().unwrap();
    context.set_dir(&dir.into_c_string()).unwrap();
    // Under Valgrind the driver needs over 10 s, the default, to answer a burst of requests
    context.set_driver_timeout(hang_limit()).unwrap();
    let client = Aeron::new(&context).unwrap();
    client.start().unwrap();
    client
}

/// Repeats `attempt` until it returns a value, and fails the test once `by` has passed
#[track_caller]
fn eventually<T>(by: Instant, mut attempt: impl FnMut() -> Option<T>) -> T {
    loop {
        if let Some(value) = attempt() {
            return value;
        }
        assert!(Instant::now() < by, "no result after {:?}", hang_limit());
        std::thread::park_timeout(Duration::from_micros(50));
    }
}

/// UDP channels on free ports, all different. A port from `bind` on port 0 would not stay free: the
/// system can give it to the next socket that asks, such as a driver's sender in another test
fn endpoints<const N: usize>() -> [String; N] {
    static START: AtomicU16 = AtomicU16::new(22_000);
    let start = START.fetch_add(N as u16, Ordering::Relaxed);
    find_unused_udp_ports::<N>(start)
        .unwrap()
        .map(|port| format!("aeron:udp?endpoint=127.0.0.1:{port}"))
}

/// The same term length over shared memory and over the network
fn ipc_and_udp(term_length: &str) -> [CString; 2] {
    let [udp] = endpoints();
    [
        format!("aeron:ipc?term-length={term_length}").into_c_string(),
        format!("{udp}|term-length={term_length}").into_c_string(),
    ]
}

fn add_publication(by: Instant, client: &Aeron, channel: &CString) -> AeronExclusivePublication {
    client.add_exclusive_publication(channel, STREAM, left(by)).unwrap()
}

/// The session ids that the image callbacks reported, in order
#[derive(Clone, Default)]
struct ImageEvents {
    available: Arc<Mutex<Vec<i32>>>,
    unavailable: Arc<Mutex<Vec<i32>>>,
}

impl ImageEvents {
    fn counts(&self) -> (usize, usize) {
        (
            self.available.lock().unwrap().len(),
            self.unavailable.lock().unwrap().len(),
        )
    }
}

fn watched_subscription(by: Instant, client: &Aeron, channel: &CString) -> (AeronSubscription, ImageEvents) {
    let events = ImageEvents::default();
    let record = |sessions: &Arc<Mutex<Vec<i32>>>| {
        let sessions = Arc::clone(sessions);
        SharedHandler::new_shared(move |_: &AeronSubscriptionLent<'_>, image: &AeronImageLent<'_>| {
            sessions.lock().unwrap().push(image.session_id().unwrap());
        })
    };
    let (available, unavailable) = (record(&events.available), record(&events.unavailable));
    let subscription = client
        .add_subscription_with_handlers(channel, STREAM, Some(&available), Some(&unavailable), left(by))
        .unwrap();
    (subscription, events)
}

/// Offers `number` once. `false` means it was refused and can be offered again
fn try_send(publication: &AeronExclusivePublication, number: u64) -> bool {
    match publication.offer(&number.to_le_bytes()) {
        Ok(_) => true,
        Err(refused) => {
            assert!(refused.is_retryable(), "{refused:?}");
            false
        }
    }
}

fn receive(subscription: &AeronSubscription, received: &mut Vec<u64>) {
    subscription
        .poll_fragments(
            |data, _| received.push(u64::from_le_bytes(data.try_into().unwrap())),
            256,
        )
        .unwrap();
}

/// Both ends of a stream of the numbers 0, 1, 2 and so on
struct Numbers {
    publication: AeronExclusivePublication,
    subscription: AeronSubscription,
    sent: u64,
    received: Vec<u64>,
}

impl Numbers {
    /// Sends the numbers before `end`, with at most `outstanding` of them unread, and polls until
    /// the last one arrives
    #[track_caller]
    fn exchange(&mut self, by: Instant, end: u64, outstanding: u64) {
        eventually(by, || {
            let read = self.received.last().map_or(0, |last| last + 1);
            while self.sent < end && self.sent < read + outstanding && try_send(&self.publication, self.sent) {
                self.sent += 1;
            }
            receive(&self.subscription, &mut self.received);
            (self.sent == end && self.received.last() == Some(&(end - 1))).then_some(())
        });
    }
}

/// `number`, then bytes that depend on all of it and on where they are
fn long_message(number: u64, length: usize) -> Vec<u8> {
    let bytes = number.to_le_bytes();
    (0..length)
        .map(|index| bytes[index % 8].wrapping_add((index / 8) as u8))
        .collect()
}

/// Drops everything the driver sends while the flag is set, data and status messages alike
struct Cut(Arc<AtomicBool>);

impl InterceptorStateFactory for Cut {
    type State = Arc<AtomicBool>;
    fn new(state: &Self::State, _: StrategyContext, _: TransportAffinity) -> Result<Self, AeronCError> {
        Ok(Self(Arc::clone(state)))
    }
}

impl OutgoingInterceptor for Cut {
    fn send<'a>(&mut self, next: OutgoingNext<'a>, packet: OutgoingPacket<'a>) -> SendResult<'a> {
        if self.0.load(Ordering::Acquire) {
            packet.drop_as_sent()
        } else {
            next.send(packet)
        }
    }
}

const REFUSALS: usize = 3;

/// Reports the first data batches as not sent, and counts the NAKs that the driver sends
struct Refuse(Arc<Refusals>);

#[derive(Default)]
struct Refusals {
    data: AtomicUsize,
    naks: AtomicUsize,
}

impl InterceptorStateFactory for Refuse {
    type State = Arc<Refusals>;
    fn new(state: &Self::State, _: StrategyContext, _: TransportAffinity) -> Result<Self, AeronCError> {
        Ok(Self(Arc::clone(state)))
    }
}

impl OutgoingInterceptor for Refuse {
    fn send<'a>(&mut self, next: OutgoingNext<'a>, packet: OutgoingPacket<'a>) -> SendResult<'a> {
        let header = packet.datagram(0).unwrap();
        // Frame type 1 is data and 2 is a NAK. A data frame of length 0 is a heartbeat
        match header[6] {
            1 if header[..4] != [0; 4] && self.0.data.load(Ordering::Relaxed) < REFUSALS => {
                self.0.data.fetch_add(1, Ordering::Relaxed);
                return packet.not_sent();
            }
            2 => {
                self.0.naks.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
        next.send(packet)
    }
}

/// Data reported as not sent stays in the publication, and the driver sends it again by itself.
/// The receiver never sees a gap, so it sends no NAK
#[test]
fn a_batch_that_is_not_sent_still_arrives() {
    let by = deadline();
    let refusals = Arc::new(Refusals::default());
    let driver = driver_with(|context| context.add_outgoing_interceptor_with_state::<Refuse>(Arc::clone(&refusals)));
    let client = client_for(driver.dir());
    let [udp] = endpoints();
    let channel = udp.into_c_string();
    let mut stream = Numbers {
        subscription: client.add_subscription(&channel, STREAM, left(by)).unwrap(),
        publication: add_publication(by, &client, &channel),
        sent: 0,
        received: Vec::new(),
    };
    eventually(by, || stream.publication.is_connected().then_some(()));
    stream.exchange(by, 1, 1);

    assert_eq!(refusals.data.load(Ordering::Relaxed), REFUSALS);
    assert_eq!(refusals.naks.load(Ordering::Relaxed), 0);
}

/// A cut longer than the image timeout loses messages, but the subscriber can tell exactly how
/// many bytes: the new image joins where the publisher is, and the old one kept its last position
#[test]
fn an_image_lost_in_a_network_cut_returns_and_the_hole_is_exact() {
    let by = deadline();
    let cut = Arc::new(AtomicBool::new(false));
    let driver = driver_with(|context| {
        // Far above the 200 ms between status messages, or a busy host would lose a healthy stream
        context.set_image_liveness_timeout(Duration::from_secs(2))?;
        context.set_publication_connection_timeout(Duration::from_secs(2))?;
        context.add_outgoing_interceptor_with_state::<Cut>(Arc::clone(&cut))
    });
    let client = client_for(driver.dir());
    let [udp] = endpoints();
    let channel = format!("{udp}|term-length=64k").into_c_string();
    let (subscription, events) = watched_subscription(by, &client, &channel);
    let mut stream = Numbers {
        publication: add_publication(by, &client, &channel),
        subscription,
        sent: 0,
        received: Vec::new(),
    };
    eventually(by, || {
        (stream.publication.is_connected() && events.counts() == (1, 0)).then_some(())
    });
    stream.exchange(by, 1_000, 100);
    let old_image = stream.subscription.image_at_index(0).unwrap();

    cut.store(true, Ordering::Release);
    let mut disconnected = false;
    eventually(by, || {
        match stream.publication.offer(&stream.sent.to_le_bytes()) {
            Ok(_) => stream.sent += 1,
            Err(AeronOfferError::NotConnected) => disconnected = true,
            Err(refused) => assert!(refused.is_retryable(), "{refused:?}"),
        }
        receive(&stream.subscription, &mut stream.received);
        (disconnected && events.counts() == (1, 1)).then_some(())
    });
    let accepted_by_the_cut = stream.sent;
    assert!(accepted_by_the_cut > 1_000);

    cut.store(false, Ordering::Release);
    let new_image = eventually(by, || {
        (events.counts().0 == 2 && stream.publication.is_connected())
            .then(|| stream.subscription.image_at_index(0))
            .flatten()
    });
    let end = accepted_by_the_cut + 1_000;
    stream.exchange(by, end, 100);

    assert_eq!(events.counts(), (2, 1));
    let session = stream.publication.session_id();
    assert_eq!(*events.available.lock().unwrap(), [session, session]);
    assert_eq!(*events.unavailable.lock().unwrap(), [session]);
    // The hole is one run of messages, all accepted during the cut
    let received = stream.received;
    let before = received
        .iter()
        .zip(0..)
        .take_while(|(number, next)| *number == next)
        .count() as u64;
    let after = received[before as usize];
    assert!(before >= 1_000 && before < after && after <= accepted_by_the_cut);
    assert!(received.into_iter().eq((0..before).chain(after..end)));
    let hole = new_image.join_position().unwrap() - old_image.position();
    assert_eq!(hole, (after - before) as i64 * FRAME);
}

const STALLED_COUNT: u64 = 10_000;

/// Offers until the stalled consumer stops it `window` bytes ahead, checks that it stays stopped,
/// tells `stalled`, and then sends the rest
fn send_through_a_stall<P>(
    by: Instant,
    publication: &P,
    offer: fn(&P, &[u8]) -> Result<i64, AeronOfferError>,
    position: fn(&P) -> i64,
    window: i64,
    stalled: &mpsc::Sender<()>,
) {
    let mut accepted = 0_u64;
    eventually(by, || {
        match offer(publication, &accepted.to_le_bytes()) {
            Ok(_) => accepted += 1,
            // On UDP this also happens for a moment whenever the driver falls behind
            Err(refused) => assert!(matches!(refused, AeronOfferError::BackPressured), "{refused:?}"),
        }
        (accepted as i64 * FRAME == window).then_some(())
    });
    for _ in 0..100 {
        // With no subscriber connected this would be `NotConnected`
        let refused = offer(publication, &accepted.to_le_bytes()).unwrap_err();
        assert!(matches!(refused, AeronOfferError::BackPressured), "{refused:?}");
        assert!(refused.is_retryable());
        assert_eq!(position(publication), window);
    }
    stalled.send(()).unwrap();
    eventually(by, || {
        while accepted < STALLED_COUNT {
            match offer(publication, &accepted.to_le_bytes()) {
                Ok(_) => accepted += 1,
                Err(refused) => {
                    assert!(refused.is_retryable(), "{refused:?}");
                    return None;
                }
            }
        }
        Some(())
    });
}

/// A consumer that stops polling makes the publisher wait. Nothing that was accepted is lost
#[test]
fn a_stalled_consumer_back_pressures_the_publisher_and_loses_nothing() {
    let by = deadline();
    let driver = driver_with(|_| Ok(()));
    let client = client_for(driver.dir());
    let [udp] = endpoints();
    let ipc = "aeron:ipc?term-length=64k|pub-wnd=32k".to_owned();
    let udp = format!("{udp}|term-length=64k|pub-wnd=32k|rcv-wnd=32k");
    // On IPC the publisher may run one window ahead of the subscriber. On UDP it may run one ahead
    // of the driver, which holds another one for the subscriber
    for (channel, window, exclusive) in [(&ipc, TERM / 2, true), (&udp, TERM, true), (&ipc, TERM / 2, false)] {
        let channel = channel.as_str().into_c_string();
        let subscription = client.add_subscription(&channel, STREAM, left(by)).unwrap();
        let (stalled, is_stalled) = mpsc::channel();
        let mut received = Vec::new();
        std::thread::scope(|scope| {
            let (dir, channel) = (driver.dir(), &channel);
            scope.spawn(move || {
                let client = client_for(dir);
                if exclusive {
                    let publication = add_publication(by, &client, channel);
                    eventually(by, || publication.is_connected().then_some(()));
                    let (offer, position) = (AeronExclusivePublication::offer, AeronExclusivePublication::position);
                    send_through_a_stall(by, &publication, offer, position, window, &stalled);
                } else {
                    let publication = client.add_publication(channel, STREAM, left(by)).unwrap();
                    eventually(by, || publication.is_connected().then_some(()));
                    let (offer, position) = (AeronPublication::offer, AeronPublication::position);
                    send_through_a_stall(by, &publication, offer, position, window, &stalled);
                }
            });
            // The publisher drops its end of the channel if it fails, which ends this wait
            is_stalled
                .recv_timeout(left(by))
                .expect("the publisher was not stalled");
            eventually(by, || {
                receive(&subscription, &mut received);
                (received.last() == Some(&(STALLED_COUNT - 1))).then_some(())
            });
        });
        assert!(received.into_iter().eq(0..STALLED_COUNT), "{channel:?}");
    }
}

/// A publisher that stops straight after its last offer still delivers it: the driver finishes the
/// stream for a client that has gone
#[test]
fn messages_accepted_before_close_are_delivered() {
    // 256,000 bytes: below the 512 KiB publisher window, above the 128 KiB UDP receiver window
    const COUNT: u64 = 4_000;
    let by = deadline();
    let driver = driver_with(|_| Ok(()));
    let client = client_for(driver.dir());
    for channel in ipc_and_udp("1m") {
        let (subscription, events) = watched_subscription(by, &client, &channel);
        let (send, start) = mpsc::channel();
        // Every wait in this thread ends by the deadline, so the join below does too
        let publisher = std::thread::spawn({
            let (dir, channel) = (driver.dir().to_owned(), channel.clone());
            move || {
                let client = client_for(&dir);
                let publication = add_publication(by, &client, &channel);
                eventually(by, || publication.is_connected().then_some(()));
                start.recv_timeout(left(by)).unwrap();
                let mut accepted = 0;
                eventually(by, || {
                    while accepted < COUNT && try_send(&publication, accepted) {
                        accepted += 1;
                    }
                    (accepted == COUNT).then_some(())
                });
                let last = publication.position();
                drop(publication);
                drop(client);
                last
            }
        });
        let image = eventually(by, || subscription.image_at_index(0));
        send.send(()).unwrap();
        let last = publisher.join().unwrap();

        let mut received = Vec::new();
        eventually(by, || {
            receive(&subscription, &mut received);
            (events.counts().1 > 0).then_some(())
        });
        assert!(received.into_iter().eq(0..COUNT), "{channel:?}");
        assert_eq!(events.counts(), (1, 1));
        assert!(image.is_end_of_stream());
        assert_eq!(image.position(), last);
        assert_eq!(last, COUNT as i64 * FRAME);
        assert_eq!(subscription.image_count().unwrap(), 0);
    }
}

/// One stream over two network paths, as with redundant A and B feeds. Either path can go and
/// come back while the other carries the stream
#[test]
fn a_redundant_path_can_fail_and_return_without_a_gap() {
    let by = deadline();
    let driver = driver_with(|_| Ok(()));
    let client = client_for(driver.dir());
    let (subscription, events) = watched_subscription(by, &client, &c"aeron:udp?control-mode=manual".to_owned());
    let mut stream = Numbers {
        publication: add_publication(
            by,
            &client,
            &c"aeron:udp?control-mode=manual|term-length=64k".to_owned(),
        ),
        subscription,
        sent: 0,
        received: Vec::new(),
    };
    let [path_a, path_b] = endpoints().map(|path: String| path.into_c_string());
    let add = |stream: &Numbers, path: &CString| {
        stream.subscription.add_destination(path, left(by)).unwrap();
        stream.publication.add_destination(path, left(by)).unwrap();
    };
    let remove = |stream: &Numbers, path: &CString| {
        stream.publication.remove_destination(path, left(by)).unwrap();
        stream.subscription.remove_destination(path, left(by)).unwrap();
    };
    add(&stream, &path_a);
    add(&stream, &path_b);
    let image = eventually(by, || stream.subscription.image_at_index(0));
    eventually(by, || stream.publication.is_connected().then_some(()));
    let live_paths = |expected: i32| {
        eventually(by, || {
            (image.active_transport_count().unwrap() == expected).then_some(())
        });
    };

    // Few messages in flight, so the sender never overruns the slower path
    stream.exchange(by, 1_000, 64);
    live_paths(2);
    remove(&stream, &path_a);
    live_paths(1);
    stream.exchange(by, 2_000, 64);
    add(&stream, &path_a);
    // The publisher's next heartbeat on A counts it again
    live_paths(2);
    remove(&stream, &path_b);
    live_paths(1);
    stream.exchange(by, 3_000, 64);

    assert!(stream.received.into_iter().eq(0..3_000));
    assert_eq!(events.counts(), (1, 0));
    assert_eq!(stream.subscription.image_count().unwrap(), 1);
}

/// A long-running stream rolls through its three term buffers for ever, and its term id wraps past
/// `i32::MAX`. A subscriber that joins on the way gets every message after its join position whole
#[test]
fn positions_hold_across_term_rollover_and_a_late_join() {
    const FIRST_TERM_ID: i32 = i32::MAX - 2;
    /// The log space of a 3,000-byte message, in three fragments
    const LONG: i64 = 3_104;
    const OUTSTANDING: i64 = 16 * 1024 - LONG;
    let by = deadline();
    let driver = driver_with(|_| Ok(()));
    let client = client_for(driver.dir());
    for channel in ipc_and_udp("64k") {
        let early = client.add_subscription(&channel, STREAM, left(by)).unwrap();
        let start = channel.to_str().unwrap().parse::<AeronUriStringBuilder>().unwrap();
        start.set_initial_position(0, FIRST_TERM_ID, TERM as i32).unwrap();
        let publication = add_publication(by, &client, &start.build().unwrap());
        assert_eq!(publication.get_constants().unwrap().initial_term_id(), FIRST_TERM_ID);
        let early_image = eventually(by, || early.image_at_index(0));
        eventually(by, || publication.is_connected().then_some(()));

        // ends[n] is the position that the offer of message n returned
        let mut ends: Vec<i64> = Vec::new();
        let length_of = |number: u64| if number.is_multiple_of(2) { 8 } else { 3_000 };
        let send = |ends: &mut Vec<i64>| {
            let number = ends.len() as u64;
            match publication.offer(&long_message(number, length_of(number))) {
                Ok(end) => ends.push(end),
                Err(refused) => assert!(refused.is_retryable(), "{refused:?}"),
            }
        };
        let read = |assembler: &mut AeronFragmentClosureAssembler,
                    subscription: &AeronSubscription,
                    received: &mut Vec<(u64, i64)>,
                    fragments: usize| {
            let handler = |data: &[u8], header: &AeronHeader<_>| {
                let number = u64::from_le_bytes(data[..8].try_into().unwrap());
                assert!(
                    data == long_message(number, length_of(number)),
                    "message {number} is damaged"
                );
                received.push((number, header.position()));
            };
            assembler.poll(subscription, handler, fragments).unwrap();
        };
        let mut early_assembler = AeronFragmentClosureAssembler::new().unwrap();
        let mut early_received = Vec::new();
        eventually(by, || {
            if publication.position() < early_image.position() + OUTSTANDING {
                send(&mut ends);
            }
            read(&mut early_assembler, &early, &mut early_received, 10);
            (publication.position() >= 50 * TERM).then_some(())
        });

        // Stop the early subscriber at the end of a message: a late one joins there or just before
        let before = ends.len();
        eventually(by, || {
            send(&mut ends);
            (ends.len() > before).then_some(())
        });
        let before = early_received.len();
        eventually(by, || {
            read(&mut early_assembler, &early, &mut early_received, 1);
            (early_received.len() > before).then_some(())
        });
        let late = client.add_subscription(&channel, STREAM, left(by)).unwrap();
        let late_image = eventually(by, || late.image_at_index(0));
        let mut late_assembler = AeronFragmentClosureAssembler::new().unwrap();
        let mut late_received = Vec::new();
        eventually(by, || {
            let slowest = early_image.position().min(late_image.position());
            if publication.position() < 100 * TERM && publication.position() < slowest + OUTSTANDING {
                send(&mut ends);
            }
            read(&mut early_assembler, &early, &mut early_received, 10);
            read(&mut late_assembler, &late, &mut late_received, 10);
            (publication.position() >= 100 * TERM && slowest >= *ends.last().unwrap()).then_some(())
        });

        let sent: Vec<(u64, i64)> = (0..).zip(ends).collect();
        assert!(early_received == sent, "{channel:?}");
        // The driver joins a subscriber where it last saw the others. That can be inside a message,
        // and the assembler then leaves out the rest of that one. Every later message arrives
        let joined = late_image.join_position().unwrap();
        assert!(joined >= 49 * TERM, "{joined}");
        let first = late_received[0].0 as usize;
        let joined_in = sent[first - 2].1 + 1..=sent[first - 1].1;
        assert!(
            joined_in.contains(&joined),
            "the late subscriber skipped a message: {joined}, {joined_in:?}"
        );
        assert!(late_received == sent[first..], "{channel:?}");
    }
}

/// `tether=false` marks a reader that must not hold the others back, such as a monitor. The
/// driver drops it when it stalls and lets it join again
#[test]
fn an_untethered_reader_that_stalls_is_dropped_and_rejoins() {
    let by = deadline();
    let driver = driver_with(|context| {
        context.set_untethered_window_limit_timeout(Duration::from_millis(100))?;
        context.set_untethered_linger_timeout_ns(100_000_000)?;
        // How long the monitor stays away. The trading reader must make progress in that time. It
        // needs about 0.1 s, and more on a busy host
        context.set_untethered_resting_timeout(Duration::from_secs(2))?;
        Ok(())
    });
    let client = client_for(driver.dir());
    let (monitor, events) = watched_subscription(by, &client, &c"aeron:ipc?tether=false".to_owned());
    let channel = c"aeron:ipc?term-length=64k".to_owned();
    let trading = client.add_subscription(&channel, STREAM, left(by)).unwrap();
    let publication = add_publication(by, &client, &channel);
    eventually(by, || {
        (publication.is_connected() && trading.is_connected() && events.counts() == (1, 0)).then_some(())
    });

    // Offers up to `limit` more messages and polls the trading reader. Returns how many messages
    // were sent and how many the trading reader has
    let (mut sent, mut traded) = (0_u64, 0_u64);
    let mut trade = |limit: u64| {
        let end = sent + limit;
        while sent < end && try_send(&publication, sent) {
            sent += 1;
        }
        trading
            .poll_fragments(
                |data, _| {
                    assert_eq!(data, traded.to_le_bytes());
                    traded += 1;
                },
                256,
            )
            .unwrap();
        (sent, traded)
    };
    let (_, traded_before) = eventually(by, || {
        let progress = trade(64);
        (events.counts().1 == 1).then_some(progress)
    });
    let two_terms = (2 * TERM / FRAME) as u64;
    eventually(by, || (trade(64).1 >= traded_before + two_terms).then_some(()));
    assert_eq!(
        events.counts(),
        (1, 1),
        "the trading reader waited for the monitor to come back"
    );

    // Nothing is sent until the monitor polls again, or a slow host could drop it a second time
    let joined = eventually(by, || {
        trade(0);
        (events.counts() == (2, 1))
            .then(|| monitor.image_at_index(0))
            .flatten()
            .map(|image| image.join_position().unwrap())
    });
    let mut monitored = Vec::new();
    eventually(by, || {
        trade(64);
        receive(&monitor, &mut monitored);
        (monitored.len() >= 100).then_some(())
    });
    // Both readers must get to the last message
    let sent = eventually(by, || {
        let (sent, traded) = trade(0);
        receive(&monitor, &mut monitored);
        (traded == sent && monitored.last() == Some(&(sent - 1))).then_some(sent)
    });
    assert_eq!(publication.position(), sent as i64 * FRAME);
    let first = (joined / FRAME) as u64;
    assert!(first >= traded_before + two_terms);
    assert!(monitored.into_iter().eq(first..sent));
    assert_eq!(events.counts(), (2, 1));
}

/// A gateway opens all its streams at start-up without waiting for each one
#[test]
fn a_burst_of_registrations_all_complete() {
    const STREAMS: i32 = 600;
    let by = deadline();
    let driver = driver_with(|_| Ok(()));
    let client = client_for(driver.dir());
    let channel = c"aeron:ipc?term-length=64k";
    let mut refusals = 0;
    let mut subscriptions = Vec::new();
    let mut publications = Vec::new();
    for stream in 0..STREAMS {
        subscriptions.push(submit(by, &mut refusals, || {
            client.async_add_subscription(channel, stream)
        }));
    }
    for stream in 0..STREAMS {
        publications.push(submit(by, &mut refusals, || {
            client.async_add_publication(channel, stream)
        }));
    }
    println!("the client command queue was full {refusals} times");

    let mut registration_ids = HashSet::new();
    let mut streams = Vec::new();
    for (stream, (pending_subscription, pending_publication)) in (0_i32..).zip(subscriptions.iter().zip(&publications))
    {
        let ids = (
            pending_subscription.get_registration_id(),
            pending_publication.get_registration_id(),
        );
        let subscription = eventually(by, || pending_subscription.poll().unwrap());
        let publication = eventually(by, || pending_publication.poll().unwrap());
        assert_eq!(
            (subscription.stream_id().unwrap(), publication.stream_id()),
            (stream, stream)
        );
        assert_eq!(
            (
                subscription.registration_id().unwrap(),
                publication.registration_id().unwrap()
            ),
            ids
        );
        registration_ids.extend([ids.0, ids.1]);
        streams.push((stream, subscription, publication));
    }
    assert_eq!(registration_ids.len(), 2 * STREAMS as usize);

    for (stream, _, publication) in &streams {
        eventually(by, || match publication.offer(&stream.to_le_bytes()) {
            Ok(_) => Some(()),
            Err(refused) => {
                assert!(refused.is_retryable(), "{refused:?}");
                None
            }
        });
    }
    for (stream, subscription, publication) in &streams {
        let mut received = Vec::new();
        eventually(by, || {
            subscription
                .poll_fragments(
                    |data, header| {
                        let number = i32::from_le_bytes(data.try_into().unwrap());
                        received.push((number, header.stream_id(), header.session_id()));
                    },
                    10,
                )
                .unwrap();
            (!received.is_empty()).then_some(())
        });
        let session = publication.session_id();
        assert_eq!(received, [(*stream, *stream, session)]);
    }
    client.check_open().unwrap();
}

/// Submits a request, and again for as long as the client's command queue is full. The conductor
/// thread empties the queue
fn submit<T>(by: Instant, refusals: &mut usize, mut request: impl FnMut() -> Result<T, AeronCError>) -> T {
    eventually(by, || match request() {
        Ok(pending) => Some(pending),
        Err(refused) => {
            assert_eq!(refused.kind(), AeronErrorType::ClientErrorBufferFull, "{refused:?}");
            assert!(refused.is_retryable());
            *refusals += 1;
            None
        }
    })
}

/// With `reliable=false` the driver skips lost packets instead of asking for them again. A message
/// that lost a fragment never reaches the handler
#[test]
fn lost_fragments_never_corrupt_a_message() {
    const COUNT: u64 = 1_000;
    const LENGTH: usize = 5_000;
    let by = deadline();
    let driver = driver_with(|context| {
        // One fragment per datagram and one datagram per batch, so each loss is one fragment
        context.set_mtu_length(1_408)?;
        context.set_sender_io_vector_capacity(1)?;
        context.set_network_publication_max_messages_per_send(1)?;
        packet_loss::configure(context)
    });
    let client = client_for(driver.dir());
    let [udp] = endpoints();
    let subscription = client
        .add_subscription(&format!("{udp}|reliable=false").into_c_string(), STREAM, left(by))
        .unwrap();
    let publication = add_publication(by, &client, &format!("{udp}|term-length=64k").into_c_string());
    let image = eventually(by, || subscription.image_at_index(0));
    eventually(by, || publication.is_connected().then_some(()));

    // The positions of the last four offers: the next one waits until the first of them is read
    let mut in_flight = [0; 4];
    let mut sent = 0;
    let mut received = Vec::new();
    let mut assembler = AeronFragmentClosureAssembler::new().unwrap();
    eventually(by, || {
        if sent < COUNT && image.position() >= in_flight[0] {
            match publication.offer(&long_message(sent, LENGTH)) {
                Ok(position) => {
                    in_flight = [in_flight[1], in_flight[2], in_flight[3], position];
                    sent += 1;
                }
                Err(refused) => assert!(refused.is_retryable(), "{refused:?}"),
            }
        }
        let whole = |data: &[u8], _: &AeronHeader<_>| {
            let number = u64::from_le_bytes(data[..8].try_into().unwrap());
            assert!(number < sent, "message {number} was never sent");
            assert!(data == long_message(number, LENGTH), "message {number} is damaged");
            received.push(number);
        };
        assembler.poll(&subscription, whole, 10).unwrap();
        (sent == COUNT && image.position() >= in_flight[3]).then_some(())
    });

    println!("{} of {COUNT} messages arrived", received.len());
    assert!(received.windows(2).all(|pair| pair[0] < pair[1]));
    assert!((100..COUNT as usize).contains(&received.len()), "{}", received.len());
    let retransmits = client
        .counters_reader()
        .system_counter_value(AeronSystemCounterType::RetransmitsSent)
        .unwrap();
    assert_eq!(retransmits, 0);
    let mut losses = 0;
    AeronCnc::open(&driver.dir().into_c_string())
        .unwrap()
        .loss_reporter_read_fn(|observations, _, _, _, _, stream, _, _| {
            assert_eq!(stream, STREAM);
            losses += observations;
        })
        .unwrap();
    assert!(losses > 0);
}
