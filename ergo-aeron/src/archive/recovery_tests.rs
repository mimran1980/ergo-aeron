//! What a replay merge does when its publisher goes away, and what it leaves behind. The publisher
//! runs on its own media driver, so stopping that driver looks like a publisher host that died.
use super::*;
use crate::testing::{
    EmbeddedArchiveMediaDriverProcess, EmbeddedDriver, find_counter_id_by_session_blocking, find_unused_udp_ports,
    valgrind_timeout,
};
use serial_test::serial;
use std::error::Error;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const STREAM_ID: i32 = 1061;
const MESSAGES: usize = 500;

/// Fields drop in order, so the publisher's client closes before its driver stops
struct Publisher {
    publication: AeronPublication,
    _client: Aeron,
    driver: EmbeddedDriver,
    control: u16,
    live: u16,
}

impl Publisher {
    fn stop(self) {
        let Self {
            publication,
            _client: client,
            driver,
            ..
        } = self;
        drop((publication, client));
        driver.stop().unwrap();
    }
}

fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + valgrind_timeout(20);
    while !done() {
        assert!(Instant::now() < deadline, "{what} did not happen");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn start_archive() -> Result<(AeronArchive, Aeron, EmbeddedArchiveMediaDriverProcess), Box<dyn Error>> {
    let id = Aeron::nano_clock();
    let [request, events] = find_unused_udp_ports(18400).ok_or("no free ports")?;
    let process = EmbeddedArchiveMediaDriverProcess::start_with_properties(
        format!("target/aeron/{id}_recovery"),
        [
            &format!("aeron:udp?endpoint=localhost:{request}"),
            "aeron:udp?endpoint=localhost:0",
            &format!("aeron:udp?endpoint=localhost:{events}"),
        ],
        &[
            // The Archive stops the recording this long after the publisher goes. Aeron's default is 10 s
            "-Daeron.image.liveness.timeout=2000000000".to_string(),
            // The driver shows that it is alive this often, so tests can use short driver timeouts.
            // Aeron's default is 1 s
            "-Daeron.timer.interval=100000000".to_string(),
        ],
    )?;
    let (archive, aeron) = process.archive_connect()?;
    Ok((archive, aeron, process))
}

/// Starts a publisher and records `MESSAGES` messages from it. Returns it with the recording id
fn record(archive: &AeronArchive, aeron: &Aeron) -> Result<(Publisher, i64), Box<dyn Error>> {
    let [control, recorder, live] = find_unused_udp_ports(18500).ok_or("no free ports")?;
    let driver = EmbeddedDriver::launch()?;
    let client = Aeron::connect_dir(driver.dir())?;
    let publication = client.add_publication(
        &cformat!("aeron:udp?control=localhost:{control}|control-mode=dynamic|term-length=64k"),
        STREAM_ID,
        valgrind_timeout(5),
    )?;
    let session_id = publication.session_id();
    archive.start_recording(
        &cformat!("aeron:udp?endpoint=localhost:{recorder}|control=localhost:{control}|session-id={session_id}"),
        STREAM_ID,
        SourceLocation::Remote,
        AutoStop::Enabled,
    )?;
    for _ in 0..MESSAGES {
        eventually("an offer", || publication.offer(&[7; 100]).is_ok());
    }
    let counters = aeron.counters_reader();
    let counter = find_counter_id_by_session_blocking(
        &counters,
        session_id,
        Some(archive.get_archive_id()),
        valgrind_timeout(10),
    )?;
    let recording_id = RecordingPos::get_recording_id(&counters, counter)?;
    eventually("the recording", || {
        counters.get_counter_value(counter).unwrap() >= publication.position()
    });
    let publisher = Publisher {
        publication,
        _client: client,
        driver,
        control,
        live,
    };
    Ok((publisher, recording_id))
}

fn merge_subscription(aeron: &Aeron, publisher: &Publisher) -> Result<AeronSubscription, AeronCError> {
    let session_id = publisher.publication.session_id();
    aeron.add_subscription(
        &cformat!("aeron:udp?control-mode=manual|session-id={session_id}"),
        STREAM_ID,
        valgrind_timeout(5),
    )
}

fn start_merge<'a>(
    subscription: &'a mut AeronSubscription,
    archive: AeronArchive,
    publisher: &Publisher,
    recording_id: i64,
    progress_timeout: Duration,
) -> Result<AeronArchiveReplayMerge<ReplayMergeStorage<'a>>, AeronCError> {
    AeronArchiveReplayMerge::new(
        subscription,
        archive,
        &cformat!("aeron:udp?session-id={}", publisher.publication.session_id()),
        c"aeron:udp?endpoint=localhost:0",
        &cformat!(
            "aeron:udp?endpoint=localhost:{}|control=localhost:{}",
            publisher.live,
            publisher.control
        ),
        recording_id,
        0,
        progress_timeout,
    )
}

