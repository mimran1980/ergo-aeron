//! Read one driver snapshot, or reopen the files at each interval to follow restarts.

use ergo_aeron::{Aeron, AeronCError, AeronCnc, AeronContext};
use std::ffi::{CStr, CString};
use std::io::{self, Write};
use std::process::ExitCode;
use std::time::Duration;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const USAGE: &str = "Usage: aeron-stat [DIR] [--interval-ms N]
Read counters, distinct errors and loss from DIR, else AERON_DIR, else Aeron's default directory.
Print one snapshot unless a positive repeat interval is given.";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let mut dir = None;
    let mut interval = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            "--interval-ms" if interval.is_none() => {
                let ms = args
                    .next()
                    .ok_or(USAGE)?
                    .parse::<std::num::NonZeroU64>()
                    .map_err(|_| "--interval-ms needs a positive number of milliseconds")?;
                interval = Some(Duration::from_millis(ms.get()));
            }
            _ if !arg.starts_with('-') && dir.is_none() => dir = Some(arg),
            _ => return Err(USAGE.into()),
        }
    }
    // A new context holds AERON_DIR, or else Aeron's default directory
    let dir = match dir {
        Some(dir) => dir,
        None => AeronContext::new()?.get_dir_owned(),
    };
    let dir = CString::new(dir)?;
    let mut out = io::stdout().lock();
    loop {
        if let Err(error) = snapshot(&dir, &mut out) {
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
            {
                return Ok(());
            }
            let message = format!("aeron-stat: {}: {error}", dir.to_string_lossy());
            if interval.is_none() || !error.is::<AeronCError>() {
                return Err(message.into());
            }
            eprintln!("{message}");
        }
        let Some(delay) = interval else { return Ok(()) };
        std::thread::sleep(delay);
    }
}

fn snapshot(dir: &CStr, out: &mut impl Write) -> Result<()> {
    let cnc = AeronCnc::open(dir)?;
    let metadata = cnc.get_constants()?;
    let version = metadata.cnc_version();
    let heartbeat = match cnc.driver_heartbeat_ms() {
        Some(time) => format!("{time} ms (Unix time)"),
        None => "none, the driver has shut down".into(),
    };
    writeln!(
        out,
        "pid {}  CnC version {}.{}.{}  start {} ms  heartbeat {heartbeat}",
        metadata.pid(),
        Aeron::semantic_version_major(version),
        Aeron::semantic_version_minor(version),
        Aeron::semantic_version_patch(version),
        metadata.start_timestamp(),
    )?;

    // Stream rows directly. Aeron's callbacks return void, so propagate write errors after each scan.
    writeln!(out, "===== counters =====")?;
    let mut result = Ok(());
    cnc.counters_reader()
        .foreach_counter_fn(|value, id, type_id, _, label| {
            if result.is_ok() {
                result = writeln!(out, "{id:>4} (type {type_id:>3}) {value:>16}  {label}");
            }
        });
    result?;

    writeln!(out, "===== distinct errors =====")?;
    let mut result = Ok(());
    let count = cnc.error_log_read_fn(
        |observations, first, last, error| {
            if result.is_ok() {
                result = writeln!(out, "{observations:>4}x [{first} .. {last}] {error}");
            }
        },
        0,
    );
    result?;
    writeln!(out, "({count} distinct errors)")?;

    writeln!(out, "===== loss report =====")?;
    let mut result = Ok(());
    let count = cnc.loss_reporter_read_fn(|observations, bytes, first, last, session, stream, channel, source| {
        if result.is_ok() {
            result = writeln!(
                out,
                "{observations:>4}x {bytes:>10}B [{first} .. {last}] session {session} stream {stream} {channel} <- {source}"
            );
        }
    })?;
    result?;
    writeln!(out, "({count} loss entries)")?;
    out.flush()?;
    Ok(())
}
