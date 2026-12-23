//! The writer and reader share a driver directory and an Archive.
use ergo_aeron::*;
use signal_hook::consts::{SIGINT, SIGQUIT, SIGTERM};
use std::fmt::Write;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

// Prices on this stream, the replay on the next. The Archive itself uses 10, 20 and 30, and reads
// its own IPC control messages on 10.
pub const STREAM: i32 = 1001;
pub const BATCH: u64 = 1000;
/// How long the Archive may take to answer a request.
pub const TIMEOUT: Duration = Duration::from_secs(5);
/// Notice a dead driver in 2 seconds, not the default 10.
const DRIVER_TIMEOUT: Duration = Duration::from_secs(2);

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

/// Connects to the media driver and then to the Archive. Call [`Self::poll`] until it has both.
pub struct Connecting {
    attempt: Option<(Aeron, AeronArchiveAsyncConnect)>,
    /// After a failed attempt, wait until this time.
    next_attempt: Instant,
    give_up: Instant,
}

impl Default for Connecting {
    fn default() -> Self {
        Self {
            attempt: None,
            next_attempt: Instant::now(),
            give_up: Instant::now() + Duration::from_secs(30),
        }
    }
}

impl Connecting {
    /// Looks once. Tries again after an error, for 30 seconds.
    pub fn poll(&mut self) -> Result<Option<(AeronArchive, Aeron)>, AeronCError> {
        let now = Instant::now();
        if now < self.next_attempt {
            return Ok(None);
        }
        match self.look() {
            Ok(None) if now > self.give_up => Err(AeronCError::with_message(
                AeronErrorType::TimedOut.code(),
                "no media driver runs, or the Archive does not answer",
            )),
            Err(e) if now < self.give_up => {
                eprintln!("waiting for the Archive, retrying after {e}");
                self.next_attempt = now + Duration::from_millis(200);
                Ok(None)
            }
            outcome => outcome,
        }
    }

    // The C context reads AERON_DIR from the environment.
    fn look(&mut self) -> Result<Option<(AeronArchive, Aeron)>, AeronCError> {
        // An error drops the attempt.
        if let Some((client, connecting)) = self.attempt.take() {
            client.check_open()?;
            if let Some(archive) = connecting.poll()? {
                return Ok(Some((archive, client)));
            }
            self.attempt = Some((client, connecting));
            return Ok(None);
        }
        let context = AeronContext::new()?;
        // Creating a client blocks while no driver runs, so look first.
        if Aeron::is_driver_active(&cformat!("{}", context.get_dir_owned()), DRIVER_TIMEOUT) {
            context.set_driver_timeout(DRIVER_TIMEOUT)?;
            let client = Aeron::new(&context)?; // blocks: only for some milliseconds, because a driver runs
            client.start()?;
            let archive = AeronArchiveContext::new()?;
            archive.set_aeron(&client)?;
            archive.set_message_timeout(TIMEOUT)?;
            // The Archive runs beside the driver. With another response channel, `async_connect` waits
            // for an answer of the driver.
            archive.set_control_request_channel(c"aeron:ipc")?;
            archive.set_control_response_channel(c"aeron:ipc?control-mode=response")?;
            self.attempt = Some((client, archive.async_connect()?));
        }
        Ok(None)
    }
}
