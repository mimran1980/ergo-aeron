//! Fragments for the book. The tests at the end run the ones that a reader copies.

#![deny(unsafe_code)]

use ergo_aeron::*;
use std::ffi::{CStr, CString};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

// ANCHOR: closure_assembler
/// Receives `expected` whole messages and returns their bytes. Pass the same assembler each time: it can
/// hold the first half of a message.
fn receive(
    subscription: &AeronSubscription,
    assembler: &mut AeronFragmentClosureAssembler,
    expected: usize,
    timeout: Duration,
) -> Result<usize, Box<dyn std::error::Error>> {
    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    let (mut messages, mut bytes) = (0, 0);
    while messages < expected {
        // A fragment completes one message at most, so this never takes too many
        let limit = (expected - messages).min(64);
        let on_message = |message: &[u8], _: &AeronHeader| {
            messages += 1;
            bytes += message.len();
        };
        let fragments = assembler.poll(subscription, on_message, limit)?;
        if fragments == 0 && start.elapsed() > timeout {
            return Err(format!("only {messages} of {expected} messages arrived").into());
        }
        idle.idle(fragments);
    }
    Ok(bytes)
}
// ANCHOR_END: closure_assembler

// ANCHOR: offer_raw
fn send_raw(
    publication: &AeronPublication,
    message: &[u8],
    idle: &mut BusySpinIdleStrategy,
) -> Result<i64, AeronOfferError> {
    loop {
        match publication.offer_raw(message) {
            position if position >= 0 => return Ok(position),
            bindings::AERON_PUBLICATION_BACK_PRESSURED | bindings::AERON_PUBLICATION_ADMIN_ACTION => idle.idle(0),
            code => return AeronOfferError::from_position(code),
        }
    }
}
// ANCHOR_END: offer_raw

#[test]
fn send_raw_returns_the_position_or_the_refusal() -> TestResult {
    let (_driver, client) = driver_and_client()?;
    let mut idle = BusySpinIdleStrategy::new();
    let nobody = client.add_publication(c"aeron:ipc", 1, TIMEOUT)?;
    assert_eq!(send_raw(&nobody, b"x", &mut idle), Err(AeronOfferError::NotConnected));

    let _subscription = client.add_subscription(c"aeron:ipc", 2, TIMEOUT)?;
    let publication = client.add_publication(c"aeron:ipc", 2, TIMEOUT)?;
    let start = Instant::now();
    while !publication.is_connected() && start.elapsed() < TIMEOUT {
        thread::yield_now();
    }
    assert!(send_raw(&publication, b"x", &mut idle)? > 0);
    Ok(())
}

#[allow(dead_code)]
// ANCHOR: reserve_buffers
fn reserve_buffers(subscription: &AeronSubscription, session_id: i32) -> Result<(), AeronCError> {
    const LARGEST_MESSAGE: usize = 64 * 1024;
    let count = |_message: &[u8], _header: &AeronHeader| {};

    // One image: the assembler has one buffer
    let image_assembler = AeronImageFragmentAssembler::with_capacity(count, LARGEST_MESSAGE)?;

    // A subscription: one buffer per publisher session, so reserve when a publisher connects
    let mut assembler = FragmentAssembler::new(count)?;
    assembler.reserve_session_buffer(session_id, LARGEST_MESSAGE)?;
    assembler.poll(subscription, 10)?;
    drop(image_assembler);
    Ok(())
}
// ANCHOR_END: reserve_buffers

#[allow(dead_code)]
// ANCHOR: count_errors
fn count_errors(ctx: &AeronContext) -> Result<Arc<AtomicUsize>, AeronCError> {
    let errors = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&errors);
    ctx.set_error_handler(Some(move |_code: i32, _msg: &str| {
        counted.fetch_add(1, Ordering::Release);
    }))?;

    Ok(errors)
}
// ANCHOR_END: count_errors

#[allow(dead_code)]
// ANCHOR: client_error
/// Reports the errors since the last call. `seen` starts at 0.
fn report_errors(client: &Aeron, seen: &mut u64) {
    let count = client.error_count();
    if count == *seen {
        return;
    }
    if let Some(error) = client.last_error() {
        eprintln!("{} new errors, the latest: {:?} {error}", count - *seen, error.kind());
    }
    *seen = count;
}
// ANCHOR_END: client_error

