//! Run the media driver on the calling thread in Aeron's default directory.
//! Start `cargo run --example standalone_driver`, then run `cargo run --example ipc_hello`
//! in another terminal.

// ANCHOR: standalone_driver
use ergo_aeron::{AeronDriver, AeronDriverContext, AeronThreadingMode};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let context = AeronDriverContext::new()?;
    context.set_threading_mode(AeronThreadingMode::Shared)?;
    let driver = AeronDriver::new(&context)?.start_manual()?;
    println!("media driver running in {}", context.get_dir_owned());
    loop {
        driver.idle(driver.do_work()?);
    }
}
// ANCHOR_END: standalone_driver
