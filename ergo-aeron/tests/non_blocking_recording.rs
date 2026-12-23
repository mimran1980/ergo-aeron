//! The `non_blocking_recording` example, against a real Java Archive: it records every message, and
//! each failure that its table lists ends it with an error. Each test starts its own Archive
use ergo_aeron::testing::{EmbeddedArchiveMediaDriverProcess, EmbeddedDriver, find_unused_udp_ports};
use ergo_aeron::*;
use serial_test::serial;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[allow(dead_code)]
#[path = "../examples/non_blocking_recording.rs"]
mod example;
use example::State;

const TIMEOUT: Duration = Duration::from_secs(30);

fn start_archive() -> EmbeddedArchiveMediaDriverProcess {
    let [request, events] = find_unused_udp_ports(17800).unwrap();
    EmbeddedArchiveMediaDriverProcess::start_in(
        "target/aeron",
        "target/aeron",
        &format!("aeron:udp?endpoint=localhost:{request}"),
        "aeron:udp?endpoint=localhost:0",
        &format!("aeron:udp?endpoint=localhost:{events}"),
    )
    .unwrap()
}

/// Steps until `done` accepts the state. Returns the error of a step that fails
fn step_until(mut state: State, client: &Aeron, done: impl Fn(&State) -> bool) -> Result<State, String> {
    let started = Instant::now();
    while !done(&state) {
        assert!(started.elapsed() < TIMEOUT, "neither done nor failed after {TIMEOUT:?}");
        state = state.step(client).map_err(|error| error.to_string())?.0;
        std::thread::park_timeout(Duration::from_micros(200));
    }
    Ok(state)
}

fn is_publishing(state: &State) -> bool {
    matches!(state, State::Publishing { .. })
}

fn is_finished(state: &State) -> bool {
    matches!(state, State::Finished { .. })
}

#[test]
#[serial]
fn a_non_blocking_recording_has_every_message() {
    let process = start_archive();
    let client = Aeron::connect_dir(process.aeron_dir()).unwrap();
    let context = process.archive_context(&client).unwrap();
    let finished = step_until(State::connect(&context).unwrap(), &client, is_finished).unwrap();
    let State::Finished { recording_id, position } = finished else {
        unreachable!()
    };
    // Closing the publication ends the recording
    let archive = context.connect(TIMEOUT).unwrap();
    let started = Instant::now();
    let stopped_at = loop {
        if let Some(stopped_at) = archive.get_stop_position(recording_id).unwrap() {
            break stopped_at;
        }
        assert!(started.elapsed() < TIMEOUT, "the recording goes on");
        std::thread::park_timeout(Duration::from_millis(1));
    };
    assert_eq!(stopped_at, position);
}

#[test]
#[serial]
fn a_non_blocking_recording_ends_when_the_archive_refuses_or_records_nothing() {
    let process = start_archive();
    let client = Aeron::connect_dir(process.aeron_dir()).unwrap();
    let context = process.archive_context(&client).unwrap();
    let archive = context.connect(TIMEOUT).unwrap();

    // Nobody has asked the Archive to record this publication
    let state = State::FindingRecording {
        archive: archive.clone(),
        publication: client.add_exclusive_publication(c"aeron:ipc", 4102, TIMEOUT).unwrap(),
        deadline: Instant::now() + Duration::from_millis(50),
    };
    let error = step_until(state, &client, is_publishing).err().unwrap();
    assert!(error.contains("did not start to record in time"), "{error}");

    // Use up all the recordings that the Archive allows
    let refused = (0..1_000).find_map(|stream_id| {
        archive
            .start_recording(c"aeron:ipc", stream_id, SourceLocation::Local, AutoStop::Enabled)
            .err()
    });
    assert_eq!(refused.unwrap().code, AeronArchiveErrorCode::MaxRecordings);
    let error = step_until(State::connect(&context).unwrap(), &client, is_publishing)
        .err()
        .unwrap();
    assert!(error.contains("max concurrent recordings"), "{error}");
}

fn client_with_timeout(dir: &str, driver_timeout: Duration) -> Aeron {
    let context = AeronContext::new().unwrap();
    context.set_dir(&dir.into_c_string()).unwrap();
    context.set_driver_timeout(driver_timeout).unwrap();
    let client = Aeron::new(&context).unwrap();
    client.start().unwrap();
    client
}

#[test]
#[serial]
fn a_non_blocking_recording_ends_when_the_media_driver_dies() {
    let process = start_archive();
    // Wait for a slow Java start-up with the default timeout first
    drop(Aeron::connect_dir(process.aeron_dir()).unwrap());
    let client = client_with_timeout(process.aeron_dir(), Duration::from_secs(3));
    let context = process.archive_context(&client).unwrap();
    let state = step_until(State::connect(&context).unwrap(), &client, is_publishing).unwrap();
    drop(process);
    let error = step_until(state, &client, is_finished).err().unwrap();
    assert!(client.is_closed(), "{error}");
}

/// An Archive without a media driver of its own
struct ArchiveOnly(Child, std::path::PathBuf);

impl ArchiveOnly {
    fn start(aeron_dir: &str, control_channel: &str) -> Self {
        let root = std::env::temp_dir().join(format!("ergo-aeron-archive-only-{}", Aeron::nano_clock()));
        let child = Command::new("java")
            .args(["--add-opens", "java.base/jdk.internal.misc=ALL-UNNAMED", "-cp"])
            .arg(EmbeddedArchiveMediaDriverProcess::aeron_all_jar().unwrap())
            .arg(format!("-Daeron.dir={aeron_dir}"))
            .arg(format!("-Daeron.archive.dir={}", root.display()))
            .arg(format!("-Daeron.archive.control.channel={control_channel}"))
            .arg("-Daeron.archive.replication.channel=aeron:udp?endpoint=localhost:0")
            .arg("-Daeron.archive.recording.events.enabled=false")
            .arg("io.aeron.archive.Archive")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        Self(child, root)
    }
}

impl Drop for ArchiveOnly {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

#[test]
#[serial]
fn a_non_blocking_recording_ends_when_only_the_archive_dies() {
    // The driver notices a dead client after 10 seconds by default. A shorter time makes the test quicker
    let driver = EmbeddedDriver::launch_with(|context| {
        context.set_client_liveness_timeout_ns(3_000_000_000)?;
        Ok(())
    })
    .unwrap();
    let [port] = find_unused_udp_ports(17850).unwrap();
    let control_channel = format!("aeron:udp?endpoint=localhost:{port}");
    let archive = ArchiveOnly::start(driver.dir(), &control_channel);

    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let context = AeronArchiveContext::new().unwrap();
    context.set_aeron(&client).unwrap();
    context.set_message_timeout(TIMEOUT).unwrap();
    context
        .set_control_request_channel(&control_channel.into_c_string())
        .unwrap();
    context
        .set_control_response_channel(c"aeron:udp?endpoint=localhost:0")
        .unwrap();
    let state = step_until(State::connect(&context).unwrap(), &client, is_publishing).unwrap();
    drop(archive);
    let error = step_until(state, &client, is_finished).err().unwrap();
    assert!(!client.is_closed(), "the media driver still runs: {error}");
    println!("without its Archive, the example ends with: {error}");
}