// ANCHOR: controlled_poll
/// Passes each message on, until `running` turns false. One that `out` refuses comes again on the next poll.
/// Fails when nothing gets through for `patience`. Pass the same assembler on each call: it holds the
/// first part of a message that was refused.
fn forward(
    client: &Aeron,
    subscription: &AeronSubscription,
    assembler: &mut AeronControlledFragmentClosureAssembler,
    out: &AeronExclusivePublication,
    running: &AtomicBool,
    patience: Duration,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut idle = BackoffIdleStrategy::new();
    let mut progress = Instant::now();
    while running.load(Ordering::Relaxed) {
        let mut refused = None;
        let on_message = |message: &[u8], _: &AeronHeader| {
            // `Abort` stops one publisher's messages. After a refusal, take none from the others either
            if refused.is_none() {
                match out.offer(message) {
                    Ok(_) => return AeronControlledFragmentHandlerAction::Continue,
                    Err(error) => refused = Some(error),
                }
            }
            AeronControlledFragmentHandlerAction::Abort
        };
        let fragments = assembler.poll(subscription, on_message, 10)?;
        if fragments > 0 || refused.is_none() {
            progress = Instant::now();
        }
        if let Some(error) = refused
            && (!error.is_retryable() || progress.elapsed() > patience)
        {
            return Err(error.into());
        }
        if fragments == 0 {
            client.check_open()?;
        }
        idle.idle(fragments);
    }
    Ok(())
}
// ANCHOR_END: controlled_poll

#[allow(dead_code)]
// ANCHOR: share_publication
fn share_publication(client: &Aeron) -> Result<(), Box<dyn std::error::Error>> {
    let timeout = Duration::from_secs(5);
    let publication = Arc::new(client.add_publication(c"aeron:ipc", 1001, timeout)?);
    let subscription = client.add_subscription(c"aeron:ipc", 1001, timeout)?;
    let start = Instant::now();
    let mut producers = Vec::new();
    for id in 0..4u8 {
        let publication = Arc::clone(&publication);
        producers.push(thread::spawn(move || -> Result<i64, AeronOfferError> {
            let mut idle = BackoffIdleStrategy::new();
            loop {
                match publication.offer(&[id]) {
                    Err(e) if e.is_retryable() && start.elapsed() < timeout => idle.idle(0),
                    outcome => return outcome,
                }
            }
        }));
    }

    let consumer = thread::spawn(move || -> Result<usize, AeronCError> {
        let mut received = 0;
        let mut idle = BackoffIdleStrategy::new();
        while received < 4 && start.elapsed() < timeout {
            let fragments = subscription.poll_fragments(|_, _| received += 1, 10)?;
            idle.idle(fragments);
        }
        Ok(received)
    });
    for producer in producers {
        producer.join().map_err(|_| "producer panicked")??; // blocks: each thread ends by itself
    }
    let received = consumer.join().map_err(|_| "consumer panicked")??;
    assert_eq!(received, 4);
    Ok(())
}
// ANCHOR_END: share_publication

#[allow(dead_code)]
// ANCHOR: channels
fn channels(id: i64) -> Result<(), AeronCError> {
    let channel = AeronUriStringBuilder::udp("localhost:20121")?
        .socket_tos(0x28)?
        .build()?;
    let untethered = AeronUriStringBuilder::ipc()?
        .tether(false)?
        .untethered_linger_timeout(Duration::from_secs(1))?
        .build()?;
    let mds_sub = AeronUriStringBuilder::udp_control("localhost:9998", ControlMode::Manual)?.build()?;
    let response = AeronUriStringBuilder::udp_control("localhost:9999", ControlMode::Response)?
        .response_correlation_id(id)?
        .build()?;
    println!("{channel:?} {untethered:?} {mds_sub:?} {response:?}");
    Ok(())
}
// ANCHOR_END: channels

// ANCHOR: read_channel
/// The endpoint of a channel, or `None` if it has none, such as `aeron:ipc`.
fn endpoint(channel: &str) -> Result<Option<String>, AeronCError> {
    let settings: AeronUriStringBuilder = channel.parse()?;
    Ok(settings.param_owned(c"endpoint"))
}
// ANCHOR_END: read_channel

