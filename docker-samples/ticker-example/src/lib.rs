//! The writer and reader share a driver directory and an Archive.
use ergo_aeron::*;
use signal_hook::consts::{SIGINT, SIGQUIT, SIGTERM};
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

// Prices on this stream, the replay on the next. The Archive itself uses 10, 20 and 30, and reads
// its own IPC control messages on 10.
pub const STREAM: i32 = 1001;
pub const BATCH: u64 = 1000;
pub const TIMEOUT: Duration = Duration::from_secs(5);

pub fn price(buffer: &mut String, seq: u64) -> std::fmt::Result {
    buffer.clear();
    let cents = 10000 + seq % 100;
    write!(buffer, r#"{{"symbol":"ABC","seq":{seq},"cents":{cents}}}"#)
}

pub fn shutdown_flag() -> std::io::Result<Arc<AtomicBool>> {
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGTERM, SIGQUIT] {
        signal_hook::flag::register(signal, stop.clone())?;
    }
    Ok(stop)
}

// The C contexts read AERON_DIR and the Archive control channels from the environment.
fn connect() -> Result<(AeronArchive, Aeron), AeronCError> {
    let context = AeronContext::new()?;
    // Notice a dead driver in 2 seconds, not the default 10.
    context.set_driver_timeout(Duration::from_secs(2))?;
    let client = Aeron::new(&context)?;
    client.start()?;
    let archive = AeronArchiveContext::new()?;
    archive.set_aeron(&client)?;
    archive.set_message_timeout(TIMEOUT)?;
    Ok((archive.connect(TIMEOUT)?, client))
}

pub fn archive_connect(stop: &AtomicBool) -> Result<Option<(AeronArchive, Aeron)>, AeronCError> {
    let start = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        match connect() {
            Ok(pair) => return Ok(Some(pair)),
            Err(e) if start.elapsed() < Duration::from_secs(30) => {
                eprintln!("waiting for the Archive, retrying after {e}");
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}
