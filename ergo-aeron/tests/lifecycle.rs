//! Native lifetime tests. These also run under Valgrind without a Java archive.
use ergo_aeron::testing::EmbeddedDriver;
use ergo_aeron::*;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

fn driver() -> EmbeddedDriver {
    // Parallel tests can read the same nano clock value, so the counter keeps directories apart
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    EmbeddedDriver::launch_with(move |context| {
        let directory = std::env::temp_dir().join(format!(
            "ergo-aeron-lifecycle-{}-{}-{id}",
            std::process::id(),
            Aeron::nano_clock()
        ));
        context.set_dir(&directory.to_string_lossy().into_c_string())?;
        Ok(())
    })
    .unwrap()
}

#[test]
fn deleting_proxy_does_not_close_its_separately_owned_publication() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let publication = client
        .add_exclusive_publication(c"aeron:ipc", 87201, Duration::from_secs(10))
        .unwrap();
    let context = AeronArchiveContext::new().unwrap();
    context.set_aeron(&client).unwrap();
    let proxy = AeronArchiveProxy::new(&context, &publication, 1).unwrap();
    proxy.delete().unwrap();
    // The conductor takes commands in order, so after this one it has reclaimed a publication
    // that the proxy wrongly closed
    client
        .add_publication(c"aeron:ipc", 87204, Duration::from_secs(10))
        .unwrap();
    assert!(!publication.is_closed());
    assert!(publication.position() >= 0);
    assert_eq!(publication.get_constants().unwrap().stream_id(), 87201);
    drop(publication);
}

#[test]
fn completed_registration_invalidates_aliases_and_keeps_client_alive() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let pending = client.async_add_publication(c"aeron:ipc", 87202).unwrap();
    let alias = pending.clone();
    let _registration_id = pending.get_registration_id();
    let publication = pending.poll_blocking(Duration::from_secs(10)).unwrap();
    assert!(alias.poll().unwrap().is_none());
    alias.cancel().unwrap();
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| alias.get_registration_id())).is_err());
    drop(client);
    drop(alias);
    drop(pending);
    std::thread::sleep(Duration::from_millis(100));
    assert!(!publication.is_closed());
    assert_eq!(publication.get_constants().unwrap().stream_id(), 87202);
}

#[test]
fn cancelled_registration_cannot_be_polled_or_read_again() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let pending = client.async_add_publication(c"aeron:ipc", 87203).unwrap();
    let alias = pending.clone();
    pending.cancel().unwrap();
    assert!(alias.poll().unwrap().is_none());
    alias.cancel().unwrap();
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| alias.get_registration_id())).is_err());
}

/// A client that soon sees its driver stop, and a flag that is set once C has closed the client.
fn watched_client(driver: &EmbeddedDriver, invoker: bool) -> (Aeron, Arc<AtomicBool>) {
    let context = AeronContext::new().unwrap();
    context.set_dir(&driver.dir().into_c_string()).unwrap();
    // Well above the driver's 1 s heartbeat interval. A driver that stops says so, which the client
    // sees at its next keepalive.
    context.set_driver_timeout_ms(5_000).unwrap();
    context.set_keepalive_interval_ns(50_000_000).unwrap();
    // SAFETY: the test thread makes every client call and drops the client.
    unsafe { context.set_use_conductor_agent_invoker(invoker).unwrap() };
    let closed = Arc::new(AtomicBool::new(false));
    let on_close = closed.clone();
    context
        .set_on_close_client(Some(move || on_close.store(true, Ordering::SeqCst)))
        .unwrap();
    let client = Aeron::new(&context).unwrap();
    client.start().unwrap();
    (client, closed)
}

