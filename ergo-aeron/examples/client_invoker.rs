//! Drive the client conductor on the calling thread.
//! Start `cargo run -p ergo-aeron-driver --bin media_driver` first, then
//! run `cargo run --example client_invoker` in another terminal.

// ANCHOR: run_invoker
use ergo_aeron::prelude::*;

fn main() -> Result<(), AeronCError> {
    let context = AeronContext::new()?;
    // SAFETY: This thread alone drives the conductor and handles all registrations and final drops.
    unsafe { context.set_use_conductor_agent_invoker(true)? };
    let client = Aeron::new(&context)?;
    client.start()?;
    loop {
        let work = client.main_do_work()?;
        if work == 0 {
            client.check_open()?;
        }
        client.main_idle_strategy(work);
    }
}
// ANCHOR_END: run_invoker