/// The progress timeout does not cover a live stream that never arrives: `is_live_added` stays true
/// and `is_merged` false. The documentation tells the caller to put a limit on that
#[test]
#[serial]
fn a_merge_whose_publisher_dies_waits_with_the_live_destination_added() -> Result<(), Box<dyn Error>> {
    let (archive, aeron, _process) = start_archive()?;
    let (publisher, recording_id) = record(&archive, &aeron)?;
    let mut subscription = merge_subscription(&aeron, &publisher)?;
    let progress_timeout = valgrind_timeout(1);
    let merge = start_merge(&mut subscription, archive, &publisher, recording_id, progress_timeout)?;
    let mut received = 0;
    eventually("the first replayed message", || {
        merge.poll_fragments(|_, _| received += 1, 1).unwrap() > 0
    });
    publisher.stop();

    eventually("the live destination", || {
        merge.poll_fragments(|_, _| received += 1, 10).unwrap();
        merge.is_live_added()
    });
    let live_added = Instant::now();
    while live_added.elapsed() < 3 * progress_timeout {
        merge.poll_fragments(|_, _| received += 1, 10)?;
        assert!(!merge.is_merged() && !merge.has_failed());
        std::thread::sleep(Duration::from_millis(1));
    }
    // Everything recorded was delivered, so the application can stop here and start again later
    assert_eq!(received, MESSAGES);
    Ok(())
}

/// Aeron 1.54.4's merge takes a reference to its image and never gives it back, so the wrapper does.
/// This also fails if both release it, once Aeron has the fix (aeron#2314)
#[test]
#[serial]
fn a_closed_merge_releases_its_image_once() -> Result<(), Box<dyn Error>> {
    unsafe extern "C" {
        fn aeron_image_refcnt_acquire(image: *mut aeron_image_t) -> i64;
    }
    let (archive, aeron, _process) = start_archive()?;
    let (publisher, recording_id) = record(&archive, &aeron)?;
    let mut subscription = merge_subscription(&aeron, &publisher)?;
    let merge = start_merge(
        &mut subscription,
        archive,
        &publisher,
        recording_id,
        valgrind_timeout(5),
    )?;
    eventually("the merge", || {
        merge.poll_fragments(|_, _| {}, 10).unwrap();
        merge.is_merged()
    });
    drop(merge);
    let image = subscription
        .image_by_session_id(publisher.publication.session_id())
        .ok_or("the live image is missing")?;
    // SAFETY: `image` keeps the native image allocated
    let references = unsafe { aeron_image_refcnt_acquire(image.get_inner()) };
    assert_eq!(references, 2, "only the subscription and this test hold the image");
    Ok(())
}

