//! Known faults in Aeron. Each test asserts the right behaviour, so it fails with the bundled Aeron
//! and is ignored. After you take a new Aeron version, run `just check-upstream-faults`. For each test
//! that passes, remove its `#[ignore]` and do what its `TODO` says. A failing test is ignored only
//! here, and only for a fault in Aeron. Where the Rust API works around one, the test calls C.
use ergo_aeron::bindings::*;
use ergo_aeron::testing::{
    EmbeddedArchiveMediaDriverProcess, EmbeddedDriver, find_counter_id_by_session_blocking, find_unused_udp_ports,
};
use ergo_aeron::*;
use serial_test::serial;
use std::cell::Cell;
use std::ffi::{CStr, c_void};
use std::ptr::null_mut;
use std::rc::Rc;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(20);
const STREAM: i32 = 4100;

fn ports<const N: usize>(from: u16) -> [u16; N] {
    find_unused_udp_ports(from).unwrap()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !done() {
        assert!(Instant::now() < deadline, "{what} did not happen");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A client and its own media driver. The client closes first
fn driver() -> (Aeron, EmbeddedDriver) {
    let driver = EmbeddedDriver::launch().unwrap();
    (Aeron::connect_dir(driver.dir()).unwrap(), driver)
}

fn publication(aeron: &Aeron, channel: &CStr) -> AeronPublication {
    aeron.add_publication(channel, STREAM, TIMEOUT).unwrap()
}

fn subscription(aeron: &Aeron, channel: &CStr) -> AeronSubscription {
    aeron.add_subscription(channel, STREAM, TIMEOUT).unwrap()
}

/// A Java Archive and a client of it. Fields drop in order, so the clients close first
struct Running {
    archive: AeronArchive,
    aeron: Aeron,
    process: EmbeddedArchiveMediaDriverProcess,
}

impl Running {
    fn start() -> Self {
        let [request, events] = ports(17800);
        let process = EmbeddedArchiveMediaDriverProcess::start_in(
            "target/aeron",
            "target/aeron",
            &format!("aeron:udp?endpoint=localhost:{request}"),
            "aeron:udp?endpoint=localhost:0",
            &format!("aeron:udp?endpoint=localhost:{events}"),
        )
        .unwrap();
        let (archive, aeron) = process.archive_connect().unwrap();
        Self {
            archive,
            aeron,
            process,
        }
    }

    fn record(&self, channel: &CStr, source: SourceLocation) -> RecordingSubscriptionId {
        let started = self.archive.start_recording(channel, STREAM, source, AutoStop::Enabled);
        started.unwrap()
    }

    /// The recording that session `session_id` feeds, once it holds everything up to `position`
    fn recording(&self, session_id: i32, position: i64) -> i64 {
        let counters = self.aeron.counters_reader();
        let archive_id = Some(self.archive.get_archive_id());
        let counter = find_counter_id_by_session_blocking(&counters, session_id, archive_id, TIMEOUT).unwrap();
        wait_for("the recording", || {
            counters.get_counter_value(counter).unwrap() >= position
        });
        RecordingPos::get_recording_id(&counters, counter).unwrap()
    }

    /// Replays `recording_id` from its start, then joins `live_channel`. Counts in `left` how often it
    /// lost the live stream
    fn persistent_subscription(
        &self,
        recording_id: i64,
        live_channel: &str,
        left: &Rc<Cell<u32>>,
    ) -> AeronArchivePersistentSubscription {
        let context = self.process.archive_context(&self.aeron).unwrap();
        PersistentSubscriptionBuilder::new_with_aeron(&context, &self.aeron)
            .unwrap()
            .recording_id(recording_id)
            .live_channel(live_channel)
            .unwrap()
            .live_stream_id(STREAM)
            .replay_channel("aeron:udp?endpoint=localhost:0")
            .unwrap()
            .replay_stream_id(STREAM + 1)
            .start_position(StartPosition::Beginning)
            .listener(LeftLive(left.clone()))
            .build()
            .unwrap()
    }
}

struct LeftLive(Rc<Cell<u32>>);
impl PersistentSubscriptionListener for LeftLive {
    fn on_live_left(&self) {
        self.0.set(self.0.get() + 1);
    }
}

// TODO: the driver drops a slow `tether=false` reader during a poll, and its messages come again. When
// this passes, remove the ignore and the paragraph on it in docs/archive-guide.md.
#[test]
#[serial]
#[ignore = "Aeron repeats messages here; documented in docs/archive-guide.md"]
fn a_persistent_subscription_gives_each_message_once_when_its_live_image_closes() {
    const LAST: u64 = 65;
    let running = Running::start();
    let aeron = &running.aeron;
    running.record(c"aeron:ipc", SourceLocation::Local);
    // The short timeout drops a slow reader at the driver's next check, not after 5 s
    let channel = c"aeron:ipc?term-length=64k|untethered-window-limit-timeout=100ms";
    let publication = aeron.add_exclusive_publication(channel, STREAM, TIMEOUT).unwrap();
    // Messages of 1 KiB, so that a few of them fill the window
    let send = |n: u64| {
        let mut message = [0u8; 1024];
        message[..8].copy_from_slice(&n.to_le_bytes());
        wait_for("an offer", || publication.offer(&message).is_ok());
    };
    let number = |message: &[u8]| u64::from_le_bytes(*message.first_chunk().unwrap());
    send(0);
    let recording_id = running.recording(publication.session_id(), publication.position());
    let left = Rc::default();
    let persistent = running.persistent_subscription(recording_id, "aeron:ipc?tether=false", &left);
    let mut received = Vec::new();
    wait_for("the live stream", || {
        persistent
            .poll_messages(|message, _| received.push(number(message)), 10)
            .unwrap();
        persistent.is_live()
    });
    // The witness never reads, so the driver drops it together with the persistent subscription
    let witness = subscription(aeron, c"aeron:ipc?tether=false");
    wait_for("the witness image", || witness.image_count().unwrap() == 1);
    send(1);

    let mut dropped = false;
    wait_for("the last message", || {
        let handler = |message: &[u8], _: &AeronHeader| {
            let n = number(message);
            received.push(n);
            if n == 1 && !dropped {
                dropped = true;
                (2..=LAST).for_each(send);
                wait_for("the drop", || witness.image_count().unwrap() == 0);
                // A round trip to the driver: the client has now handled both drops
                aeron.add_counter(1000, &[], "after the drop", TIMEOUT).unwrap();
            }
        };
        persistent.poll_messages(handler, 10).unwrap();
        received.last() == Some(&LAST)
    });
    assert!(dropped, "the live image never closed during a poll");
    assert_eq!(
        left.get(),
        1,
        "the persistent subscription must lose the live stream once"
    );
    assert_eq!(received, (0..=LAST).collect::<Vec<_>>());
}

// TODO: aeron#2317, the recording ends before the live stream and C stores no reason. Then remove the
// ignore and, if it is in the Rust code, `LIVE_PAST_RECORDING` with its uses and CHANGELOG entry.
#[test]
#[serial]
#[ignore = "waits for Aeron: aeron-io/aeron#2317"]
fn a_persistent_subscription_keeps_the_reason_when_its_recording_ended_before_the_live_stream() {
    let running = Running::start();
    let channel = c"aeron:ipc?term-length=64k";
    let request = running.record(channel, SourceLocation::Local);
    let publication = running
        .aeron
        .add_exclusive_publication(channel, STREAM, TIMEOUT)
        .unwrap();
    let live = subscription(&running.aeron, channel);
    let send_ten = || {
        for _ in 0..10 {
            wait_for("an offer", || publication.offer(&[7; 8]).is_ok());
            live.poll_fragments(|_, _| {}, 10).unwrap();
        }
    };
    send_ten();
    let end = publication.position();
    let recording_id = running.recording(publication.session_id(), end);
    running.archive.stop_recording_subscription(request).unwrap();
    wait_for("the stop position", || {
        running.archive.get_stop_position(recording_id).unwrap() == Some(end)
    });
    send_ten();

    let persistent = running.persistent_subscription(recording_id, "aeron:ipc", &Rc::default());
    wait_for("the subscription to fail", || {
        persistent.poll_messages(|_, _| {}, 100).unwrap();
        live.poll_fragments(|_, _| {}, 10).unwrap();
        persistent.has_failed()
    });
    let (mut code, mut text) = (0, std::ptr::null());
    // SAFETY: the subscription is open, and its message is copied before any other call on it.
    let reason = unsafe {
        let failed = aeron_archive_persistent_subscription_failure_reason(persistent.get_inner(), &mut code, &mut text);
        assert!(failed);
        CStr::from_ptr(text).to_string_lossy().into_owned()
    };
    assert!(
        code == 22 && reason.contains("earlier than last observed live position"),
        "C gives code {code} and reason {reason:?}"
    );
}

// TODO: C does not map the Archive's error number for a replay merge: an unknown recording reads as the
// system error 5. When this passes, remove the ignore, and `SetsAnswerNumber` with `answer_error` in
// code-gen.
#[test]
#[serial]
#[ignore = "Aeron does not map the Archive's error number here"]
fn a_replay_merge_reports_the_archive_error_code() {
    let running = Running::start();
    let [live] = ports(17900);
    let manual = subscription(&running.aeron, c"aeron:udp?control-mode=manual|session-id=5");
    let live = cformat!("aeron:udp?endpoint=localhost:{live}");
    let mut merge = null_mut();
    // SAFETY: the subscription and the Archive outlive the merge, and C copies the texts.
    let made = unsafe {
        aeron_archive_replay_merge_init(
            &mut merge,
            manual.get_inner(),
            running.archive.get_inner(),
            c"aeron:udp?session-id=5".as_ptr(),
            c"aeron:udp?endpoint=localhost:0".as_ptr(),
            live.as_ptr(),
            4242,
            0,
            Aeron::epoch_clock(),
            TIMEOUT.as_millis() as i64,
        )
    };
    assert_eq!(made, 0, "{}", Aeron::errmsg_owned());
    // SAFETY: the merge is open, and C accepts a null work count.
    wait_for("the refusal", || unsafe {
        aeron_archive_replay_merge_do_work(null_mut(), merge) < 0
    });
    // SAFETY: C keeps this thread's error code until the next call that sets one.
    let code = AeronArchiveErrorCode::from_native_code(unsafe { aeron_errcode() });
    // SAFETY: the merge is open, and this is its only close.
    unsafe { aeron_archive_replay_merge_close(merge) };
    assert!(matches!(code, AeronArchiveErrorCode::UnknownRecording), "{code:?}");
}

// TODO: the same for a listing that the Archive refuses while it works on another: C gives the system
// error 1. When this passes, remove the ignore, and `SetsAnswerNumber` on the listings and
// `from_answer_number` in code-gen.
#[test]
#[serial]
#[ignore = "Aeron does not map the Archive's error number here"]
fn a_refused_listing_reports_the_archive_error_code() {
    unsafe extern "C" fn ignore_descriptor(_: *mut aeron_archive_recording_descriptor_t, _: *mut c_void) {}
    let running = Running::start();
    let archive = &running.archive;
    wait_for("the refusal", || {
        // A listing whose reply nobody waits for, so the next one can reach the Archive during it
        let id = archive.next_correlation_id();
        assert!(archive.proxy().list_recordings(id, 0, i32::MAX));
        let mut count = 0;
        // SAFETY: the Archive is open, and C calls the consumer only inside this call.
        unsafe {
            aeron_archive_list_recordings(
                &mut count,
                archive.get_inner(),
                0,
                i32::MAX,
                Some(ignore_descriptor),
                null_mut(),
            ) < 0
        }
    });
    let code = AeronArchiveErrorCode::from_native_code(Aeron::errcode());
    assert!(matches!(code, AeronArchiveErrorCode::ActiveListing), "{code:?}");
}

// TODO: aeron#2314, a closed replay merge keeps its image. Then remove the ignore, and the
// `aeron_image_release` call in `close_replay_merge` with its text in BUILD.md.
#[test]
#[serial]
#[ignore = "waits for Aeron: aeron-io/aeron#2314"]
fn a_closed_replay_merge_releases_its_image() {
    unsafe extern "C" {
        fn aeron_image_refcnt_acquire(image: *mut aeron_image_t) -> i64;
    }
    unsafe extern "C-unwind" fn ignore(_: *mut c_void, _: *const u8, _: usize, _: *mut aeron_header_t) {}

    let running = Running::start();
    let aeron = &running.aeron;
    let [control, recorder, live] = ports(18000);
    let publication = publication(
        aeron,
        &cformat!("aeron:udp?control=localhost:{control}|control-mode=dynamic|term-length=64k"),
    );
    let session_id = publication.session_id();
    let recorded =
        cformat!("aeron:udp?endpoint=localhost:{recorder}|control=localhost:{control}|session-id={session_id}");
    running.record(&recorded, SourceLocation::Remote);
    wait_for("an offer", || publication.offer(&[7; 100]).is_ok());
    let recording_id = running.recording(session_id, publication.position());
    let manual = subscription(
        aeron,
        &cformat!("aeron:udp?control-mode=manual|session-id={session_id}"),
    );

    // C directly: the Rust wrapper releases the image itself
    let mut merge = null_mut();
    let replay = cformat!("aeron:udp?session-id={session_id}");
    let destination = cformat!("aeron:udp?endpoint=localhost:{live}|control=localhost:{control}");
    // SAFETY: the subscription and the Archive client outlive the merge, which only this thread uses
    // and closes once.
    unsafe {
        let started = aeron_archive_replay_merge_init(
            &mut merge,
            manual.get_inner(),
            running.archive.get_inner(),
            replay.as_ptr(),
            c"aeron:udp?endpoint=localhost:0".as_ptr(),
            destination.as_ptr(),
            recording_id,
            0,
            aeron_epoch_clock(),
            10_000,
        );
        assert_eq!(started, 0);
        wait_for("the merge", || {
            assert!(aeron_archive_replay_merge_poll(merge, Some(ignore), null_mut(), 10) >= 0);
            aeron_archive_replay_merge_is_merged(merge)
        });
        assert_eq!(aeron_archive_replay_merge_close(merge), 0);
    }
    let image = manual.image_by_session_id(session_id).unwrap();
    // SAFETY: `image` keeps the native image allocated.
    let references = unsafe { aeron_image_refcnt_acquire(image.get_inner()) };
    assert_eq!(references, 2, "only the subscription and this test hold the image");
}

// TODO: aeron#2313, a refused replay over a response channel leaves its subscription open. Then remove
// the ignore and its "Known issues" entry in CHANGELOG.md.
#[test]
#[serial]
#[ignore = "waits for Aeron: aeron-io/aeron#2313"]
fn a_failed_replay_over_a_response_channel_closes_its_subscription() {
    let running = Running::start();
    let [port] = ports(18100);
    let control = format!("control=localhost:{port}");
    let channel = cformat!("aeron:udp?control-mode=response|{control}");
    let params = AeronArchiveReplayParams::builder().build().unwrap();
    let archive = running.archive.get_inner();
    let mut replay = null_mut();
    // SAFETY: the client, the channel and the parameters live through the call.
    let result =
        unsafe { aeron_archive_replay(&mut replay, archive, 4242, channel.as_ptr(), STREAM, params.get_inner()) };
    assert_eq!(result, -1, "the recording does not exist");
    let code = AeronArchiveErrorCode::from_native_code(Aeron::errcode());
    assert_eq!(
        code,
        AeronArchiveErrorCode::UnknownRecording,
        "{}",
        Aeron::errmsg_owned()
    );

    // The driver shows each open receive channel as a counter
    let counters = running.aeron.counters_reader();
    let open = || {
        let mut open = 0;
        counters.foreach_counter_fn(|_, _, type_id, _, label| {
            open += i32::from(type_id == AERON_COUNTER_RECEIVE_CHANNEL_STATUS_TYPE_ID && label.contains(&control));
        });
        open
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while open() != 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(open(), 0, "the replay subscription is still open");
}

// TODO: aeron#2307, IPC and spy channels report no status. Then remove the ignore, the "Known issues"
// entry in CHANGELOG.md and what `ChannelStatus::NoStatus` says about them.
#[test]
#[serial]
#[ignore = "waits for Aeron: aeron-io/aeron#2307"]
fn ipc_and_spy_channels_report_active() {
    let (aeron, _driver) = driver();
    let [port] = ports(18200);
    let publication = publication(&aeron, c"aeron:ipc");
    let ipc = subscription(&aeron, c"aeron:ipc");
    let spy = subscription(&aeron, &cformat!("aeron-spy:aeron:udp?endpoint=localhost:{port}"));
    let statuses = [publication.channel_status(), ipc.channel_status(), spy.channel_status()];
    assert_eq!(statuses, [ChannelStatus::Active; 3]);
}

// TODO: aeron#2304, a failed connect unmaps `cnc.dat` and keeps its address. Then remove the ignore,
// `init_client` (call `aeron_init`) and its text in BUILD.md.
#[test]
#[serial]
#[ignore = "waits for Aeron: aeron-io/aeron#2304"]
fn a_failed_connect_leaves_no_address_to_unmap_again() {
    // The `cnc.dat` of a driver that never sent a heartbeat
    let dir = std::env::temp_dir().join(format!("ergo-aeron-upstream-cnc-{}", std::process::id()));
    // Its first two fields: the version and the length of the buffer to the driver
    // SAFETY: the call only packs its arguments into an integer.
    let version = unsafe { aeron_semantic_version_compose(0, 2, 0) };
    let mut file = vec![0u8; 8192];
    file[..4].copy_from_slice(&version.to_ne_bytes());
    file[4..8].copy_from_slice(&(1024 + AERON_RB_TRAILER_LENGTH as i32).to_ne_bytes());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("cnc.dat"), file).unwrap();
    let context = AeronContext::new().unwrap();
    context.set_dir(&dir.to_string_lossy().into_c_string()).unwrap();
    context.set_driver_timeout(Duration::from_millis(500)).unwrap();

    let mut client = null_mut();
    // SAFETY: C directly, because the Rust wrapper clears the address itself. No client uses the
    // context, and the address is cleared before the context closes.
    let (result, address) = unsafe {
        let result = aeron_init(&mut client, context.get_inner());
        let address = std::mem::replace(&mut (*context.get_inner()).cnc_map.addr, null_mut());
        (result, address)
    };
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(result < 0, "there is no driver to connect to");
    assert!(address.is_null(), "C kept the address {address:?} of the unmapped file");
}

// TODO: aeron#2306, C looks for an Archive with the ID `AERON_NULL_VALUE` instead of any. Then remove
// the ignore and `find_counter_id_matching` (pass `AERON_NULL_VALUE` to C for `None`).
#[test]
#[serial]
#[ignore = "waits for Aeron: aeron-io/aeron#2306"]
fn a_recording_position_lookup_for_any_archive_finds_one() {
    let (aeron, _driver) = driver();
    let session_id = 17i32;
    // The key as the Archive writes it: recording ID, session ID, length of the source identity (none)
    // and Archive ID
    let mut key = [0u8; 24];
    key[..8].copy_from_slice(&1i64.to_ne_bytes());
    key[8..12].copy_from_slice(&session_id.to_ne_bytes());
    key[16..].copy_from_slice(&5i64.to_ne_bytes());
    let type_id = AERON_COUNTER_ARCHIVE_RECORDING_POSITION_TYPE_ID;
    let counter = aeron.add_counter(type_id, &key, "recording position", TIMEOUT).unwrap();
    let reader = aeron.counters_reader();
    // SAFETY: the client keeps the counters mapped.
    let found = unsafe {
        aeron_archive_recording_pos_find_counter_id_by_session_id(reader.get_inner(), session_id, AERON_NULL_VALUE)
    };
    assert_eq!(found, counter.get_constants().unwrap().counter_id());
}

// TODO: aeron#2318, a destination change sends the handle's own registration ID, and the driver knows a
// shared publication only by the first one. Then remove the ignore.
#[test]
#[serial]
#[ignore = "waits for Aeron: aeron-io/aeron#2318"]
fn a_shared_publication_takes_a_destination_from_its_second_handle() {
    let (aeron, _driver) = driver();
    let [control, destination] = ports(18300);
    let channel = cformat!("aeron:udp?control=localhost:{control}|control-mode=manual");
    let _first = publication(&aeron, &channel);
    let second = publication(&aeron, &channel);
    let destination = cformat!("aeron:udp?endpoint=localhost:{destination}");
    second.add_destination(&destination, TIMEOUT).unwrap();
}

// TODO: aeron#2319, the poll moves its start by one image, so the first busy image after an idle one
// gets its turns too. Then remove the ignore.
#[test]
#[serial]
#[ignore = "waits for Aeron: aeron-io/aeron#2319"]
fn a_subscription_poll_shares_fairly_between_busy_publishers() {
    let (aeron, _driver) = driver();
    let ipc = subscription(&aeron, c"aeron:ipc");
    // One image each, in this order. The first publisher stays idle
    let publishers = [1, 2, 3].map(|images| {
        let publication = aeron.add_exclusive_publication(c"aeron:ipc", STREAM, TIMEOUT).unwrap();
        wait_for("the image", || ipc.image_count().unwrap() == images);
        publication
    });
    for publisher in [1u8, 2] {
        for _ in 0..12 {
            wait_for("an offer", || {
                publishers[usize::from(publisher)].offer(&[publisher]).is_ok()
            });
        }
    }
    let mut received = Vec::new();
    for _ in 0..12 {
        ipc.poll_fragments(|message, _| received.push(message[0]), 1).unwrap();
    }
    let from = |publisher| received.iter().filter(|&&from| from == publisher).count();
    assert_eq!((from(1), from(2)), (6, 6), "messages from each busy publisher");
}