#[test]
fn a_channel_from_elsewhere_can_be_read() -> Result<(), Box<dyn std::error::Error>> {
    let udp = "aeron:udp?endpoint=localhost:20121|alias=orders";
    assert_eq!(endpoint(udp)?.as_deref(), Some("localhost:20121"));
    assert_eq!(endpoint("aeron:ipc")?, None);
    for bad in [
        "",
        "junk",
        "udp:endpoint",
        "aeron-spy:udp?endpoint=localhost:20121",
        "aeron:udp?endpoint",
    ] {
        assert!(endpoint(bad).is_err(), "{bad}");
    }

    let spy = "aeron-spy:aeron:udp?endpoint=localhost:20121";
    assert_eq!(endpoint(spy)?.as_deref(), Some("localhost:20121"));
    let settings: AeronUriStringBuilder = spy.parse()?;
    let prefix = CStr::from_bytes_with_nul(bindings::AERON_URI_STRING_BUILDER_PREFIX_KEY)?;
    assert_eq!(settings.param_owned(prefix).as_deref(), Some("aeron-spy"));
    assert_eq!(settings.build()?.to_str()?, spy);

    // A builder that is there already
    settings.init_on_string(c"aeron:ipc?alias=trades")?;
    assert_eq!(settings.param_owned(c"alias").as_deref(), Some("trades"));
    assert_eq!(settings.param_owned(c"endpoint"), None);
    assert_eq!(settings.param_owned(prefix), None);
    Ok(())
}

// ANCHOR: hot_loop
/// Runs on a core of its own until `running` turns false.
fn hot_loop(
    client: &Aeron,
    subscription: &AeronSubscription,
    running: &AtomicBool,
    mut on_message: impl FnMut(&[u8]),
) -> Result<(), AeronCError> {
    let mut assembler = AeronFragmentClosureAssembler::new()?;
    let mut idle = BusySpinIdleStrategy::new();
    while running.load(Ordering::Relaxed) {
        let fragments = assembler.poll(subscription, |message, _header| on_message(message), 10)?;
        if fragments == 0 {
            client.check_open()?;
        }
        idle.idle(fragments);
    }
    Ok(())
}
// ANCHOR_END: hot_loop

// ANCHOR: pin_threads
fn run(
    dir: &str,
    running: Arc<AtomicBool>,
    on_message: impl FnMut(&[u8]) + Send + 'static,
) -> Result<(), Box<dyn std::error::Error>> {
    // The CPUs that this process may use. In a pod, they are the container's own
    let cpus = core_affinity::get_core_ids().ok_or("cannot read the CPUs")?;
    let [background, polling, ..] = cpus[..] else {
        return Err("this program needs two CPUs".into());
    };
    // Before the client exists, so that its conductor thread stays on this CPU too
    if !core_affinity::set_for_current(background) {
        return Err("cannot pin the starting thread".into());
    }
    let client = Aeron::connect_dir(dir)?;
    let subscription = client.add_subscription(c"aeron:ipc", 1001, Duration::from_secs(5))?;
    let poller = thread::spawn(move || {
        if !core_affinity::set_for_current(polling) {
            return Err("cannot pin the polling thread".to_string());
        }
        hot_loop(&client, &subscription, &running, on_message).map_err(|error| error.to_string())
    });
    // The loop ends when the owner of `running`, such as a signal handler, sets it to false
    poller.join().map_err(|_| "the polling thread panicked")??;
    Ok(())
}
// ANCHOR_END: pin_threads

// ANCHOR: stop_on_sigterm
/// A flag that turns false on Ctrl-C and SIGTERM. Check it in every loop.
fn running_until_sigterm() -> Result<Arc<AtomicBool>, ctrlc::Error> {
    let running = Arc::new(AtomicBool::new(true));
    let on_signal = Arc::clone(&running);
    // The `ctrlc` crate, with its `termination` feature
    ctrlc::set_handler(move || on_signal.store(false, Ordering::Relaxed))?;
    Ok(running)
}
// ANCHOR_END: stop_on_sigterm

// ANCHOR: channel_strings
fn two_publications(client: &Aeron, port: u16) -> Result<[AeronPublication; 2], AeronCError> {
    let timeout = Duration::from_secs(5);
    // A literal needs no allocation
    let ipc = client.add_publication(c"aeron:ipc", 1001, timeout)?;
    // `cformat!` allocates one string. Keep it if you need it again
    let channel: CString = cformat!("aeron:udp?endpoint=localhost:{port}");
    let udp = client.add_publication(&channel, 1001, timeout)?;
    Ok([ipc, udp])
}
// ANCHOR_END: channel_strings

