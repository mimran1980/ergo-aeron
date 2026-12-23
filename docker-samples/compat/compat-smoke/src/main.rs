//! Smoke test for the compat images: starts an embedded media driver, connects a client, sends
//! 1000 messages over `aeron:ipc`, and checks that all of them arrive intact and in order.
//! It also creates an archive context, so the archive client's native library is linked and called.
//!
//! The first line printed is `build=<how Aeron was built or found>`, which the runner checks.

use ergo_aeron::testing::EmbeddedDriver;
use ergo_aeron::*;
use std::error::Error;
use std::time::{Duration, Instant};

const STREAM_ID: i32 = 1001;
const MESSAGES: usize = 1000;
const TIMEOUT: Duration = Duration::from_secs(30);

fn message(index: usize) -> String {
    format!("compat-smoke message {index:04}")
}

fn main() -> Result<(), Box<dyn Error>> {
    println!("build={}", ergo_aeron::BUILD);

    let _archive_context = AeronArchiveContext::new()?;
    let driver = EmbeddedDriver::launch()?;
    let aeron = Aeron::connect_dir(driver.dir())?;
    let subscription = aeron
        .async_add_subscription(AERON_IPC_STREAM, STREAM_ID)?
        .poll_blocking(Duration::from_secs(5))?;
    let publication = aeron
        .async_add_publication(AERON_IPC_STREAM, STREAM_ID)?
        .poll_blocking(Duration::from_secs(5))?;

    let start = Instant::now();
    let (mut sent, mut received, mut corrupt) = (0, 0, 0);
    while received < MESSAGES {
        if start.elapsed() > TIMEOUT {
            return Err(format!("timed out: sent {sent}, received {received} of {MESSAGES}").into());
        }
        if sent < MESSAGES {
            // NotConnected and BackPressured are retried: the image links a moment after the publication
            match publication.offer(message(sent).as_bytes()) {
                Ok(_) => sent += 1,
                Err(e) if e.is_retryable() => {}
                Err(e) => return Err(e.into()),
            }
        }
        // a panic cannot unwind into C, so the handler counts bad messages and the check follows
        subscription.poll_fragments(
            |buffer, _header| {
                if buffer != message(received).as_bytes() {
                    corrupt += 1;
                }
                received += 1;
            },
            10,
        )?;
    }
    if corrupt > 0 {
        return Err(format!("{corrupt} of {MESSAGES} messages differ from what was sent").into());
    }
    println!("ok: {received} messages over aeron:ipc, all intact and in order");
    Ok(())
}