/// Kills the driver just after the client has checked it, drops a merge `after` that and checks that
/// the client then closes. Returns how long the drop of the merge took. The next check is one
/// `keepalive` later, so the arguments decide which comes first: the timeout of the request that the
/// drop sends, or the client noticing the loss
fn drop_a_merge_whose_driver_died(
    driver_timeout: Duration,
    keepalive: Duration,
    after: Duration,
    invoker: bool,
) -> Result<Duration, Box<dyn Error>> {
    let (first, first_client, process) = start_archive()?;
    let (publisher, recording_id) = record(&first, &first_client)?;
    let context = AeronContext::new()?;
    context.set_dir(&process.aeron_dir().into_c_string())?;
    context.set_driver_timeout(driver_timeout)?;
    context.set_keepalive_interval(keepalive)?;
    // SAFETY: this thread makes every call on the client and drops everything made from it
    unsafe { context.set_use_conductor_agent_invoker(invoker)? };
    let (sender, closed) = mpsc::channel();
    context.set_on_close_client(Some(move || sender.send(()).unwrap()))?;
    let aeron = Aeron::new(&context)?;
    aeron.start()?;
    let drive = || {
        if invoker {
            aeron.main_do_work().unwrap();
        }
    };
    let archive = process.archive_context(&aeron)?.connect(valgrind_timeout(10))?;
    let mut subscription = merge_subscription(&aeron, &publisher)?;
    let merge = start_merge(
        &mut subscription,
        archive,
        &publisher,
        recording_id,
        valgrind_timeout(5),
    )?;
    eventually("the first replayed message", || {
        drive();
        merge.poll_fragments(|_, _| {}, 1).unwrap() > 0
    });

    // The client writes the time to this counter each time it checks the driver
    let counters = aeron.counters_reader();
    let heartbeat = counters
        .find_by_type_id_and_registration_id(
            bindings::AERON_COUNTER_CLIENT_HEARTBEAT_TIMESTAMP_TYPE_ID,
            aeron.client_id(),
        )
        .ok_or("the client has no heartbeat counter")?;
    let last_check = || counters.get_counter_value(heartbeat).unwrap();
    let before = last_check();
    eventually("a check of the driver", || {
        drive();
        last_check() != before
    });
    EmbeddedArchiveMediaDriverProcess::kill_all_java_processes()?;
    std::thread::sleep(after);
    assert!(!aeron.is_closed(), "the client noticed before the drop");
    assert!(!merge.is_merged(), "a merged replay has no destination left to remove");

    let started = Instant::now();
    drop(merge);
    let blocked = started.elapsed();
    drop((subscription, aeron, context));
    assert!(closed.try_recv().is_ok(), "the client is still open");
    Ok(blocked)
}

/// The request of the drop times out four times over before the client notices
fn merge_drop_outlasts_its_request(invoker: bool) -> Result<(), Box<dyn Error>> {
    let driver_timeout = valgrind_timeout(1);
    let keepalive = driver_timeout * 9 / 2;
    let blocked = drop_a_merge_whose_driver_died(driver_timeout, keepalive, Duration::ZERO, invoker)?;
    assert!(blocked > 3 * driver_timeout, "{blocked:?}");
    assert!(blocked < keepalive + driver_timeout, "{blocked:?}");
    Ok(())
}

#[test]
#[serial]
fn a_dropped_merge_waits_for_its_client_to_notice_a_dead_driver() -> Result<(), Box<dyn Error>> {
    merge_drop_outlasts_its_request(false)
}

#[test]
#[serial]
fn a_dropped_merge_drives_an_agent_invoker_client_until_it_notices_a_dead_driver() -> Result<(), Box<dyn Error>> {
    merge_drop_outlasts_its_request(true)
}

/// The client notices first, because the drop sends its request some time after the driver died
#[test]
#[serial]
fn a_dropped_merge_ends_when_its_client_notices_a_dead_driver_first() -> Result<(), Box<dyn Error>> {
    let driver_timeout = valgrind_timeout(2);
    let after = driver_timeout / 2;
    let blocked = drop_a_merge_whose_driver_died(driver_timeout, Duration::from_millis(100), after, false)?;
    assert!(blocked < driver_timeout, "{blocked:?}");
    Ok(())
}

/// A merge reads and drops the recording signals of its Archive connection, so the documentation
/// tells the caller to give it a connection of its own
#[test]
#[serial]
fn recording_signals_arrive_while_a_merge_uses_its_own_archive_connection() -> Result<(), Box<dyn Error>> {
    let (_first, aeron, process) = start_archive()?;
    let (sender, signals) = mpsc::channel();
    let context = process.archive_context(&aeron)?;
    context.set_recording_signal_consumer(Some(move |signal: &AeronArchiveRecordingSignalRef| {
        let _ = sender.send((signal.recording_id(), signal.signal()));
    }))?;
    let archive = context.connect(valgrind_timeout(10))?;
    let merge_archive = context.connect(valgrind_timeout(10))?;

    let (publisher, recording_id) = record(&archive, &aeron)?;
    let mut subscription = merge_subscription(&aeron, &publisher)?;
    let merge = start_merge(
        &mut subscription,
        merge_archive,
        &publisher,
        recording_id,
        valgrind_timeout(5),
    )?;
    publisher.stop();
    let stop = (recording_id, Some(RecordingSignal::Stop));
    eventually("the stop signal", || {
        merge.poll_fragments(|_, _| {}, 10).unwrap();
        archive.do_work().unwrap();
        signals.try_iter().any(|signal| signal == stop)
    });
    Ok(())
}