#[allow(dead_code)]
// ANCHOR: inspect_counter
fn inspect_counter(reader: &AeronCountersReader, counter_id: i32) -> Result<(), AeronCError> {
    let kind = AeronCounterTypeId::from(reader.counter_type_id(counter_id)?);
    let state = AeronCounterState::from(reader.counter_state(counter_id)?);
    println!("{kind:?} {state:?}");
    Ok(())
}
// ANCHOR_END: inspect_counter

#[test]
fn decode_action() -> Result<(), u32> {
    use ergo_aeron::bindings::aeron_controlled_fragment_handler_action_t;

    let action = aeron_controlled_fragment_handler_action_t::try_from(4_u32)?;
    assert_eq!(u32::from(action), 4);
    Ok(())
}

#[allow(dead_code)]
// ANCHOR: read_counters
fn read_counters(dir: &CStr) -> Result<(), AeronCError> {
    AeronCnc::read(dir, |cnc| {
        cnc.counters_reader()
            .foreach_counter_fn(|value, id, _type_id, _key, label| {
                println!("{id}: {label} = {value}");
            });
    })?;
    Ok(())
}
// ANCHOR_END: read_counters

#[test]
fn update_callback() -> Result<(), Box<dyn std::error::Error>> {
    let context = AeronArchiveContext::new()?;
    type ErrorCallback = Box<dyn FnMut(i32, &str) + Send>;
    let callback: ErrorCallback = Box::new(|code, message| eprintln!("first: {code}: {message}"));
    let handler = context.set_error_handler(Some(callback))?.ok_or("missing handler")?;

    let replacement: ErrorCallback = Box::new(|code, message| eprintln!("second: {code}: {message}"));
    let previous = std::mem::replace(&mut *handler.lock(), replacement);
    drop(previous); // Release captured values outside the lock.
    Ok(())
}

#[test]
// ANCHOR: replay_limits
fn replay_limits() -> Result<(), AeronCError> {
    // Stops at the recorded position, even while the recording is open
    let replay_available = AeronArchiveReplayParams::builder().build()?;
    // Keeps delivering what the recording appends
    let follow_live = AeronArchiveReplayParams::builder()
        .limit(ReplayLimit::FollowLive)
        .build()?;
    let first_kilobyte = AeronArchiveReplayParams::builder()
        .limit(ReplayLimit::Bytes(1024))
        .build()?;
    let _ = (replay_available, follow_live, first_kilobyte);
    Ok(())
}
// ANCHOR_END: replay_limits

#[allow(dead_code)]
// ANCHOR: duty_cycle
fn duty_cycle(
    client: &Aeron,
    ps: &AeronArchivePersistentSubscription,
    mut process: impl FnMut(&[u8], i64),
) -> Result<(), Box<dyn std::error::Error>> {
    let mut idle = BackoffIdleStrategy::new();
    loop {
        let polled = ps.poll_messages(|message, header| process(message, header.position()), 100);
        if ps.has_failed() {
            let reason = ps.get_failure_reason_owned();
            return Err(format!("persistent subscription failed: {reason:?}, poll: {polled:?}").into());
        }
        let work = polled?;
        if work.is_idle() {
            client.check_open()?;
        }
        idle.idle(work.get());
    }
}
// ANCHOR_END: duty_cycle

// ANCHOR: persistent_listener
struct Listener;

impl PersistentSubscriptionListener for Listener {
    fn on_live_joined(&self) {
        println!("joined the live stream");
    }

    fn on_live_left(&self) {
        println!("fell back to replay");
    }

    fn on_error(&self, code: i32, message: &str) {
        eprintln!("persistent subscription error {code}: {message}");
    }
}
// ANCHOR_END: persistent_listener

#[allow(dead_code)]
// ANCHOR: persistent_subscription
fn subscribe(
    archive_context: &AeronArchiveContext,
    aeron: &Aeron,
    live_channel: &str,
    stream_id: i32,
    recording_id: i64,
) -> Result<AeronArchivePersistentSubscription, AeronCError> {
    PersistentSubscriptionBuilder::new_with_aeron(archive_context, aeron)?
        .live_channel(live_channel)?
        .live_stream_id(stream_id)
        .replay_channel("aeron:udp?endpoint=localhost:0")?
        .replay_stream_id(stream_id + 1)
        .start_position(StartPosition::Beginning)
        .recording_id(recording_id)
        .listener(Listener)
        .build()
}
// ANCHOR_END: persistent_subscription