fn wait_until_closed(client: &Aeron, invoker: bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !client.is_closed() {
        assert!(Instant::now() < deadline, "the client outlived its driver");
        if invoker {
            let _ = client.main_do_work();
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A request still pending when the driver dies must not keep the client open once both drop.
#[test]
fn a_request_pending_when_the_driver_dies_does_not_keep_its_client() {
    let driver = driver();
    let (client, closed) = watched_client(&driver, false);
    let pending = client.async_add_publication(c"aeron:ipc", 87208).unwrap();
    driver.stop().unwrap();
    wait_until_closed(&client, false);
    drop(pending);
    drop(client);
    assert!(closed.load(Ordering::SeqCst), "aeron_close never ran");
}

/// As above for every kind of request, all sent after the driver stopped, so that none of them is
/// ever answered. The invoker client sees the loss only when the test runs its conductor.
#[test]
fn requests_a_lost_driver_never_answers_do_not_keep_their_client() {
    let driver = driver();
    let (client, closed) = watched_client(&driver, true);
    driver.stop().unwrap();
    let publication = client.async_add_publication(c"aeron:ipc", 87209).unwrap();
    let requests = (
        client.async_add_exclusive_publication(c"aeron:ipc", 87209).unwrap(),
        client.async_add_subscription(c"aeron:ipc", 87209).unwrap(),
        client.async_add_counter(901, b"key", "counter").unwrap(),
        client.async_add_static_counter(902, b"key", "static", 87209).unwrap(),
        client.async_next_session_id(87209).unwrap(),
    );
    wait_until_closed(&client, true);
    // C refuses to cancel on a closed client. The request must let go of the client all the same.
    assert!(publication.cancel().is_err());
    drop(publication);
    drop(requests);
    assert!(!closed.load(Ordering::SeqCst));
    drop(client);
    assert!(closed.load(Ordering::SeqCst), "aeron_close never ran");
}

/// C leaves a static counter open when it closes a client whose driver died, so the counter closes
/// itself on a client that refuses. It must not keep that client.
#[test]
fn a_static_counter_open_when_the_driver_dies_does_not_keep_its_client() {
    let driver = driver();
    let (client, closed) = watched_client(&driver, false);
    let counter = client
        .add_static_counter(903, b"key", "static", 87210, Duration::from_secs(10))
        .unwrap();
    driver.stop().unwrap();
    wait_until_closed(&client, false);
    drop(counter);
    assert!(!closed.load(Ordering::SeqCst));
    drop(client);
    assert!(closed.load(Ordering::SeqCst), "aeron_close never ran");
}

#[test]
fn terminal_destination_poll_invalidates_all_aliases() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let publication = client
        .add_publication(c"aeron:udp?control-mode=manual", 87204, Duration::from_secs(10))
        .unwrap();
    let destination = publication
        .async_add_destination(c"aeron:udp?endpoint=127.0.0.1:29804")
        .unwrap();
    let alias = destination.clone();
    let deadline = Instant::now() + Duration::from_secs(10);
    while destination.poll().unwrap().is_none() {
        assert!(Instant::now() < deadline, "destination registration timed out");
        std::thread::yield_now();
    }
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| alias.get_registration_id())).is_err());
    // C freed the operation, so no alias reads it again
    assert_eq!(alias.poll().unwrap(), None);
}

fn persistent_context(client: &Aeron, archive: &AeronArchiveContext) -> AeronArchivePersistentSubscriptionContext {
    let context = AeronArchivePersistentSubscriptionContext::new().unwrap();
    context.set_aeron(client).unwrap();
    context.set_archive_context(archive).unwrap();
    context.set_live_channel(c"aeron:ipc").unwrap();
    context.set_live_stream_id(87205).unwrap();
    context.set_replay_channel(c"aeron:ipc").unwrap();
    context.set_replay_stream_id(87206).unwrap();
    context.set_recording_id(0).unwrap();
    context
}

#[test]
fn persistent_subscription_retains_context_client_and_listener() {
    struct Listener(Rc<()>);
    impl PersistentSubscriptionListener for Listener {
        fn on_live_left(&self) {
            std::hint::black_box(&self.0);
        }
    }
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let archive = AeronArchiveContext::new().unwrap();
    archive.set_aeron(&client).unwrap();
    let context = persistent_context(&client, &archive);
    let alias = context.clone();
    let capture = Rc::new(());
    let weak = Rc::downgrade(&capture);
    let subscription = AeronArchivePersistentSubscription::create(context, Some(Box::new(Listener(capture)))).unwrap();
    // The subscription holds its own copy of the Archive context
    archive.set_message_timeout_ns(100).unwrap();
    // A refused second subscription must not replace the listener that the first one calls
    alias.set_archive_context(&archive).unwrap();
    let refused = Some(Box::new(Listener(Rc::new(()))) as Box<dyn PersistentSubscriptionListener>);
    assert!(AeronArchivePersistentSubscription::create(alias.clone(), refused).is_err());
    drop(client);
    drop(archive);
    subscription.poll_messages(|_, _| {}, 10).unwrap();
    drop(subscription);
    // Native subscription cleanup must leave the context and its counters live.
    assert!(alias.get_state_counter().is_some());
    assert!(weak.upgrade().is_some());
    drop(alias);
    assert!(weak.upgrade().is_none());
}

/// Closing the context closes the counters that C made on the client it replaced, so that client
/// must stay open until then
#[test]
fn a_persistent_context_keeps_the_client_it_replaces() {
    let driver = driver();
    let capture = Arc::new(());
    let old_client_is_open = Arc::downgrade(&capture);
    let old_context = AeronContext::new().unwrap();
    old_context.set_dir(&driver.dir().into_c_string()).unwrap();
    old_context
        .set_error_handler(Some(move |_: i32, _: &str| {
            std::hint::black_box(&capture);
        }))
        .unwrap();
    let old_client = Aeron::new(&old_context).unwrap();
    old_client.start().unwrap();
    let old_archive = AeronArchiveContext::new().unwrap();
    old_archive.set_aeron(&old_client).unwrap();
    let context = persistent_context(&old_client, &old_archive);
    let alias = context.clone();
    let subscription = AeronArchivePersistentSubscription::create(context, None).unwrap();

    let new_client = Aeron::connect_dir(driver.dir()).unwrap();
    let new_archive = AeronArchiveContext::new().unwrap();
    new_archive.set_aeron(&new_client).unwrap();
    alias.set_aeron(&new_client).unwrap();
    alias.set_archive_context(&new_archive).unwrap();
    drop((old_context, old_client, old_archive));
    subscription.poll_messages(|_, _| {}, 10).unwrap();
    drop(subscription);
    assert!(old_client_is_open.upgrade().is_some());
    drop(alias);
    assert!(old_client_is_open.upgrade().is_none());
}

