//! The Aeron media driver as a Rust program. It takes the same arguments and runs the same steps
//! as Aeron's `aeronmd.c` (see `aeronmd`), after printing ergo-aeron's diagnostics, and it is the
//! place to install Rust extensions: see `install_extensions` and `idle_strategies`.
//!
//! It behaves differently from `aeronmd` in these cases:
//!
//! - A stop by SIGTERM or SIGINT exits with status 0. `aeronmd` exits with the signal number.
//! - SIGHUP also stops it cleanly. It kills `aeronmd`.
//! - It never deletes the directory of another driver when it fails to start. `aeronmd` does if
//!   `aeron.dir.delete.on.shutdown` is set.
//! - It does not start when a driver thread cannot run on its CPU. `aeronmd` logs the error and
//!   runs the thread unpinned.

// ANCHOR: media_driver
use ergo_aeron::environment::inspect_environment;
use ergo_aeron::{Aeron, AeronCError, AeronDriver, AeronDriverContext, DriverIdleStrategies};
use std::ffi::{CString, OsString};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

/// Set while the driver runs; any other value is the exit status. Mirrors `exit_status` in aeronmd.c.
const RUNNING: i32 = -1;

fn main() -> ExitCode {
    let mut args = std::env::args_os();
    let program = args.next().unwrap_or_default();
    let properties_files = match apply_command_line(&program, args) {
        Ok(files) => files,
        Err(status) => return status,
    };
    for file in properties_files {
        let Ok(path) = CString::new(file.into_encoded_bytes()) else {
            return ExitCode::FAILURE;
        };
        if Aeron::properties_load(&path).is_err() {
            eprintln!(
                "ERROR: loading properties from {} ({}) {}",
                path.to_string_lossy(),
                Aeron::errcode(),
                Aeron::errmsg_owned()
            );
            return ExitCode::FAILURE;
        }
    }
    ExitCode::from(run_driver() as u8)
}

/// Applies `-v` and `-Dname=value` in order, as `getopt(argc, argv, "D:v")` does in aeronmd.c,
/// and returns the properties files and URLs. `Err` is the status to exit with.
fn apply_command_line(program: &OsString, mut args: impl Iterator<Item = OsString>) -> Result<Vec<OsString>, ExitCode> {
    let usage = || {
        eprintln!("Usage: {} [-v][-Dname=value]", program.to_string_lossy());
        ExitCode::FAILURE
    };
    let mut files = Vec::new();
    let mut options_ended = false;
    while let Some(arg) = args.next() {
        let bytes = arg.as_encoded_bytes();
        if options_ended || bytes.len() < 2 || bytes[0] != b'-' {
            files.push(arg);
            continue;
        }
        if bytes == b"--" {
            options_ended = true;
            continue;
        }
        // `-v` prints the version and exits, so it is always the last option read; `-D` takes the
        // rest of the word, or the next word.
        match bytes[1] {
            b'v' => {
                println!(
                    "{} <{}> major {} minor {} patch {} git {}",
                    program.to_string_lossy(),
                    Aeron::version_full(),
                    Aeron::version_major(),
                    Aeron::version_minor(),
                    Aeron::version_patch(),
                    Aeron::version_gitsha()
                );
                return Err(ExitCode::SUCCESS);
            }
            b'D' => match &bytes[2..] {
                [] => define_property(args.next().ok_or_else(usage)?.as_encoded_bytes())?,
                rest => define_property(rest)?,
            },
            _ => return Err(usage()),
        }
    }
    Ok(files)
}

/// `-Dname=value` goes through Aeron's own properties parser, so it reads exactly as in aeronmd.
fn define_property(definition: &[u8]) -> Result<(), ExitCode> {
    // The buffer loader reads whole lines.
    let loaded = CString::new([definition, b"\n"].concat())
        .ok()
        .and_then(|line| Aeron::properties_buffer_load(&line).ok());
    if loaded.is_none() {
        eprintln!("malformed define: {}", String::from_utf8_lossy(definition));
        if cfg!(windows) {
            // Says so when the text does not fit in the computer's code page
            eprintln!("{}", Aeron::errmsg_owned());
        }
        return Err(ExitCode::FAILURE);
    }
    Ok(())
}

