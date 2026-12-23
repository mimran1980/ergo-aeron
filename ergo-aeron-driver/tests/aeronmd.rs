//! The `aeronmd` binary as an operator runs it: properties from `-D` and a file, a client
//! connecting, and the two ways a driver is stopped in production, a signal (Kubernetes, systemd)
//! and a client's termination request (ops tooling).

mod common;

use common::{Driver, TestResult, malformed_properties_file, run};
use ergo_aeron::Aeron;
#[cfg(unix)]
use std::path::Path;
use std::time::Duration;

const BINARY: &str = env!("CARGO_BIN_EXE_aeronmd");

/// `aeronmd` shuts down cleanly on SIGTERM (deleting its directory when told to) and exits with
/// the signal number. On Windows `aeronmd.c` handles only Ctrl+C, which a test cannot send to one
/// process.
#[cfg(unix)]
#[test]
fn sigterm_stops_the_driver_after_a_client_has_used_it() -> TestResult {
    let mut driver = Driver::start(BINARY, &[])?;
    driver.check_client_connects()?;
    driver.signal("TERM")?;
    let status = driver.wait_for_exit()?;
    assert_eq!(status.code(), Some(15), "{status}");
    assert!(!Path::new(&driver.dir).exists(), "the driver left its directory behind");
    Ok(())
}

/// A client may stop the driver when the driver's validator allows it; the exit status is 0.
#[test]
fn a_client_termination_request_stops_the_driver() -> TestResult {
    let mut driver = Driver::start(BINARY, &["-Daeron.driver.termination.validator=allow"])?;
    driver.check_client_connects()?;
    driver.request_termination()?;
    let status = driver.wait_for_exit()?;
    assert_eq!(status.code(), Some(0), "{status}");
    Ok(())
}

/// Without the validator setting the request is refused and the driver keeps running.
#[test]
fn a_termination_request_is_refused_by_default() -> TestResult {
    let mut driver = Driver::start(BINARY, &[])?;
    driver.request_termination()?;
    std::thread::sleep(Duration::from_millis(500));
    assert!(driver.is_running()?, "the driver stopped");
    driver.check_client_connects()?;
    Ok(())
}

#[test]
fn version_flag_prints_the_aeron_version_and_exits() -> TestResult {
    let (status, stdout, _) = run(BINARY, &["-v"])?;
    assert_eq!(status.code(), Some(0));
    assert!(stdout.contains(Aeron::version_full()), "{stdout}");
    Ok(())
}

#[test]
fn an_unknown_option_prints_the_usage_and_fails() -> TestResult {
    let (status, _, stderr) = run(BINARY, &["-x"])?;
    assert_eq!(status.code(), Some(1));
    assert!(stderr.contains("[-v][-Dname=value]"), "{stderr}");
    Ok(())
}

#[test]
fn a_malformed_define_fails() -> TestResult {
    let (status, _, stderr) = run(BINARY, &["-Dnoequals"])?;
    assert_eq!(status.code(), Some(1));
    assert!(stderr.contains("malformed define: noequals"), "{stderr}");
    Ok(())
}

#[test]
fn a_malformed_properties_file_fails() -> TestResult {
    let (status, _, stderr) = malformed_properties_file(BINARY)?;
    assert_eq!(status.code(), Some(1));
    assert!(stderr.contains("ERROR: loading properties from"), "{stderr}");
    Ok(())
}

/// A driver that cannot start reports Aeron's error and exits 1: here the directory is under a file.
#[test]
fn a_driver_that_cannot_start_exits_with_failure() -> TestResult {
    let file = std::env::temp_dir().join(format!("ergo-aeron-driver-notadir-{}", std::process::id()));
    std::fs::write(&file, "not a directory")?;
    let define = format!("-Daeron.dir={}/aeron", file.display());
    let result = run(BINARY, &[&define]);
    std::fs::remove_file(&file)?;
    let (status, _, stderr) = result?;
    assert_eq!(status.code(), Some(1));
    assert!(stderr.contains("ERROR: driver init"), "{stderr}");
    Ok(())
}
