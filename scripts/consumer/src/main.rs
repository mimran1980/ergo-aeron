//! What a crates.io user's first program does with each feature set: call the client, and with
//! `archive` or `media-driver` the component as well. Run by `scripts/check-consumer.sh`.

use ergo_aeron::*;
use std::error::Error;

fn main() -> Result<(), Box<dyn Error>> {
    println!("build={BUILD}");
    println!("version={}", Aeron::version_full());
    let _context = AeronContext::new()?;
    #[cfg(feature = "archive")]
    archive()?;
    #[cfg(feature = "media-driver")]
    media_driver()?;
    Ok(())
}

/// A registry install has no Aeron tree, so the helper must take its jar from the variable the
/// script sets, without touching the checkout path compiled into it.
#[cfg(feature = "archive")]
fn archive() -> Result<(), Box<dyn Error>> {
    let _context = AeronArchiveContext::new()?;
    let jar = testing::EmbeddedArchiveMediaDriverProcess::aeron_all_jar()?;
    let supplied = std::env::var_os("ERGO_AERON_ARCHIVE_JAR").ok_or("ERGO_AERON_ARCHIVE_JAR is not set")?;
    if jar != std::path::Path::new(&supplied) {
        return Err(format!("the helper resolved {}, not the supplied jar", jar.display()).into());
    }
    println!("archive jar={}", jar.display());
    Ok(())
}

/// Embeds the driver, connects, and sends messages over `aeron:ipc` until all of them arrive.
#[cfg(feature = "media-driver")]
fn media_driver() -> Result<(), Box<dyn Error>> {
    use std::time::{Duration, Instant};

    const STREAM_ID: i32 = 1001;
    const MESSAGES: usize = 100;

    let driver = testing::EmbeddedDriver::launch()?;
    let aeron = Aeron::connect_dir(driver.dir())?;
    let subscription = aeron
        .async_add_subscription(AERON_IPC_STREAM, STREAM_ID)?
        .poll_blocking(Duration::from_secs(5))?;
    let publication = aeron
        .async_add_publication(AERON_IPC_STREAM, STREAM_ID)?
        .poll_blocking(Duration::from_secs(5))?;

    let deadline = Instant::now() + Duration::from_secs(30);
    let (mut sent, mut received) = (0, 0);
    while received < MESSAGES {
        if Instant::now() > deadline {
            return Err(format!("timed out: sent {sent}, received {received} of {MESSAGES}").into());
        }
        if sent < MESSAGES {
            // NotConnected and BackPressured are retried: the image links a moment after the publication
            match publication.offer(b"consumer") {
                Ok(_) => sent += 1,
                Err(e) if e.is_retryable() => {}
                Err(e) => return Err(e.into()),
            }
        }
        subscription.poll_fragments(|_buffer, _header| received += 1, 10)?;
    }
    println!("ok: {received} messages over aeron:ipc");
    Ok(())
}