/// Where Rust extensions go: flow control, congestion control, interceptors, name resolvers, port
/// managers or a native transport. Install them on `context` here, before the driver is created.
/// Idle strategies go in `idle_strategies`, because the context takes them when it is created.
/// See docs/driver-extensions.md.
// ANCHOR: install_extensions
fn install_extensions(_context: &AeronDriverContext) -> Result<(), AeronCError> {
    Ok(())
}

/// A role without a strategy here follows its environment variable or property.
fn idle_strategies() -> DriverIdleStrategies {
    DriverIdleStrategies::default()
}
// ANCHOR_END: install_extensions

/// Runs the driver until a signal or a client's termination request, and returns the exit status.
fn run_driver() -> i32 {
    // All properties have been loaded and no other thread has started. Defer directory
    // deletion until C has returned a context, even if a later setting is invalid.
    let delete_on_shutdown = std::env::var_os("AERON_DIR_DELETE_ON_SHUTDOWN").is_some_and(|value| {
        let bytes = value.as_encoded_bytes();
        bytes.starts_with(b"1") || bytes.starts_with(b"on") || bytes.starts_with(b"true")
    });
    if delete_on_shutdown && Aeron::properties_buffer_load(c"aeron.dir.delete.on.shutdown=false\n").is_err() {
        return report("deferring directory cleanup");
    }
    let exit_status = Arc::new(AtomicI32::new(RUNNING));

    let on_signal = Arc::clone(&exit_status);
    let handler = ctrlc::set_handler(move || on_signal.store(0, Ordering::Release));
    if let Err(error) = handler {
        eprintln!("ERROR: installing the signal handler: {error}");
        return 1;
    }

    let Ok(context) = AeronDriverContext::with_idle_strategies(idle_strategies()) else {
        return report("context init");
    };
    if delete_on_shutdown && context.set_dir_delete_on_shutdown(true).is_err() {
        return report("context set delete on shutdown");
    }
    // The driver is dropped (closed) inside `run_with_context`, then the context here.
    run_with_context(&context, &exit_status)
}

// ANCHOR: run_driver
fn run_with_context(context: &AeronDriverContext, exit_status: &Arc<AtomicI32>) -> i32 {
    let on_termination = Arc::clone(exit_status);
    if context
        .set_driver_termination_hook(Some(move || on_termination.store(0, Ordering::Release)))
        .is_err()
    {
        return report("context set termination hook");
    }
    // Before the affinity function, which runs any on-start function an extension sets.
    if install_extensions(context).is_err() {
        return report("installing extensions");
    }
    if let Err(error) = context.set_thread_affinity_on_start() {
        eprintln!("ERROR: applying cpuset and affinity configuration: {error}");
        return 1;
    }

    println!("aeron dir: {}", context.get_dir_owned());
    context.print_configuration();
    println!("driver environment before start: {:#?}", inspect_environment(context));

    let Ok(driver) = AeronDriver::new(context) else {
        return report("driver init");
    };
    let driver = match driver.start_manual() {
        Ok(driver) => driver,
        Err(error) => {
            eprintln!("ERROR: driver start: {error}");
            return 1;
        }
    };
    if let Err(error) = driver.name_thread_as_conductor() {
        eprintln!("ERROR: naming the conductor thread: {error:?}");
    }
    println!("driver environment after start: {:#?}", inspect_environment(context));
    println!("Aeron media driver started. Stop it with SIGINT, SIGTERM or a client's termination request.");

    while exit_status.load(Ordering::Acquire) == RUNNING {
        // Like aeronmd, ignore a failed duty cycle: the driver reports it in its error log.
        driver.idle(driver.do_work().unwrap_or(0));
    }
    println!("Shutting down driver...");
    exit_status.load(Ordering::Acquire)
}
// ANCHOR_END: run_driver

/// Prints Aeron's last error the way aeronmd does and returns the failure status.
fn report(step: &str) -> i32 {
    eprintln!("ERROR: {step} ({}) {}", Aeron::errcode(), Aeron::errmsg_owned());
    1
}
// ANCHOR_END: media_driver