#[allow(dead_code)]
// ANCHOR: remove_destination
fn remove_destination(subscription: &AeronSubscription, destination_a: &str) -> Result<(), AeronCError> {
    subscription.remove_destination(&cformat!("{destination_a}"), Duration::from_secs(5))?;
    Ok(())
}
// ANCHOR_END: remove_destination

#[allow(dead_code)]
// ANCHOR: pin_driver_threads
fn pin_driver_threads() -> Result<EmbeddedMediaDriver, AeronCError> {
    let context = AeronDriverContext::new()?;
    context.set_conductor_cpu_affinity(1)?;
    context.set_sender_cpu_affinity(2)?;
    context.set_receiver_cpu_affinity(3)?;
    context.set_thread_affinity_on_start()?;
    AeronDriver::launch_embedded(context)
}
// ANCHOR_END: pin_driver_threads

#[test]
// ANCHOR: udp_batches
fn udp_batches() -> Result<(), AeronCError> {
    let context = AeronDriverContext::new()?;
    context.set_udp_channel_transport_poller_iteration_threshold(5)?;
    context.set_udp_channel_transport_poller_socket_poll_limit(4)?;
    context.set_sender_io_vector_capacity(4)?;
    context.set_network_publication_max_messages_per_send(4)?;
    Ok(())
}
// ANCHOR_END: udp_batches

#[test]
// ANCHOR: client_idle_strategy
fn client_idle_strategy() -> Result<(), AeronCError> {
    let context = AeronContext::with_idle_strategy(NativeIdleStrategy::Sleeping(Duration::from_millis(1)))?;
    context.set_client_name(c"pricer")?;
    Ok(())
}
// ANCHOR_END: client_idle_strategy

/// Spin on the threads that carry messages in this threading mode.
// ANCHOR: driver_idle_strategies
fn spinning_driver(mode: AeronThreadingMode) -> Result<AeronDriverContext, AeronCError> {
    let hot_roles: &[IdleStrategyRole] = match mode {
        AeronThreadingMode::Dedicated => &[IdleStrategyRole::Sender, IdleStrategyRole::Receiver],
        AeronThreadingMode::SharedNetwork => &[IdleStrategyRole::SharedNetwork],
        _ => &[IdleStrategyRole::Shared],
    };
    let mut strategies = DriverIdleStrategies::default();
    for role in hot_roles {
        strategies = strategies.with(*role, NativeIdleStrategy::NoOp);
    }
    let context = AeronDriverContext::with_idle_strategies(strategies)?;
    context.set_threading_mode(mode)?;
    Ok(context)
}
// ANCHOR_END: driver_idle_strategies

#[test]
fn a_spinning_driver_changes_only_its_hot_roles() -> Result<(), AeronCError> {
    let context = spinning_driver(AeronThreadingMode::Dedicated)?;
    assert!(context.busy_spins(IdleStrategyRole::Sender) && context.busy_spins(IdleStrategyRole::Receiver));
    let conductor = IdleStrategyRole::Conductor;
    assert_eq!(
        context.get_idle_strategy(conductor),
        AeronDriverContext::new()?.get_idle_strategy(conductor)
    );
    assert!(spinning_driver(AeronThreadingMode::SharedNetwork)?.busy_spins(IdleStrategyRole::SharedNetwork));
    assert!(spinning_driver(AeronThreadingMode::Shared)?.busy_spins(IdleStrategyRole::Shared));
    Ok(())
}

#[test]
// ANCHOR: shared_idle_strategy
fn shared_idle_strategy() -> Result<(), AeronCError> {
    let spin = |work: i32| {
        if work <= 0 {
            std::hint::spin_loop();
        }
    };
    let context =
        AeronDriverContext::with_idle_strategies(DriverIdleStrategies::default().with(IdleStrategyRole::Shared, spin))?;
    context.set_threading_mode(AeronThreadingMode::Shared)?;
    Ok(())
}
// ANCHOR_END: shared_idle_strategy

#[allow(dead_code)]
// ANCHOR: transport_build
fn main() -> Result<(), std::env::VarError> {
    let dep = |key: &str| std::env::var(format!("DEP_AERON_{key}"));
    cc::Build::new()
        .file("transport.c")
        .include(dep("DRIVER_INCLUDE")?)
        .include(dep("INCLUDE")?)
        .compile("my_transport");
    Ok(())
}
// ANCHOR_END: transport_build

