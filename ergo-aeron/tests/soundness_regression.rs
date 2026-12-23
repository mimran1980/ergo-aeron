use ergo_aeron::*;
use std::time::Duration;

#[test]
fn retained_archive_context_survives_close_and_final_clone_drop() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let root = std::env::temp_dir().join(format!(
        "ergo-aeron-retained-context-{}-{}",
        std::process::id(),
        Aeron::nano_clock()
    ));
    let [request, events] = testing::find_unused_udp_ports(19000).ok_or("no free UDP ports")?;
    let driver = testing::EmbeddedArchiveMediaDriverProcess::start_in(
        &root,
        &root,
        &format!("aeron:udp?endpoint=localhost:{request}"),
        "aeron:udp?endpoint=localhost:0",
        &format!("aeron:udp?endpoint=localhost:{events}"),
    )?;
    let (ready, client) = driver.archive_connect()?;
    let context = driver.archive_context(&client)?;
    let calls = Arc::new(AtomicUsize::new(0));
    let weak = Arc::downgrade(&calls);
    let capture = calls.clone();
    context.set_error_handler(Some(move |_, _: &str| {
        capture.fetch_add(1, Ordering::Relaxed);
    }))?;
    let connecting = context.async_connect()?;
    context.set_error_handler::<fn(i32, &str)>(None)?;
    let archive = connecting.poll_blocking(Duration::from_secs(60))?;
    let retained_client = archive.aeron_owned().ok_or("connected archive holds its client")?;
    let retained_client_clone = retained_client.clone();
    let retained = archive.retain_archive_context()?;
    let clone = retained.clone();
    assert_eq!(retained.as_ref().get_inner(), clone.as_ref().get_inner());
    assert_eq!(retained.as_ref().get_inner(), archive.get_archive_context().get_inner());
    assert_eq!(std::mem::size_of_val(&retained), 2 * std::mem::size_of::<usize>());
    archive.close()?;
    assert_eq!(retained_client.client_id(), client.client_id());
    drop(retained_client);
    assert_eq!(retained_client_clone.get_inner(), client.get_inner());
    drop(retained_client_clone);
    drop(context);
    drop(calls);
    assert!(weak.upgrade().is_some());
    let nested_client = retained.as_ref().get_aeron().unwrap();
    assert_eq!(nested_client.get_inner(), client.get_inner());
    // Calls the handler that a context has, as C does for an error from the Archive
    let run_handler = |context: *mut bindings::aeron_archive_context_t| {
        // SAFETY: the context is live and has a handler, and C only reads the text.
        unsafe { bindings::aeron_archive_context_invoke_error_handler(context, 1, 0, c"test".as_ptr()) };
    };
    run_handler(retained.as_ref().get_inner());
    assert_eq!(weak.upgrade().unwrap().load(Ordering::Relaxed), 1);
    drop(retained);
    assert!(weak.upgrade().is_some());
    run_handler(clone.as_ref().get_inner());
    assert_eq!(weak.upgrade().unwrap().load(Ordering::Relaxed), 2);
    drop(clone);
    assert!(weak.upgrade().is_none());
    drop(connecting);
    drop(ready);
    drop(client);
    drop(driver);
    std::fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn owned_channel_getter_keeps_its_snapshot_after_reconfiguration() {
    let context = AeronArchiveContext::new().unwrap();
    context.set_control_request_channel(c"aeron:ipc").unwrap();
    let first = context.get_control_request_channel_owned();
    context
        .set_control_request_channel(c"aeron:udp?endpoint=localhost:12345")
        .unwrap();
    assert_eq!(first, "aeron:ipc");
    assert_eq!(
        context.get_control_request_channel_owned(),
        "aeron:udp?endpoint=localhost:12345"
    );
}

#[test]
fn an_archive_context_never_closes_the_client_it_uses() {
    let driver = ergo_aeron::testing::EmbeddedDriver::launch().unwrap();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let context = AeronArchiveContext::new().unwrap();
    assert!(context.get_aeron().is_none());
    context.set_aeron(&client).unwrap();
    assert_eq!(context.get_aeron().unwrap().get_inner(), client.get_inner());
    assert!(!context.get_owns_aeron_client());
    drop(context);
    assert!(!client.is_closed());
}

/// C runs the context's idle strategy between two attempts to send, and does not check that there is
/// one. A new context has none, and neither has one whose strategy was taken away
#[test]
fn a_proxy_waits_with_the_default_strategy_when_the_context_has_none() -> Result<(), Box<dyn std::error::Error>> {
    let driver = ergo_aeron::testing::EmbeddedDriver::launch()?;
    let client = Aeron::connect_dir(driver.dir())?;
    let timeout = Duration::from_secs(5);
    let channel = c"aeron:ipc?term-length=64k";
    let _nobody_polls_it = client.add_subscription(channel, 87124, timeout)?;
    let publication = client.add_exclusive_publication(channel, 87124, timeout)?;
    let context = AeronArchiveContext::new()?;
    let proxy = AeronArchiveProxy::new(&context, &publication, 3)?;
    let start = std::time::Instant::now();
    while !publication.is_connected() && start.elapsed() < timeout {
        std::thread::yield_now();
    }
    // Fills the term, until the publication refuses every attempt
    while proxy.get_start_position(1, 1) {}
    assert!(
        Aeron::errmsg_owned().contains("too many retries"),
        "{}",
        Aeron::errmsg_owned()
    );

    context.set_idle_strategy(Some(|_: i32| {}))?;
    assert!(!proxy.get_start_position(1, 1));
    context.set_idle_strategy(None::<fn(i32)>)?;
    assert!(!proxy.get_start_position(1, 1));
    Ok(())
}