#[test]
fn one_archive_context_configures_several_persistent_subscriptions() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let archive = AeronArchiveContext::new().unwrap();
    archive.set_aeron(&client).unwrap();
    let first = AeronArchivePersistentSubscription::create(persistent_context(&client, &archive), None).unwrap();
    archive.set_message_timeout_ns(123).unwrap();
    let second = AeronArchivePersistentSubscription::create(persistent_context(&client, &archive), None).unwrap();
    first.poll_messages(|_, _| {}, 10).unwrap();
    second.poll_messages(|_, _| {}, 10).unwrap();
}

#[test]
fn archive_connect_rejects_missing_client_without_starting_native_connect() {
    let context = AeronArchiveContext::new().unwrap();
    assert!(context.async_connect().is_err());
    // The rejected call must leave the context configurable.
    context.set_control_request_channel(c"aeron:ipc").unwrap();
}

#[test]
fn persistent_subscription_keeps_parents_after_all_external_owners_drop() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let archive = AeronArchiveContext::new().unwrap();
    archive.set_aeron(&client).unwrap();
    let capture = Rc::new(());
    let weak = Rc::downgrade(&capture);
    archive
        .set_error_handler(Some(move |_: i32, _: &str| {
            std::hint::black_box(&capture);
        }))
        .unwrap();
    let context = persistent_context(&client, &archive);
    let subscription = AeronArchivePersistentSubscription::create(context, None).unwrap();
    drop(client);
    drop(archive);
    assert!(weak.upgrade().is_some());
    subscription.poll_messages(|_, _| {}, 10).unwrap();
    drop(subscription);
    assert!(weak.upgrade().is_none());
}

#[test]
fn failed_persistent_creation_preserves_listener_and_releases_configuration() {
    struct Listener(Rc<()>);
    impl PersistentSubscriptionListener for Listener {
        fn on_live_left(&self) {
            std::hint::black_box(&self.0);
        }
    }
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let archive = AeronArchiveContext::new().unwrap();
    archive.set_aeron(&client).unwrap();
    let context = AeronArchivePersistentSubscriptionContext::new().unwrap();
    context.set_aeron(&client).unwrap();
    context.set_archive_context(&archive).unwrap();
    // Omit the required channel configuration to test initialization failure.
    let alias = context.clone();
    let capture = Rc::new(());
    let weak = Rc::downgrade(&capture);
    assert!(AeronArchivePersistentSubscription::create(context, Some(Box::new(Listener(capture)))).is_err());
    assert!(weak.upgrade().is_some());
    alias.set_live_stream_id(87207).unwrap();
    archive.set_message_timeout_ns(123).unwrap();
    drop(alias);
    assert!(weak.upgrade().is_none());
}

#[test]
fn borrowed_persistent_context_rejects_dependencies_without_panicking() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let archive = AeronArchiveContext::new().unwrap();
    archive.set_aeron(&client).unwrap();
    let owned = AeronArchivePersistentSubscriptionContext::new().unwrap();
    // SAFETY: owned outlives every use of this borrowed handle.
    let borrowed = unsafe { AeronArchivePersistentSubscriptionContext::from_ptr(owned.get_inner()) };
    for result in [borrowed.set_aeron(&client), borrowed.set_archive_context(&archive)] {
        let err = result.unwrap_err();
        assert!(
            err.message().is_some_and(|m| m.contains("requires owning storage")),
            "{err:?}"
        );
    }
    owned.set_aeron(&client).unwrap();
    owned.set_archive_context(&archive).unwrap();
}

#[test]
fn archive_connect_times_out_when_no_archive_answers() {
    let driver = driver();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let started = Instant::now();
    let result = AeronArchive::connect(
        &client,
        "aeron:udp?endpoint=localhost:9",
        "aeron:udp?endpoint=localhost:0",
        None,
        Duration::from_millis(200),
    );
    assert!(result.is_err());
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(AeronArchive::connect(&client, "not-a-uri", "aeron:ipc", None, Duration::from_millis(200)).is_err());
}

#[test]
fn archive_error_display_names_the_code_and_message() {
    let err = AeronArchiveError {
        code: AeronArchiveErrorCode::from_code(5),
        message: "no such recording".into(),
    };
    let text = err.to_string();
    assert!(text.starts_with("archive error "), "{text}");
    assert!(text.ends_with(": no such recording"), "{text}");
}