#[allow(dead_code)]
// ANCHOR: embedded_driver
fn embedded_driver() -> Result<EmbeddedMediaDriver, AeronCError> {
    let context = AeronDriverContext::new()?;
    context.set_threading_mode(AeronThreadingMode::Shared)?;
    context.set_dir(c"/dev/shm/my-app")?;
    context.set_ipc_term_buffer_length(16 * 1024 * 1024)?;
    AeronDriver::launch_embedded(context)
}
// ANCHOR_END: embedded_driver

#[test]
fn owned_text() -> Result<(), AeronCError> {
    let context = AeronContext::new()?;
    let directory: String = context.get_dir_owned();
    let uri = AeronUriStringBuilder::ipc()?;
    uri.alias("orders")?;
    let alias = uri.param_owned(c"alias");
    uri.alias("trades")?;
    assert_eq!(alias.as_deref(), Some("orders"));
    assert_eq!(directory, context.get_dir_owned());
    Ok(())
}

#[test]
fn owned_credentials() -> Result<(), Box<dyn std::error::Error>> {
    let credentials = {
        let input = b"demo".to_vec();
        AeronArchiveEncodedCredentials::new(&input)?
    };
    assert_eq!(credentials.data(), b"demo");
    Ok(())
}

// The snippets above, against an embedded driver

type TestResult = Result<(), Box<dyn std::error::Error>>;
const TIMEOUT: Duration = Duration::from_secs(5);

fn driver_and_client() -> Result<(testing::EmbeddedDriver, Aeron), AeronCError> {
    let driver = testing::EmbeddedDriver::launch()?;
    let client = Aeron::connect_dir(driver.dir())?;
    Ok((driver, client))
}

/// Offers `message` until it is in the log.
fn send(publication: &AeronExclusivePublication, message: &[u8]) -> Result<i64, AeronOfferError> {
    let start = Instant::now();
    loop {
        match publication.offer(message) {
            Err(e) if e.is_retryable() && start.elapsed() < TIMEOUT => thread::yield_now(),
            outcome => return outcome,
        }
    }
}

fn number(message: &[u8]) -> u64 {
    message
        .first_chunk()
        .map_or(u64::MAX, |bytes| u64::from_le_bytes(*bytes))
}

#[test]
fn receive_takes_the_expected_messages_and_gives_up_at_the_deadline() -> TestResult {
    let (_driver, client) = driver_and_client()?;
    let subscription = client.add_subscription(c"aeron:ipc", 1, TIMEOUT)?;
    let publication = client.add_exclusive_publication(c"aeron:ipc", 1, TIMEOUT)?;
    let long = publication.max_payload_length()? * 2;
    for length in [10, 10, long, 10] {
        send(&publication, &vec![7; length])?;
    }

    let mut assembler = AeronFragmentClosureAssembler::new()?;
    assert_eq!(receive(&subscription, &mut assembler, 1, TIMEOUT)?, 10);
    assert_eq!(receive(&subscription, &mut assembler, 2, TIMEOUT)?, 10 + long);
    // One message is left, and two were asked for
    let error = receive(&subscription, &mut assembler, 2, Duration::from_millis(50)).unwrap_err();
    assert_eq!(error.to_string(), "only 1 of 2 messages arrived");
    Ok(())
}

#[allow(dead_code)]
#[path = "../examples/ipc_hello.rs"]
mod ipc_hello;

#[test]
fn receive_hello_returns_the_message_or_fails() -> TestResult {
    let (_driver, client) = driver_and_client()?;
    let subscription = client.add_subscription(c"aeron:ipc", 1, TIMEOUT)?;
    let publication = client.add_publication(c"aeron:ipc", 1, TIMEOUT)?;
    ipc_hello::publish_message(&publication, b"hello")?;
    assert_eq!(ipc_hello::receive_hello(&subscription, TIMEOUT)?, "hello");
    assert!(ipc_hello::receive_hello(&subscription, Duration::from_millis(50)).is_err());
    Ok(())
}

/// The function under "Longer messages" in the README.
fn receive_long(
    subscription: &AeronSubscription,
    assembler: &mut AeronFragmentClosureAssembler,
    timeout: Duration,
) -> Result<Option<Vec<u8>>, AeronCError> {
    let mut idle = BackoffIdleStrategy::new();
    let mut received = None;
    let start = Instant::now();
    while received.is_none() && start.elapsed() < timeout {
        let fragments = assembler.poll(subscription, |message, _header| received = Some(message.to_vec()), 1)?;
        idle.idle(fragments);
    }
    Ok(received)
}

