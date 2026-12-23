use ergo_aeron::{Aeron, AeronContext, IntoCString, logbuffer, testing::EmbeddedDriver};
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn static_counter_survives_its_client() -> TestResult {
    let driver = EmbeddedDriver::launch()?;
    let timeout = Duration::from_secs(3);
    let id = {
        let client = Aeron::connect_dir(driver.dir())?;
        let counter = client.add_static_counter(901, b"gw", "progress", 7123, timeout)?;
        let id = counter.counter_id()?;
        client
            .counters_reader()
            .addr_atomic(id)
            .store(37, std::sync::atomic::Ordering::Release);
        id
    };
    let client = Aeron::connect_dir(driver.dir())?;
    let counters = client.counters_reader();
    assert_eq!(counters.find_by_type_id_and_registration_id(901, 7123), Some(id));
    assert_eq!(counters.find_by_type_id_and_registration_id(901, 7124), None);
    // The key of this counter is the application's own, so it is no stream key
    assert_eq!(counters.find_by_stream_registration_id(901, 7123), None);
    assert_eq!(client.counters_reader().get_counter_value(id)?, 37);
    let request = client.async_add_static_counter(901, b"gw", "progress", 7123)?;
    request.cancel()?;
    let counter = client.add_static_counter(901, b"gw", "progress", 7123, timeout)?;
    assert_eq!(counter.counter_id()?, id);
    Ok(())
}

#[test]
fn next_session_id_waits_for_the_conductor() -> TestResult {
    let driver = EmbeddedDriver::launch()?;
    let context = AeronContext::new()?;
    context.set_dir(&driver.dir().into_c_string())?;
    // SAFETY: only this thread drives the conductor and owns the client.
    unsafe { context.set_use_conductor_agent_invoker(true)? };
    let client = Aeron::new(&context)?;
    client.start()?;
    let mut ids = Vec::new();
    for _ in 0..2 {
        let request = client.async_next_session_id(77)?;
        assert_eq!(request.poll()?, None);
        let start = Instant::now();
        loop {
            client.main_do_work()?;
            if let Some(id) = request.poll()? {
                ids.push(id);
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::yield_now();
        }
    }
    assert_ne!(ids[0], ids[1]);
    Ok(())
}

#[test]
fn positions_round_trip_across_term_id_wrap() {
    let initial = i32::MAX;
    let position = logbuffer::compute_position(i32::MIN, 64, 16, initial);
    assert_eq!(position, 65_600);
    assert_eq!(logbuffer::compute_term_begin_position(i32::MIN, 16, initial), 65_536);
    assert_eq!(
        logbuffer::compute_term_id_from_position(position, 16, initial),
        i32::MIN
    );
    assert_eq!(logbuffer::compute_term_offset_from_position(position, 16), 64);
}
