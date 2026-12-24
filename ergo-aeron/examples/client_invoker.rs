//! Drive the client conductor on the calling thread, in the loop that polls.
//! Start `cargo run -p ergo-aeron-driver --bin media_driver` first, then
//! run `cargo run --example client_invoker` in another terminal. It ends once
//! `cargo run --example ipc_hello` in a third one has sent it a message.

// ANCHOR: run_invoker
use ergo_aeron::prelude::*;
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let context = AeronContext::new()?;
    // SAFETY: This thread alone drives the conductor and handles all registrations and final drops.
    unsafe { context.set_use_conductor_agent_invoker(true)? };
    let client = Aeron::new(&context)?;
    client.start()?;
    let subscription = client.add_subscription(c"aeron:ipc", 123, Duration::from_secs(5))?;

    let mut idle = BusySpinIdleStrategy::new();
    let mut received = 0;
    while received == 0 {
        let fragments = subscription.poll_fragments(|_message, _header| received += 1, 10)?;
        let work = fragments + client.main_do_work()?;
        if work == 0 {
            client.check_open()?;
        }
        idle.idle(work);
    }
    println!("received {received} messages");
    Ok(())
}
// ANCHOR_END: run_invoker
