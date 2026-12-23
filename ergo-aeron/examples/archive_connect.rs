//! Connect to a local Archive that accepts control requests on UDP port 8010.
//! Run `cargo run --example archive_connect` with the Archive and its driver running.

// ANCHOR: connect_archive
use ergo_aeron::*;
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = Aeron::connect_default()?;

    let context = AeronArchiveContext::new()?;
    context.set_aeron(&client)?;
    context.set_control_request_channel(c"aeron:udp?endpoint=localhost:8010")?;
    context.set_control_response_channel(c"aeron:udp?endpoint=localhost:0")?;
    context.set_error_handler(Some(AeronErrorHandlerLogger))?;
    // Blocks until the Archive answers. That is fine at start-up, before your loop
    let archive = context.connect(Duration::from_secs(5))?;

    let client_id = archive.aeron().client_id();
    println!("connected with transport client {client_id}");
    Ok(())
}
// ANCHOR_END: connect_archive
