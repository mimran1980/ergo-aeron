//! # Basic pub/sub
//!
//! One process publishes and subscribes on an IPC stream through an embedded media driver.
//! Messages are 1 MiB, larger than the MTU, so the subscriber reassembles them with a
//! fragment assembler.
//!
//! ```bash
//! cargo run --release --example basic_pub_sub
//! ```

use ergo_aeron::testing::EmbeddedDriver;
use ergo_aeron::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const STREAM_ID: i32 = 123;
// ANCHOR: fixed_assembler
const MESSAGE_LEN: usize = 1024 * 1024;
const MESSAGES: usize = 100;

struct Counter {
    count: usize,
    bad: usize,
}

impl AeronFragmentHandlerCallback for Counter {
    fn handle_aeron_fragment_handler(&mut self, buffer: &[u8], _header: &AeronHeader) {
        // Only count here. Printing would delay the next message, so report after polling.
        if buffer.len() != MESSAGE_LEN || buffer.iter().any(|&b| b != b'1') {
            self.bad += 1;
        }
        self.count += 1;
    }
}

fn receive(
    client: &Aeron,
    subscription: &AeronSubscription,
    running: &AtomicBool,
) -> Result<FragmentAssembler<Counter>, AeronCError> {
    let mut assembler = FragmentAssembler::new(Counter { count: 0, bad: 0 })?;
    let mut idle = BackoffIdleStrategy::new();
    while assembler.handler().count < MESSAGES && running.load(Ordering::Acquire) {
        let fragments = assembler.poll(subscription, 10)?;
        if fragments == 0 {
            client.check_open()?;
        }
        idle.idle(fragments);
    }
    Ok(assembler)
}
// ANCHOR_END: fixed_assembler

// ANCHOR: embedded_client
// ANCHOR: error_handler
fn connect(dir: &str) -> Result<Aeron, AeronCError> {
    let ctx = AeronContext::new()?;
    ctx.set_dir(&cformat!("{dir}"))?;
    ctx.set_driver_timeout(Duration::from_secs(5))?;
    let aeron = Aeron::new(&ctx)?;
    aeron.start()?;
    Ok(aeron)
}
// ANCHOR_END: error_handler

fn embedded_client() -> Result<(EmbeddedDriver, Aeron), AeronCError> {
    let driver = EmbeddedDriver::launch()?;
    let aeron = connect(driver.dir())?;
    Ok((driver, aeron))
}
// ANCHOR_END: embedded_client

fn publish(publication: &AeronPublication, message: &[u8], running: &AtomicBool) -> Result<(), AeronOfferError> {
    let mut idle = BackoffIdleStrategy::new();
    while running.load(Ordering::Acquire) {
        match publication.offer(message) {
            Ok(_) => idle.reset(),
            Err(e) if e.is_retryable() => idle.idle(0),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (driver, aeron) = embedded_client()?;

    // Blocks until the driver answers. That is fine at start-up, before the loop
    let subscription = aeron.add_subscription(AERON_IPC_STREAM, STREAM_ID, Duration::from_secs(5))?;

    let running = Arc::new(AtomicBool::new(true));
    let publisher = {
        let running = running.clone();
        let dir = driver.dir().to_string();
        // This publisher uses its own client on the sending thread.
        std::thread::spawn(move || {
            let result = (|| -> Result<(), AeronOfferError> {
                let aeron = Aeron::connect_dir(&dir)?;
                let publication = aeron.add_publication(AERON_IPC_STREAM, STREAM_ID, Duration::from_secs(5))?;
                publish(&publication, &vec![b'1'; MESSAGE_LEN], &running)
            })();
            running.store(false, Ordering::Release);
            result
        })
    };

    let received = receive(&aeron, &subscription, &running);

    running.store(false, Ordering::Release);
    publisher.join().map_err(|_| "publisher thread panicked")??;
    let assembler = received?;
    if assembler.handler().bad > 0 {
        return Err(format!("{} corrupt messages", assembler.handler().bad).into());
    }
    println!("received {} messages", assembler.handler().count);
    Ok(())
}
