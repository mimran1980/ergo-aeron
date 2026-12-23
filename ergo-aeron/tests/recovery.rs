//! Closing handles after the media driver has gone, as a service does before it reconnects.
use ergo_aeron::testing::EmbeddedDriver;
use ergo_aeron::*;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);

#[test]
fn close_handlers_run_when_the_driver_has_already_gone() {
    let driver = EmbeddedDriver::launch().unwrap();
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let subscription = client.add_subscription(c"aeron:ipc", 1, TIMEOUT).unwrap();
    let publication = client.add_publication(c"aeron:ipc", 1, TIMEOUT).unwrap();
    let exclusive = client.add_exclusive_publication(c"aeron:ipc", 1, TIMEOUT).unwrap();
    let counter = client.add_counter(1001, &[], "recovery", TIMEOUT).unwrap();
    driver.stop().unwrap();
    let deadline = Instant::now() + 2 * TIMEOUT;
    // The client marks itself closed before its handles
    while !(client.is_closed()
        && subscription.is_closed()
        && publication.is_closed()
        && exclusive.is_closed()
        && counter.is_closed())
    {
        assert!(Instant::now() < deadline, "the client did not notice the driver stop");
        std::thread::sleep(Duration::from_millis(5));
    }

    let (sender, closed) = mpsc::channel();
    let notify = |name: &'static str| {
        let sender = sender.clone();
        SharedHandler::new_shared(move || sender.send(name).unwrap())
    };
    subscription.close_with_handler(Some(&notify("subscription"))).unwrap();
    publication.close_with_handler(Some(&notify("publication"))).unwrap();
    exclusive.close_with_handler(Some(&notify("exclusive"))).unwrap();
    counter.close_with_handler(Some(&notify("counter"))).unwrap();
    // The application waits for these before it drops the client and reconnects
    for expected in ["subscription", "publication", "exclusive", "counter"] {
        assert_eq!(closed.recv_timeout(Duration::from_secs(2)), Ok(expected));
    }
    drop(client);
    assert!(closed.try_recv().is_err(), "a handler ran twice");
}
