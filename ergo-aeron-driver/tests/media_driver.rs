//! The Rust `media_driver` binary against the same scenarios as `aeronmd`: it must read the same
//! command line and stop the same ways. The media driver page of the book lists the differences,
//! such as a stop by signal, which exits with status 0 where `aeronmd` exits with the signal number.

mod common;

use common::{Driver, TestResult, malformed_properties_file, run};
use ergo_aeron::Aeron;
use std::path::Path;
use std::time::Duration;

const BINARY: &str = env!("CARGO_BIN_EXE_media_driver");

#[test]
fn invalid_driver_properties_leave_the_directory_intact() -> TestResult {
    let live = ergo_aeron::testing::EmbeddedDriver::launch()?;
    let args = [
        &format!("-Daeron.dir={}", live.dir()),
        "-Daeron.dir.delete.on.shutdown=true",
        "-Daeron.sender.wildcard.port.range=invalid",
    ];
    let (status, _, stderr) = run(BINARY, &args)?;
    assert_eq!(status.code(), Some(1), "{stderr}");
    assert!(Path::new(live.dir()).join("cnc.dat").exists(), "{stderr}");
    assert!(stderr.contains("sender wildcard port range"), "{stderr}");
    Ok(())
}

#[test]
fn sigterm_stops_the_driver_after_a_client_has_used_it() -> TestResult {
    let mut driver = Driver::start(BINARY, &[])?;
    driver.check_client_connects()?;
    driver.signal("TERM")?;
    let status = driver.wait_for_exit()?;
    assert_eq!(status.code(), Some(0), "{status}");
    assert!(!Path::new(&driver.dir).exists(), "the driver left its directory behind");
    Ok(())
}

#[test]
fn sigint_stops_the_driver() -> TestResult {
    let mut driver = Driver::start(BINARY, &[])?;
    driver.signal("INT")?;
    assert_eq!(driver.wait_for_exit()?.code(), Some(0));
    Ok(())
}

#[test]
fn a_client_termination_request_stops_the_driver() -> TestResult {
    let mut driver = Driver::start(BINARY, &["-Daeron.driver.termination.validator=allow"])?;
    driver.check_client_connects()?;
    driver.request_termination()?;
    let status = driver.wait_for_exit()?;
    assert_eq!(status.code(), Some(0), "{status}");
    Ok(())
}

#[test]
fn a_termination_request_is_refused_by_default() -> TestResult {
    let mut driver = Driver::start(BINARY, &[])?;
    driver.request_termination()?;
    std::thread::sleep(Duration::from_millis(500));
    assert!(driver.is_running()?, "the driver stopped");
    driver.check_client_connects()?;
    Ok(())
}

/// `-D name=value` with the value in the next word reads as in getopt.
#[test]
fn a_define_may_be_a_separate_word() -> TestResult {
    let mut driver = Driver::start(BINARY, &["-D", "aeron.driver.termination.validator=allow"])?;
    driver.request_termination()?;
    assert_eq!(driver.wait_for_exit()?.code(), Some(0));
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

/// The driver does not start when its CPU settings are refused. Two agents on one CPU, with
/// warnings as errors, are refused on a host of any size.
#[test]
fn refused_cpu_settings_stop_the_start() -> TestResult {
    let dir = std::env::temp_dir().join(format!("ergo-aeron-driver-cpu-{}", std::process::id()));
    let args = [
        &format!("-Daeron.dir={}", dir.display()),
        "-Daeron.threading.mode=DEDICATED",
        "-Daeron.conductor.cpu.affinity=0",
        "-Daeron.sender.cpu.affinity=0",
        "-Daeron.thread.affinity.fail.on.validation.errors=true",
    ];
    let (status, _, stderr) = run(BINARY, &args)?;
    assert_eq!(status.code(), Some(1));
    assert!(stderr.contains("ERROR: applying cpuset and affinity"), "{stderr}");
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