#[test]
fn receive_long_returns_each_message_in_order() -> TestResult {
    let (_driver, client) = driver_and_client()?;
    let subscription = client.add_subscription(c"aeron:ipc", 1, TIMEOUT)?;
    let publication = client.add_exclusive_publication(c"aeron:ipc", 1, TIMEOUT)?;
    let messages = [vec![1_u8; 5_000], vec![2; 5_000]];
    for message in &messages {
        send(&publication, message)?;
    }

    let mut assembler = AeronFragmentClosureAssembler::new()?;
    for message in &messages {
        let received = receive_long(&subscription, &mut assembler, TIMEOUT)?;
        assert_eq!(received.as_ref(), Some(message));
    }
    assert_eq!(
        receive_long(&subscription, &mut assembler, Duration::from_millis(50))?,
        None
    );
    Ok(())
}

/// Two publishers and an output with a small log, which refuses while nothing reads it.
#[test]
fn forward_passes_every_message_once_and_stops() -> TestResult {
    const EACH: u64 = 2_000;
    let (_driver, client) = driver_and_client()?;
    let small = c"aeron:ipc?term-length=64k";
    let subscription = client.add_subscription(c"aeron:ipc", 1, TIMEOUT)?;
    let inputs = [1, 1].map(|stream| client.add_exclusive_publication(c"aeron:ipc", stream, TIMEOUT));
    let output = client.add_subscription(small, 2, TIMEOUT)?;
    let out = client.add_exclusive_publication(small, 2, TIMEOUT)?;
    for (first, input) in [0, EACH].into_iter().zip(inputs) {
        let input = input?;
        for i in first..first + EACH {
            let mut message = [0; 200];
            message[..8].copy_from_slice(&i.to_le_bytes());
            send(&input, &message)?;
        }
    }

    let mut assembler = AeronControlledFragmentClosureAssembler::new()?;
    let running = Arc::new(AtomicBool::new(true));
    let reader = thread::spawn({
        let running = Arc::clone(&running);
        move || {
            let (mut seen, start) = (Vec::new(), Instant::now());
            while seen.len() < 2 * EACH as usize && start.elapsed() < TIMEOUT {
                let _ = output.poll_fragments(|message, _| seen.push(number(message)), 1);
            }
            running.store(false, Ordering::Relaxed);
            seen
        }
    });
    forward(&client, &subscription, &mut assembler, &out, &running, TIMEOUT)?;
    let mut seen = reader.join().map_err(|_| "the reader panicked")?;
    assert!(
        seen.iter().filter(|i| **i < EACH).is_sorted(),
        "the first publisher's order changed"
    );
    seen.sort_unstable();
    assert_eq!(seen, (0..2 * EACH).collect::<Vec<_>>());
    Ok(())
}

/// The output has no subscriber, then is closed. Either way no publisher's message is lost.
#[test]
fn forward_keeps_what_it_cannot_pass_on() -> TestResult {
    let (_driver, client) = driver_and_client()?;
    let subscription = client.add_subscription(c"aeron:ipc", 1, TIMEOUT)?;
    for i in 0..2_u64 {
        let input = client.add_exclusive_publication(c"aeron:ipc", 1, TIMEOUT)?;
        send(&input, &i.to_le_bytes())?;
    }
    let mut assembler = AeronControlledFragmentClosureAssembler::new()?;
    let running = AtomicBool::new(true);
    let patience = Duration::from_millis(50);

    let nobody = client.add_exclusive_publication(c"aeron:ipc", 2, TIMEOUT)?;
    let error = forward(&client, &subscription, &mut assembler, &nobody, &running, patience).unwrap_err();
    assert_eq!(error.downcast_ref(), Some(&AeronOfferError::NotConnected));

    let _output = client.add_subscription(c"aeron:ipc", 3, TIMEOUT)?;
    let short = client.add_exclusive_publication(c"aeron:ipc?term-length=64k", 3, TIMEOUT)?;
    let long = client.add_exclusive_publication(c"aeron:ipc", 1, TIMEOUT)?;
    send(&long, &vec![9; short.max_message_length()? + 1])?;
    // The long message is refused for good, whichever publisher comes first
    let error = forward(&client, &subscription, &mut assembler, &short, &running, TIMEOUT).unwrap_err();
    assert!(
        matches!(error.downcast_ref(), Some(AeronOfferError::MessageTooLong(_))),
        "{error}"
    );
    let mut left = AeronFragmentClosureAssembler::new()?;
    receive(&subscription, &mut left, 1, TIMEOUT)?;
    Ok(())
}