#[test]
fn deleting_one_proxy_clone_keeps_the_other_usable() {
    let driver = ergo_aeron::testing::EmbeddedDriver::launch().unwrap();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let publication = client
        .add_exclusive_publication(c"aeron:ipc?term-length=64k", 87123, Duration::from_secs(5))
        .unwrap();
    let context = AeronArchiveContext::new().unwrap();
    context.set_aeron(&client).unwrap();
    let proxy = AeronArchiveProxy::new(&context, &publication, 1).unwrap();
    let remaining = proxy.clone();
    proxy.delete().unwrap();
    remaining.set_control_session_id(42).unwrap();
    drop(remaining);
}

#[test]
fn unset_persistent_subscription_counters_are_none() {
    assert_eq!(
        std::mem::size_of::<Option<Ref<'_, AeronCounter>>>(),
        std::mem::size_of::<usize>()
    );
    let context = AeronArchivePersistentSubscriptionContext::new().unwrap();
    assert!(context.get_state_counter().is_none());
    assert!(context.get_join_difference_counter().is_none());
    assert!(context.get_live_left_counter().is_none());
    assert!(context.get_live_joined_counter().is_none());
}

/// Keeps an image whose stream ends, and calls `check` in both states of it. Aeron closes the image
/// first. It takes the subscription away only after the program has polled that subscription again
fn check_an_image_that_has_ended(client: &Aeron, stream_id: i32, check: impl Fn(&AeronImage)) {
    let timeout = Duration::from_secs(5);
    let subscription = client.add_subscription(AERON_IPC_STREAM, stream_id, timeout).unwrap();
    let publication = client.add_publication(AERON_IPC_STREAM, stream_id, timeout).unwrap();
    let start = std::time::Instant::now();
    let image = loop {
        if let Some(image) = subscription.image_at_index(0) {
            break image;
        }
        assert!(start.elapsed() < timeout, "no image");
        std::thread::sleep(Duration::from_millis(1));
    };
    assert!(image.get_constants().unwrap().subscription().is_some());
    drop(publication);
    let detached = || {
        // SAFETY: the image is retained, and C fills the whole value.
        unsafe {
            let mut constants = std::mem::zeroed();
            assert_eq!(bindings::aeron_image_constants(image.get_inner(), &mut constants), 0);
            constants.subscription.is_null()
        }
    };
    while !image.is_closed() {
        assert!(start.elapsed() < timeout, "the image stays open");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!detached(), "nothing has polled the subscription");
    check(&image);
    while !detached() {
        subscription.poll_fragments(|_, _| {}, 1).unwrap();
        assert!(start.elapsed() < timeout, "the image keeps its subscription");
        std::thread::sleep(Duration::from_millis(1));
    }
    check(&image);
}

#[test]
fn rejecting_an_image_that_has_ended_is_an_error() {
    let driver = testing::EmbeddedDriver::launch().unwrap();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    check_an_image_that_has_ended(&client, 1201, |image| {
        let error = image.reject(c"late").unwrap_err();
        assert!(error.to_string().contains("the image has ended"), "{error}");
    });
}

#[test]
fn an_image_that_has_ended_has_no_subscription() {
    let driver = testing::EmbeddedDriver::launch().unwrap();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    check_an_image_that_has_ended(&client, 1202, |image| {
        let constants = image.get_constants().unwrap();
        assert!(constants.subscription().is_none());
        assert!(constants.term_buffer_length() > 0);
    });
}

#[test]
fn rejecting_a_live_image_ends_it() {
    let driver = testing::EmbeddedDriver::launch().unwrap();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let timeout = Duration::from_secs(5);
    let subscription = client.add_subscription(AERON_IPC_STREAM, 1203, timeout).unwrap();
    let _publication = client.add_publication(AERON_IPC_STREAM, 1203, timeout).unwrap();
    let start = std::time::Instant::now();
    let image = loop {
        if let Some(image) = subscription.image_at_index(0) {
            break image;
        }
        assert!(start.elapsed() < timeout, "no image");
        std::thread::sleep(Duration::from_millis(1));
    };
    image.reject(c"unwanted").unwrap();
    while !image.is_closed() {
        assert!(start.elapsed() < timeout, "the driver kept the image");
        std::thread::sleep(Duration::from_millis(1));
    }
}
