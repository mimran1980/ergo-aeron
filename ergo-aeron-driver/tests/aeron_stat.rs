use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const BINARY: &str = env!("CARGO_BIN_EXE_aeron-stat");

fn write_driver_files(dir: &Path) -> std::io::Result<()> {
    fs::create_dir(dir)?;
    // CnC v0.2.0 with a 1024-byte command ring and its 768-byte trailer,
    // one counter and room for an error record.
    let mut cnc = [0_u8; 4096];
    for (i, n) in [0x200_i32, 1792, 0, 512, 128, 256].into_iter().enumerate() {
        cnc[4 * i..4 * i + 4].copy_from_slice(&n.to_ne_bytes());
    }
    for (i, n) in [(32, 123_i64), (40, 456), (1792, 789), (2432, 42)] {
        cnc[i..i + 8].copy_from_slice(&n.to_ne_bytes());
    }
    cnc[1920..1924].copy_from_slice(&1_i32.to_ne_bytes());
    cnc[2048..2052].copy_from_slice(&4_i32.to_ne_bytes());
    cnc[2052..2056].copy_from_slice(b"feed");
    cnc[2560..2564].copy_from_slice(&28_i32.to_ne_bytes());
    cnc[2564..2568].copy_from_slice(&2_i32.to_ne_bytes());
    cnc[2584..2588].copy_from_slice(b"oops");
    let mut loss = [0_u8; 128];
    loss[..8].copy_from_slice(&1_i64.to_ne_bytes());
    loss[8..16].copy_from_slice(&64_i64.to_ne_bytes());
    loss[40..44].copy_from_slice(&4_i32.to_ne_bytes());
    loss[44..48].copy_from_slice(b"chan");
    loss[48..52].copy_from_slice(&4_i32.to_ne_bytes());
    loss[52..56].copy_from_slice(b"peer");
    for (name, data) in [("cnc.dat", &cnc[..]), ("loss-report.dat", &loss[..])] {
        let path = dir.join(name);
        fs::write(&path, data)?;
        let mut permissions = fs::metadata(&path)?.permissions();
        permissions.set_readonly(true);
        fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

#[test]
fn snapshot_reads_only_driver_files_once() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::temp_dir().join(format!("aeron-stat-{}", std::process::id()));
    write_driver_files(&dir)?;
    let output = Command::new(BINARY).arg(&dir).output()?;
    assert_eq!(fs::read_dir(&dir)?.count(), 2);
    fs::remove_dir_all(dir)?;
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8(output.stdout)?;
    for field in [
        "pid 456",
        "version 0.2.0",
        "start 123",
        "heartbeat 789",
        "feed",
        "42",
        "oops",
        "chan",
        "peer",
    ] {
        assert_eq!(text.matches(field).count(), 1, "{field} in {text}");
    }
    Ok(())
}

#[test]
fn repeat_retries_missing_directory_and_stops_on_closed_pipe() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::temp_dir().join(format!("aeron-stat-repeat-{}", std::process::id()));
    fs::create_dir(&root)?;
    let ready = root.join("ready");
    write_driver_files(&ready)?;
    let dir = root.join("driver");
    let errors = root.join("errors");
    let mut child = Command::new(BINARY)
        .arg(&dir)
        .args(["--interval-ms", "10"])
        .stdout(Stdio::piped())
        .stderr(fs::File::create(&errors)?)
        .spawn()?;
    // Like head -1, close the pipe as soon as a snapshot arrives.
    let stdout = child.stdout.take().ok_or("missing stdout")?;
    let first_line = std::thread::spawn(move || BufReader::new(stdout).lines().next().transpose());
    let deadline = Instant::now() + Duration::from_secs(3);
    while child.try_wait()?.is_none() {
        if ready.exists() && fs::metadata(&errors)?.len() > 0 {
            fs::rename(&ready, &dir)?;
        }
        if Instant::now() >= deadline {
            child.kill()?;
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let status = child.wait()?;
    let stderr = fs::read_to_string(errors)?;
    fs::remove_dir_all(root)?;
    let line = first_line.join().map_err(|_| "stdout reader failed")??;
    assert!(status.success(), "{status}: {stderr}");
    assert!(line.is_some_and(|s| s.starts_with("pid 456 ")));
    assert!(stderr.starts_with(&format!("aeron-stat: {}: Aeron error ", dir.display())));
    assert!(!stderr.contains("Broken pipe"));
    Ok(())
}

#[test]
fn without_a_directory_it_reads_aerons_default_one() -> Result<(), Box<dyn std::error::Error>> {
    // Aeron names its default directory after the user, so no driver is there
    // Windows' code page decides whether Aeron can use a letter that is not ASCII
    let accepted = ergo_aeron::AeronContext::new()?.set_dir(c"tést").is_ok();
    let user = format!(
        "aeron-stat {}-{}",
        if accepted { "tést" } else { "test" },
        std::process::id()
    );
    let output = Command::new(BINARY)
        .env_remove("AERON_DIR")
        .env("USER", &user)
        .output()?;
    let stderr = String::from_utf8(output.stderr)?;
    assert!(!output.status.success());
    assert!(stderr.contains(&format!("aeron-{user}: Aeron error ")), "{stderr}");
    Ok(())
}

#[test]
fn invalid_option_prints_plain_usage() -> Result<(), Box<dyn std::error::Error>> {
    let help = Command::new(BINARY).arg("--help").output()?;
    let bad = Command::new(BINARY).arg("--bad").output()?;
    assert!(help.status.success());
    assert_eq!(bad.status.code(), Some(1));
    assert_eq!(bad.stderr, help.stdout);
    assert!(
        bad.stderr
            .starts_with(b"Usage: aeron-stat [DIR] [--interval-ms N]\nRead counters")
    );
    Ok(())
}

#[test]
fn missing_directory_names_the_path_and_exits() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::temp_dir().join(format!("aeron-stat-missing-{}", std::process::id()));
    let output = Command::new(BINARY).arg(&dir).output()?;
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8(output.stderr)?.starts_with(&format!("aeron-stat: {}: Aeron error ", dir.display())));
    Ok(())
}

#[test]
fn zero_interval_is_rejected_before_opening_the_directory() -> std::io::Result<()> {
    let output = Command::new(BINARY).args(["--interval-ms", "0"]).output()?;
    assert!(!output.status.success());
    assert_eq!(
        output.stderr,
        b"--interval-ms needs a positive number of milliseconds\n"
    );
    Ok(())
}
