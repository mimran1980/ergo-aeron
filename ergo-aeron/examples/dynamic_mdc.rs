//! Register a subscriber with a dynamic multi-destination publication.
//! Run `cargo run --example dynamic_mdc`.

// ANCHOR: dynamic_mdc
use ergo_aeron::testing::EmbeddedDriver;
use ergo_aeron::*;
use std::time::{Duration, Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let driver = EmbeddedDriver::launch()?;
    let aeron = Aeron::connect_dir(driver.dir())?;

    let timeout = Duration::from_secs(5);
    let mdc = AeronUriStringBuilder::udp_control("127.0.0.1:20200", ControlMode::Dynamic)?.build()?;
    // Both calls block until the driver answers. That is fine at start-up, before the loop
    let publication = aeron.add_publication(&mdc, 1004, timeout)?;
    let subscription = aeron.add_subscription(
        c"aeron:udp?endpoint=127.0.0.1:20201|control=127.0.0.1:20200",
        1004,
        timeout,
    )?;

    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    while !publication.is_connected() || !subscription.is_connected() {
        if start.elapsed() >= timeout {
            return Err("timed out waiting for the dynamic subscription".into());
        }
        idle.idle(0);
    }
    println!("connected on stream 1004");
    Ok(())
}
// ANCHOR_END: dynamic_mdc