/// A long message that is refused until `patience` ends arrives on the next call.
#[test]
fn forward_keeps_a_long_message_between_calls() -> TestResult {
    let (_driver, client) = driver_and_client()?;
    let subscription = client.add_subscription(c"aeron:ipc", 1, TIMEOUT)?;
    let input = client.add_exclusive_publication(c"aeron:ipc", 1, TIMEOUT)?;
    let message = vec![9; 5_000];
    send(&input, &message)?;
    let out = client.add_exclusive_publication(c"aeron:ipc", 2, TIMEOUT)?;
    let mut assembler = AeronControlledFragmentClosureAssembler::new()?;
    let running = Arc::new(AtomicBool::new(true));

    let error = forward(
        &client,
        &subscription,
        &mut assembler,
        &out,
        &running,
        Duration::from_millis(50),
    )
    .unwrap_err();
    assert_eq!(error.downcast_ref(), Some(&AeronOfferError::NotConnected));

    let output = client.add_subscription(c"aeron:ipc", 2, TIMEOUT)?;
    let reader = thread::spawn({
        let running = Arc::clone(&running);
        move || -> Result<Option<Vec<u8>>, AeronCError> {
            let mut assembler = AeronFragmentClosureAssembler::new()?;
            let received = receive_long(&output, &mut assembler, TIMEOUT);
            running.store(false, Ordering::Relaxed);
            received
        }
    });
    forward(&client, &subscription, &mut assembler, &out, &running, TIMEOUT)?;
    let received = reader.join().map_err(|_| "the reader panicked")??;
    assert_eq!(received, Some(message));
    Ok(())
}

#[test]
fn the_pinned_loop_gets_whole_messages_and_stops() -> TestResult {
    let (driver, client) = driver_and_client()?;
    let publication = client.add_exclusive_publication(c"aeron:ipc", 1001, TIMEOUT)?;
    let running = Arc::new(AtomicBool::new(true));
    let lengths = Arc::new(std::sync::Mutex::new(Vec::new()));
    let owner = thread::spawn({
        let (running, lengths, dir) = (Arc::clone(&running), Arc::clone(&lengths), driver.dir().to_string());
        move || {
            let on_message = move |message: &[u8]| {
                lengths
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(message.len());
            };
            // macOS on Apple silicon pins no thread, so only the loop runs there
            if cfg!(target_os = "macos") {
                let unpinned = move || {
                    let client = Aeron::connect_dir(&dir)?;
                    let subscription = client.add_subscription(c"aeron:ipc", 1001, TIMEOUT)?;
                    hot_loop(&client, &subscription, &running, on_message)
                };
                return unpinned().map_err(|error| error.to_string());
            }
            run(&dir, running, on_message).map_err(|error| error.to_string())
        }
    });
    let long = publication.max_payload_length()? + 1;
    send(&publication, &[1; 8])?;
    send(&publication, &vec![1; long])?;
    let start = Instant::now();
    while lengths.lock().map_err(|_| "poisoned")?.len() < 2 && start.elapsed() < TIMEOUT {
        thread::yield_now();
    }
    running.store(false, Ordering::Relaxed);
    owner.join().map_err(|_| "the owner panicked")??;
    assert_eq!(*lengths.lock().map_err(|_| "poisoned")?, [8, long]);
    Ok(())
}

#[test]
fn sigterm_clears_the_running_flag() -> TestResult {
    let running = running_until_sigterm()?;
    assert!(running.load(Ordering::Relaxed));
    if cfg!(windows) {
        // Windows has no SIGTERM to send. Ctrl+C would also reach the test's parents
        return Ok(());
    }
    let pid = std::process::id().to_string();
    std::process::Command::new("kill").args(["-TERM", &pid]).status()?;
    let start = Instant::now();
    while running.load(Ordering::Relaxed) {
        assert!(start.elapsed() < TIMEOUT, "SIGTERM did not arrive");
        thread::yield_now();
    }
    Ok(())
}

#[test]
fn channels_can_be_literals_or_computed() -> TestResult {
    let (_driver, client) = driver_and_client()?;
    let [ipc, udp] = two_publications(&client, 40_123)?;
    assert_eq!(
        (ipc.channel(), udp.channel()),
        ("aeron:ipc", "aeron:udp?endpoint=localhost:40123")
    );
    Ok(())
}
