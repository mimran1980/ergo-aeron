//! The `failure_recovery` example against real failures. The media driver and the Archive are Java
//! processes, which the tests kill, freeze and stop. After each failure:
//!
//! - every message arrives once and in order, and the recording has each one once
//! - the service has made only the named level again
//! - no pass of its loop has waited for a server
//!
//! Everybody gives up on a silent partner after 2 seconds here, not after Aeron's 10.
#![cfg(unix)]

use ergo_aeron::testing::find_unused_udp_ports;
use ergo_aeron::*;
use serial_test::serial;
use std::cell::Cell;
use std::error::Error;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

#[path = "../examples/failure_recovery"]
mod example {
    pub mod reader;
    pub mod retry;
    pub mod servers;
    pub mod service;
    pub mod writer;
}
use example::retry::Retry;
use example::servers::{Server, Servers};
use example::service::{CHANNEL, Made, Service, Settings, Stream};
use example::writer::after_offer;

const STREAM: i32 = 5001;

type TestResult = Result<(), Box<dyn Error>>;

static TIMEOUT: LazyLock<Duration> = LazyLock::new(|| {
    let slow = std::env::var_os("ERGO_AERON_VALGRIND").is_some();
    Duration::from_secs(if slow { 10 } else { 2 })
});
/// A test fails when what it waits for takes longer.
const PATIENCE: Duration = Duration::from_secs(60);
const BOTH: [Server; 2] = [Server::Driver, Server::Archive];

const NOTHING: Made = Made {
    clients: 0,
    archive_connections: 0,
    publications: 0,
    subscriptions: 0,
};
const ONE_OF_EACH: Made = Made {
    clients: 1,
    archive_connections: 1,
    publications: 1,
    subscriptions: 1,
};
const ALL_BUT_THE_CLIENT: Made = Made {
    clients: 0,
    ..ONE_OF_EACH
};

/// Sends a process a signal: `STOP` freezes it, `CONT` lets it go on, and `TERM` asks it to end.
fn signal(process: u32, name: &str) -> TestResult {
    let mut kill = Command::new("kill");
    let sent = kill.args([format!("-{name}"), process.to_string()]).status()?.success();
    sent.then_some(())
        .ok_or_else(|| format!("kill -{name} {process} failed").into())
}

impl Servers {
    /// The process ID, while the server runs.
    fn process(&self, server: Server) -> Option<u32> {
        self.running[server as usize].as_ref().map(|child| child.id())
    }

    fn signal(&self, server: Server, name: &str) -> TestResult {
        signal(self.process(server).ok_or("the server does not run")?, name)
    }
}

fn quick_settings(servers: &Servers) -> Vec<String> {
    let nanos = |name: &str, duration: Duration| format!("-D{name}={}", duration.as_nanos());
    vec![
        nanos("aeron.timer.interval", Duration::from_millis(100)),
        nanos("aeron.client.liveness.timeout", *TIMEOUT),
        nanos("aeron.image.liveness.timeout", *TIMEOUT),
        nanos("aeron.publication.unblock.timeout", 2 * *TIMEOUT),
        nanos("aeron.publication.linger.timeout", *TIMEOUT / 4),
        format!("-Daeron.driver.timeout={}", TIMEOUT.as_millis()),
        "-Daeron.ipc.term.buffer.length=1048576".into(),
        "-Daeron.archive.segment.file.length=1048576".into(),
        // The mark file of a killed Archive looks alive for 10 seconds, and no setting changes that
        format!(
            "-Daeron.archive.mark.file.dir={}/mark-{}",
            servers.root.display(),
            Aeron::nano_clock()
        ),
    ]
}

fn start_servers(more: &[&str]) -> Result<Servers, Box<dyn Error>> {
    let [port] = find_unused_udp_ports(20200).ok_or("no free UDP port")?;
    let root = std::env::temp_dir().join(format!("ergo-aeron-recovery-{}", Aeron::nano_clock()));
    let mut servers = Servers::new(root, port)?;
    servers.settings = quick_settings(&servers);
    servers.settings.extend(more.iter().map(|setting| setting.to_string()));
    Ok(servers)
}

fn settings(aeron_dir: &str) -> Settings {
    Settings {
        aeron_dir: cformat!("{aeron_dir}"),
        archive_stream: 10,
        timeout: *TIMEOUT,
        give_up_after: PATIENCE,
    }
}

fn wait_for<T>(what: &str, mut look: impl FnMut() -> Result<Option<T>, Box<dyn Error>>) -> Result<T, Box<dyn Error>> {
    let started = Instant::now();
    loop {
        if let Some(found) = look()? {
            return Ok(found);
        }
        if started.elapsed() > PATIENCE {
            return Err(format!("{what} took longer than {PATIENCE:?}").into());
        }
        std::thread::park_timeout(Duration::from_micros(200));
    }
}

/// Counts the driver's counters of one kind that have a value.
fn count(aeron_dir: &str, wanted: AeronCounterTypeId) -> usize {
    let mut found = 0;
    // An error means that there is no driver
    let _ = AeronCnc::read(&cformat!("{aeron_dir}"), |cnc| {
        cnc.counters_reader().foreach_typed_counter_fn(|value, _, kind, _, _| {
            found += usize::from(kind == wanted && value > 0);
        });
    });
    found
}

/// A client of the test's own, with an Archive connection.
fn connect(servers: &mut Servers) -> Result<(Aeron, AeronArchive), Box<dyn Error>> {
    let context = AeronContext::new()?;
    context.set_dir(&cformat!("{}", servers.aeron_dir()))?;
    wait_for("the driver", || {
        servers.keep_running(&BOTH)?;
        let cnc = AeronCnc::open(&cformat!("{}", servers.aeron_dir()));
        Ok(cnc
            .ok()
            .and_then(|cnc| cnc.driver_heartbeat_ms())
            .filter(|beat| *beat > 0))
    })?;
    let client = Aeron::new(&context)?;
    client.start()?;
    let archive = wait_for("the Archive", || {
        servers.keep_running(&BOTH)?;
        let context = AeronArchiveContext::new()?;
        context.set_aeron(&client)?;
        context.set_control_request_channel(&cformat!("{}", servers.archive_channel))?;
        context.set_control_response_channel(c"aeron:udp?endpoint=localhost:0")?;
        Ok(context.connect(Duration::from_secs(1)).ok())
    })?;
    Ok((client, archive))
}

/// The servers, the service, and the program around it.
struct World {
    servers: Servers,
    /// The servers that a supervisor keeps running.
    up: Vec<Server>,
    service: Service,
    /// How many messages the program has sent on each stream.
    sent: Vec<u64>,
    /// How many came back on each stream.
    received: Vec<u64>,
    /// Whether the program goes on sending.
    sends: bool,
    longest_pass: Duration,
    started: Instant,
}

/// A failed test shows what this and the passes print.
impl Drop for World {
    fn drop(&mut self) {
        let errors = std::fs::read_to_string(self.servers.root.join("java-errors.log")).unwrap_or_default();
        let made: Vec<Made> = self.service.streams.iter().map(|stream| stream.made).collect();
        println!(
            "{:?}: sent {:?}, received {:?}, {made:?}\nthe servers' errors:\n{errors}",
            self.started.elapsed(),
            self.sent,
            self.received
        );
    }
}

impl World {
    /// A service with one stream.
    fn new(up: &[Server], more: &[&str]) -> Result<Self, Box<dyn Error>> {
        Self::with_streams(&[STREAM], up, more)
    }

    fn with_streams(ids: &[i32], up: &[Server], more: &[&str]) -> Result<Self, Box<dyn Error>> {
        let servers = start_servers(more)?;
        let service = Service::new(settings(&servers.aeron_dir()), ids);
        Ok(Self {
            servers,
            up: up.to_vec(),
            service,
            sent: vec![0; ids.len()],
            received: vec![0; ids.len()],
            sends: true,
            longest_pass: Duration::ZERO,
            started: Instant::now(),
        })
    }

    /// A service with two streams. Both servers run, and messages go round.
    fn working() -> Result<Self, Box<dyn Error>> {
        let mut world = Self::with_streams(&[STREAM, STREAM + 1], &BOTH, &[])?;
        world.pass_until("the live streams", |world| {
            let joined = AeronCounterTypeId::ArchivePersistentSubscriptionLiveJoinedCount;
            count(&world.servers.aeron_dir(), joined) == 2
        })?;
        world.pass_messages()?;
        assert_eq!((world.made(0), world.made(1)), (ONE_OF_EACH, ONE_OF_EACH));
        Ok(world)
    }

    fn made(&self, stream: usize) -> Made {
        self.service.streams[stream].made
    }

    /// One pass of the program's loop.
    fn pass(&mut self) -> TestResult {
        self.servers.keep_running(&self.up)?;
        for (stream, sent) in self.service.streams.iter_mut().zip(&mut self.sent) {
            if self.sends && stream.outbox.unrecorded() < 100 {
                stream.outbox.push(&sent.to_le_bytes());
                *sent += 1;
            }
        }
        let before = self.made(0);
        let (received, started) = (&mut self.received, Instant::now());
        let work = self.service.poll(started, &mut |stream_id, message| {
            let received = &mut received[(stream_id - STREAM) as usize];
            assert_eq!(message, received.to_le_bytes(), "a message is missing or came twice");
            *received += 1;
        })?;
        let took = started.elapsed();
        if self.made(0) != before || took > Duration::from_millis(5) {
            println!("{:?}: a pass of {took:?}, {:?}", self.started.elapsed(), self.made(0));
        }
        self.longest_pass = self.longest_pass.max(took);
        if work == 0 {
            std::thread::park_timeout(Duration::from_micros(100));
        }
        Ok(())
    }

    fn pass_until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) -> TestResult {
        let started = Instant::now();
        while !done(self) {
            self.pass()?;
            if started.elapsed() > PATIENCE {
                return Err(format!("{what} took longer than {PATIENCE:?}").into());
            }
        }
        Ok(())
    }

    fn pass_for(&mut self, time: Duration) -> TestResult {
        let started = Instant::now();
        self.pass_until("a while", |_| started.elapsed() > time)
    }

    /// Runs until messages that are not sent yet have come back, and are recorded.
    fn pass_messages(&mut self) -> TestResult {
        let goals: Vec<u64> = self.sent.iter().map(|sent| sent + 500).collect();
        self.pass_until("the service to work again", |world| {
            goals.iter().enumerate().all(|(index, goal)| {
                let recorded = world.sent[index] - world.service.streams[index].outbox.unrecorded() as u64;
                world.received[index] > *goal && recorded > *goal
            })
        })
    }

    /// Kills servers. A supervisor may start new ones at once.
    fn kill(&mut self, servers: &[Server]) -> TestResult {
        for server in servers {
            self.servers.kill(*server)?;
        }
        self.servers.settings = quick_settings(&self.servers);
        Ok(())
    }

    fn freeze(&mut self, server: Server) -> TestResult {
        // A frozen server can make the other one end, and start again
        self.servers.settings = quick_settings(&self.servers);
        self.servers.signal(server, "STOP")
    }

    /// The service works again, and has made `again` for each stream, no more and no less. Then it
    /// finishes.
    fn recovers_with(self, again: Made) -> TestResult {
        self.streams_recover_with([again; 2])
    }

    fn streams_recover_with(mut self, again: [Made; 2]) -> TestResult {
        self.pass_until("making it again", |world| {
            (0..2).all(|stream| {
                let (made, again) = (world.made(stream), again[stream]);
                made.clients > again.clients
                    && made.archive_connections > again.archive_connections
                    && made.publications > again.publications
                    && made.subscriptions > again.subscriptions
            })
        })?;
        self.pass_messages()?;
        let extra = [self.made(0), self.made(1)].map(|made| Made {
            clients: made.clients - 1,
            archive_connections: made.archive_connections - 1,
            publications: made.publications - 1,
            subscriptions: made.subscriptions - 1,
        });
        assert_eq!(extra, again, "made again");
        self.finish()
    }

    /// Every message has arrived, and the recording has each one once.
    fn finish(mut self) -> TestResult {
        self.sends = false;
        self.pass_until("the last message", |world| {
            let recorded = |stream: &Stream| stream.outbox.unrecorded() == 0;
            world.received == world.sent && world.service.streams.iter().all(recorded)
        })?;
        let repeats: Vec<u64> = self.service.streams.iter().map(|stream| stream.inbox.repeats).collect();
        println!(
            "{:?} messages, {repeats:?} repeats dropped, longest pass {:?}",
            self.sent, self.longest_pass
        );
        // Much less than any time after which something gives up
        assert!(self.longest_pass < *TIMEOUT / 4, "a pass took {:?}", self.longest_pass);
        // Ends the old service, which may use the only replay that the Archive allows
        let streams = std::mem::take(&mut self.service.streams);
        self.service = Service::new(settings(""), &[]);
        for (stream, sent) in streams.into_iter().zip(self.sent.clone()) {
            let recording = stream.inbox.recording_id.ok_or("nothing was recorded")?;
            let recorded = self.read_recording(recording, sent)?;
            assert!(recorded.into_iter().eq(0..sent), "not each message is recorded once");
        }
        Ok(())
    }

    /// The numbers of the first `expected` messages in a recording.
    fn read_recording(&mut self, recording: i64, expected: u64) -> Result<Vec<u64>, Box<dyn Error>> {
        let (client, archive) = connect(&mut self.servers)?;
        let params = AeronArchiveReplayParams::builder()
            .position(0)
            .limit(ReplayLimit::Available)
            .build()?;
        let session = wait_for("a replay", || {
            Ok(archive.start_replay(recording, CHANNEL, STREAM + 2, &params).ok())
        })?;
        let channel = cformat!("aeron:ipc?session-id={}", session.image_session_id());
        let subscription = client.add_subscription(&channel, STREAM + 2, *TIMEOUT)?;
        let mut numbers = Vec::new();
        wait_for("the replay", || {
            subscription.poll_fragments(
                |message, _| numbers.push(u64::from_le_bytes(*message.first_chunk().unwrap())),
                100,
            )?;
            Ok((numbers.len() as u64 >= expected).then_some(()))
        })?;
        Ok(numbers)
    }

    /// Runs a service until it gives up. Returns the reason.
    fn reason_to_stop(&mut self) -> Result<String, Box<dyn Error>> {
        let started = Instant::now();
        while started.elapsed() < PATIENCE {
            if let Err(error) = self.pass() {
                return Ok(error.to_string());
            }
        }
        Err("the service goes on for ever".into())
    }
}

#[test]
#[serial]
fn recovery_from_a_killed_driver_makes_all_again() -> TestResult {
    let mut world = World::working()?;
    world.kill(&[Server::Driver])?;
    world.recovers_with(ONE_OF_EACH)
}

#[test]
#[serial]
fn recovery_from_a_driver_that_stops_cleanly_makes_all_again() -> TestResult {
    let world = World::working()?;
    world.servers.signal(Server::Driver, "TERM")?;
    world.recovers_with(ONE_OF_EACH)
}

#[test]
#[serial]
fn recovery_from_a_killed_driver_and_archive_makes_all_again() -> TestResult {
    let mut world = World::working()?;
    world.kill(&BOTH)?;
    world.recovers_with(ONE_OF_EACH)
}

#[test]
#[serial]
fn recovery_from_a_killed_archive_keeps_the_client() -> TestResult {
    let mut world = World::working()?;
    world.kill(&[Server::Archive])?;
    world.recovers_with(ALL_BUT_THE_CLIENT)
}

#[test]
#[serial]
fn recovery_from_an_archive_that_stops_cleanly_keeps_the_client() -> TestResult {
    let world = World::working()?;
    world.servers.signal(Server::Archive, "TERM")?;
    world.recovers_with(ALL_BUT_THE_CLIENT)
}

/// The driver drops the frozen Archive. When that goes on, it finds out and ends.
#[test]
#[serial]
fn recovery_from_a_frozen_archive_keeps_the_client() -> TestResult {
    let mut world = World::working()?;
    world.freeze(Server::Archive)?;
    world.pass_until("the end of the recording", |world| {
        count(&world.servers.aeron_dir(), AeronCounterTypeId::ArchiveRecordingPosition) == 0
    })?;
    world.servers.signal(Server::Archive, "CONT")?;
    world.recovers_with(ALL_BUT_THE_CLIENT)
}

/// The Archive gives up on the frozen driver too, and its process ends. So it needs a supervisor, also
/// when only the driver has a problem.
#[test]
#[serial]
fn recovery_from_a_frozen_driver_makes_all_again() -> TestResult {
    let mut world = World::working()?;
    let archive = world.servers.process(Server::Archive);
    world.freeze(Server::Driver)?;
    world.pass_until("the end of the Archive", |world| {
        let now = world.servers.process(Server::Archive);
        now.is_some() && now != archive
    })?;
    // Each client looks at the driver every half second. The Archive can be the first to give up
    world.pass_for(*TIMEOUT / 2)?;
    world.servers.signal(Server::Driver, "CONT")?;
    world.recovers_with(ONE_OF_EACH)
}

#[test]
#[serial]
fn recovery_from_a_driver_frozen_for_a_moment_makes_nothing_again() -> TestResult {
    let mut world = World::working()?;
    world.freeze(Server::Driver)?;
    world.pass_for(*TIMEOUT / 2)?;
    world.servers.signal(Server::Driver, "CONT")?;
    world.recovers_with(NOTHING)
}

/// The worst time for a freeze: the driver still looks alive, and the service asks it for one thing
/// after the other. `finish` checks that no pass has waited.
#[test]
#[serial]
fn recovery_from_a_driver_that_freezes_during_the_start_blocks_no_pass() -> TestResult {
    let mut world = World::new(&BOTH, &[])?;
    let levels: [fn(Made) -> u32; 3] = [
        |made| made.clients,
        |made| made.archive_connections,
        |made| made.publications,
    ];
    for level in levels {
        let before = level(world.made(0));
        world.pass_until("a new level", |world| level(world.made(0)) > before)?;
        let clients = world.made(0).clients;
        world.freeze(Server::Driver)?;
        world.pass_for(*TIMEOUT * 5 / 4)?;
        world.servers.signal(Server::Driver, "CONT")?;
        world.pass_until("a new client", |world| world.made(0).clients > clients)?;
    }
    world.pass_messages()?;
    world.finish()
}

/// The conductor thread keeps the client alive without the loop.
#[test]
#[serial]
fn recovery_from_a_stalled_loop_makes_nothing_again() -> TestResult {
    let world = World::working()?;
    std::thread::sleep(*TIMEOUT * 3 / 2);
    world.recovers_with(NOTHING)
}

const SERVICE_DIR: &str = "ERGO_AERON_TEST_SERVICE_DIR";

/// Does nothing by itself. The next test runs it in a process of its own, and freezes that.
#[test]
fn recovery_service_in_its_own_process() -> TestResult {
    let Ok(aeron_dir) = std::env::var(SERVICE_DIR) else {
        return Ok(());
    };
    let mut service = Service::new(settings(&aeron_dir), &[STREAM]);
    let (mut sent, mut received) = (0_u64, 0_u64);
    let mut run_until = |clients: u32, goal: u64| {
        wait_for("the service", || {
            let outbox = &mut service.streams[0].outbox;
            if outbox.unrecorded() < 100 {
                outbox.push(&sent.to_le_bytes());
                sent += 1;
            }
            service.poll(Instant::now(), &mut |_, message| {
                assert_eq!(message, received.to_le_bytes(), "a message is missing or came twice");
                received += 1;
            })?;
            let made = service.streams[0].made;
            Ok((made.clients == clients && received > goal).then_some((made, received)))
        })
    };
    let (_, received) = run_until(1, 500)?;
    println!("\nworking");
    let (made, _) = run_until(2, received + 20_000)?;
    assert_eq!(
        (made.archive_connections, made.publications, made.subscriptions),
        (2, 2, 2)
    );
    Ok(())
}

/// A paused virtual machine or container does the same.
#[test]
#[serial]
fn recovery_from_a_frozen_process_makes_all_again() -> TestResult {
    let mut servers = start_servers(&[])?;
    drop(connect(&mut servers)?);
    let clients = || count(&servers.aeron_dir(), AeronCounterTypeId::ClientHeartbeatTimestamp);
    wait_for("the Archive to be alone", || Ok((clients() == 1).then_some(())))?;
    let mut service = Command::new(std::env::current_exe()?)
        .args(["recovery_service_in_its_own_process", "--exact", "--nocapture"])
        .env(SERVICE_DIR, servers.aeron_dir())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut lines = BufReader::new(service.stdout.take().ok_or("no output")?).lines();
    let working = lines.by_ref().map_while(Result::ok).any(|line| line == "working");
    if working {
        signal(service.id(), "STOP")?;
        let dropped = wait_for("the driver to drop the service", || Ok((clients() == 1).then_some(())));
        signal(service.id(), "CONT")?;
        dropped?;
    }
    let output = service.wait_with_output()?;
    let errors = String::from_utf8_lossy(&output.stderr);
    println!("{errors}");
    assert!(working && output.status.success());
    assert!(errors.contains("service interval exceeded") || errors.contains("client timeout from driver"));
    Ok(())
}

#[test]
#[serial]
fn recovery_from_servers_that_start_later_makes_nothing_again() -> TestResult {
    for first in BOTH {
        let mut world = World::new(&[], &[])?;
        world.pass_for(*TIMEOUT / 4)?;
        assert_eq!(world.made(0), NOTHING);
        world.up = vec![first];
        // Longer than one attempt to connect to the Archive
        world.pass_for(*TIMEOUT * 5 / 4)?;
        assert_eq!(world.made(0).archive_connections, 0);
        world.up = BOTH.to_vec();
        world.pass_messages()?;
        assert_eq!(world.made(0), ONE_OF_EACH, "{first:?} first");
        world.finish()?;
    }
    Ok(())
}

/// The other stream goes on. On this one the subscription goes too, because its publication has ended.
#[test]
#[serial]
fn recovery_from_a_stopped_recording_keeps_the_archive_connection() -> TestResult {
    let mut world = World::working()?;
    let (_client, archive) = connect(&mut world.servers)?;
    let recording = world.service.streams[0].inbox.recording_id;
    let id = archive.next_correlation_id();
    assert!(
        archive
            .proxy()
            .stop_recording_by_identity(id, recording.ok_or("nothing is recorded")?)
    );
    let again = Made {
        publications: 1,
        subscriptions: 1,
        ..NOTHING
    };
    world.streams_recover_with([again, NOTHING])
}

/// The driver starts, and dies each time that the service has connected to it. A connection is no work,
/// so the limit ends this.
#[test]
#[serial]
fn recovery_from_a_driver_that_never_lasts_ends_with_its_reason() -> TestResult {
    let mut world = World::new(&[Server::Driver], &[])?;
    let settings = Settings {
        give_up_after: *TIMEOUT * 2,
        ..settings(&world.servers.aeron_dir())
    };
    world.service = Service::new(settings, &[STREAM]);
    let started = Instant::now();
    let mut clients = 0;
    let reason = loop {
        if let Err(error) = world.pass() {
            break error.to_string();
        }
        if world.made(0).clients > clients {
            clients = world.made(0).clients;
            world.kill(&[Server::Driver])?;
        }
        assert!(started.elapsed() < PATIENCE, "it connects for ever");
    };
    println!("{clients} clients, then: {reason}");
    assert!(clients >= 2);
    Ok(())
}

/// Another program uses the only recording that the Archive allows, and then gives it back.
#[test]
#[serial]
fn recovery_from_an_archive_that_refuses_makes_only_the_publication_again() -> TestResult {
    let mut world = World::new(&BOTH, &["-Daeron.archive.max.concurrent.recordings=1"])?;
    let (_client, archive) = connect(&mut world.servers)?;
    let (local, auto_stop) = (SourceLocation::Local, AutoStop::Enabled);
    let other = archive.start_recording(CHANNEL, STREAM + 9, local, auto_stop)?;
    world.pass_until("some refusals", |world| world.made(0).publications >= 3)?;
    archive.stop_recording_subscription(other)?;
    world.pass_messages()?;
    let publications = world.made(0).publications;
    assert_eq!(
        world.made(0),
        Made {
            publications,
            ..ONE_OF_EACH
        }
    );
    world.finish()
}

/// The Archive takes a request, and does not answer for longer than the service waits. It is still
/// connected, because the driver keeps it for 30 seconds here. So the service asks again.
#[test]
#[serial]
fn recovery_from_a_request_without_an_answer_keeps_the_archive_connection() -> TestResult {
    let patient = [
        "-Daeron.client.liveness.timeout=30000000000",
        "-Daeron.publication.unblock.timeout=31000000000",
    ];
    let mut world = World::new(&BOTH, &patient)?;
    world.pass_until("the connection", |world| world.made(0).archive_connections == 1)?;
    world.freeze(Server::Archive)?;
    world.pass_for(*TIMEOUT * 5 / 4)?;
    world.servers.signal(Server::Archive, "CONT")?;
    world.pass_messages()?;
    assert_eq!(world.made(0), ONE_OF_EACH);
    world.finish()
}

/// Everybody waits for a subscriber that does not read. That is what back pressure is for.
#[test]
#[serial]
fn recovery_from_a_slow_subscriber_makes_nothing_again() -> TestResult {
    let mut world = World::working()?;
    let (client, _archive) = connect(&mut world.servers)?;
    let slow = client.add_subscription(CHANNEL, STREAM, *TIMEOUT)?;
    let (mut received, mut changed) = (0, Instant::now());
    world.pass_until("back pressure", |world| {
        if world.received[0] != received {
            (received, changed) = (world.received[0], Instant::now());
        }
        // Longer than anything that has died could stay hidden
        changed.elapsed() > *TIMEOUT * 5 / 4
    })?;
    // It reads again for a while, and then leaves
    let goal = world.received[0] + 2_000;
    world.pass_until("the slow subscriber", |world| {
        slow.poll_fragments(|_, _| (), 100).unwrap();
        world.received[0] > goal
    })?;
    drop(slow);
    world.recovers_with(NOTHING)
}

/// A plain publication without a subscriber, and a plain subscription whose publisher comes back
/// with a new session. Both handles stay as they are.
#[test]
#[serial]
fn recovery_from_a_partner_that_leaves_makes_nothing_again() -> TestResult {
    let mut servers = start_servers(&[])?;
    let (client, _archive) = connect(&mut servers)?;
    let publication = client.add_publication(CHANNEL, STREAM, *TIMEOUT)?;
    let send = |publication: &AeronPublication, message: &[u8]| {
        publication
            .offer(message)
            .inspect_err(|error| assert!(after_offer(error.clone()).is_ok(), "{error}"))
            .is_ok()
    };
    assert!(!send(&publication, b"nobody listens"));
    for _ in 0..2 {
        let subscriber = client.add_subscription(CHANNEL, STREAM, *TIMEOUT)?;
        wait_for("the subscriber", || Ok(send(&publication, b"hello").then_some(())))?;
        drop(subscriber);
        // For a moment, the log can still take messages, although nobody listens
        wait_for("a refusal", || {
            Ok((!send(&publication, b"nobody listens")).then_some(()))
        })?;
        assert!(!publication.is_connected());
    }
    drop(publication);

    let subscription = client.add_subscription(CHANNEL, STREAM, *TIMEOUT)?;
    let mut sessions = Vec::new();
    for _ in 0..2 {
        let publication = client.add_exclusive_publication(CHANNEL, STREAM, *TIMEOUT)?;
        wait_for("a message", || {
            let _ = publication.offer(b"hello");
            let received = subscription.poll_fragments(|_, header| sessions.push(header.session_id()), 1)?;
            Ok((received > 0).then_some(()))
        })?;
        drop(publication);
        wait_for("the end of the publisher", || {
            subscription.poll_fragments(|_, _| (), 10)?;
            Ok((!subscription.is_connected()).then_some(()))
        })?;
    }
    assert_ne!(sessions[0], sessions[1]);
    Ok(())
}

/// Another program uses the only replay that the Archive allows, and then gives it back.
#[test]
#[serial]
fn recovery_from_a_failed_subscription_makes_only_that_again() -> TestResult {
    let mut world = World::new(&BOTH, &["-Daeron.archive.max.concurrent.replays=1"])?;
    let (client, archive) = connect(&mut world.servers)?;
    let stream = STREAM + 9;
    archive.start_recording(CHANNEL, stream, SourceLocation::Local, AutoStop::Enabled)?;
    let publication = client.add_exclusive_publication(CHANNEL, stream, *TIMEOUT)?;
    let other = wait_for("the other recording", || {
        Ok(archive.poll_for_recording(stream, publication.session_id())?)
    })?;
    let _subscription = client.add_subscription(CHANNEL, stream + 1, *TIMEOUT)?;
    let params = AeronArchiveReplayParams::builder()
        .position(0)
        .limit(ReplayLimit::FollowLive)
        .build()?;
    let replay = archive.start_replay(other.recording_id(), CHANNEL, stream + 1, &params)?;
    world.pass_until("some failures", |world| world.made(0).subscriptions >= 3)?;
    archive.stop_replay(replay)?;
    world.pass_messages()?;
    let subscriptions = world.made(0).subscriptions;
    assert_eq!(
        world.made(0),
        Made {
            subscriptions,
            ..ONE_OF_EACH
        }
    );
    world.finish()
}

#[test]
#[serial]
fn recovery_from_a_wrong_setting_ends_with_its_reason() -> TestResult {
    let mut world = World::new(&BOTH, &["-Daeron.archive.max.concurrent.recordings=0"])?;
    drop(connect(&mut world.servers)?);
    let mut stop_with = |change: &dyn Fn(&mut Settings)| {
        let mut settings = settings(&world.servers.aeron_dir());
        settings.give_up_after = *TIMEOUT / 2;
        change(&mut settings);
        world.service = Service::new(settings, &[STREAM]);
        world.reason_to_stop()
    };
    let reason = stop_with(&|settings| settings.aeron_dir = c"/no/such/directory".into())?;
    assert!(reason.contains("no media driver"), "{reason}");
    let reason = stop_with(&|settings| settings.archive_stream = 7)?;
    assert!(reason.contains("archive connect timeout"), "{reason}");
    let reason = stop_with(&|_| ())?;
    assert!(reason.contains("max concurrent recordings"), "{reason}");
    Ok(())
}

#[test]
#[serial]
fn recovery_from_a_message_that_is_too_long_ends_at_once() -> TestResult {
    let mut world = World::working()?;
    world.service.streams[0].outbox.push(&vec![0; 1 << 20]);
    let reason = world.reason_to_stop()?;
    assert!(reason.contains("too long"), "{reason}");
    Ok(())
}

/// After a crash, `ArchiveTool` can cut the last message off a recording, although it was confirmed. The
/// writer still has it, and sends it again.
#[test]
#[serial]
fn recovery_from_a_recording_that_was_cut_sends_the_last_message_again() -> TestResult {
    const MESSAGE: i64 = 64;
    let mut world = World::new(&BOTH, &[])?;
    world.pass_messages()?;
    world.sends = false;
    world.pass_until("the last message", |world| {
        world.service.streams[0].outbox.unrecorded() == 0 && world.received == world.sent
    })?;
    // Ends the publication, and with it the recording. What the stream keeps stays
    let streams = std::mem::take(&mut world.service.streams);
    world.service = Service::new(settings(&world.servers.aeron_dir()), &[]);
    let (_client, archive) = connect(&mut world.servers)?;
    let recording = streams[0].inbox.recording_id.ok_or("nothing is recorded")?;
    let stop = wait_for("the end of the recording", || Ok(archive.get_stop_position(recording)?))?;
    archive.truncate_recording(recording, stop - MESSAGE)?;

    world.service.streams = streams;
    world.sends = true;
    world.pass_messages()?;
    world.finish()
}

/// The reader expects a message that never comes again, because it has read past it.
#[test]
#[serial]
fn recovery_from_a_missing_message_ends_at_once() -> TestResult {
    let mut world = World::working()?;
    world.service.streams[0].inbox.next -= 1;
    let reason = world.reason_to_stop()?;
    assert!(reason.contains("is missing"), "{reason}");
    Ok(())
}

/// A term of 64 KiB gives the shortest stream, 128 TiB. This one starts just before its end.
#[test]
#[serial]
fn recovery_from_the_last_position_of_a_stream_ends_at_once() -> TestResult {
    const TERM: i32 = 64 * 1024;
    let mut world = World::new(&BOTH, &[])?;
    let (client, archive) = connect(&mut world.servers)?;
    let last = i64::from(TERM) << 31;
    let channel = AeronUriStringBuilder::ipc()?;
    channel.set_initial_position(last - i64::from(TERM), 0, TERM)?;
    archive.start_recording(CHANNEL, STREAM, SourceLocation::Local, AutoStop::Enabled)?;
    let publication = client.add_exclusive_publication(&channel.build()?, STREAM, *TIMEOUT)?;
    let recording = wait_for("the recording", || {
        archive.do_work()?;
        Ok(archive.poll_for_recording(STREAM, publication.session_id())?)
    })?;
    drop(publication);
    wait_for("its end", || Ok(archive.get_stop_position(recording.recording_id())?))?;
    let reason = world.reason_to_stop()?;
    assert!(
        world.sent[0] > 500 && reason.contains("max position exceeded"),
        "{:?} messages, then: {reason}",
        world.sent
    );
    Ok(())
}

/// The connection of an Archive that was killed, stopped or frozen reads as gone as soon as a call on it
/// fails, and stays so.
#[test]
#[serial]
fn archive_check_open_fails_as_soon_as_a_call_does() -> TestResult {
    for how in ["KILL", "TERM", "STOP"] {
        let mut servers = start_servers(&[])?;
        let (_client, archive) = connect(&mut servers)?;
        let (_other_client, other) = connect(&mut servers)?;
        let old = servers.process(Server::Archive);
        servers.signal(Server::Archive, how)?;
        let started = Instant::now();
        let (mut gone, mut failed) = (None, None);
        wait_for("the end of the connection", || {
            if let (None, Err(error)) = (gone, archive.check_open()) {
                let code = AeronArchiveErrorCode::from_native_code(error.native_code().ok_or("no code")?);
                assert_eq!(code, AeronArchiveErrorCode::NotConnected);
                gone = Some(started.elapsed());
            }
            if failed.is_none() && other.do_work().is_err() {
                failed = Some(started.elapsed());
            }
            Ok(gone.zip(failed))
        })
        .map(|(gone, failed)| {
            println!("{how}: the connection is gone after {gone:?}, a call fails after {failed:?}");
            assert!(gone < failed + *TIMEOUT / 4, "the look comes later than the error");
        })?;

        // The frozen one goes on, and the others start again
        if how == "STOP" {
            servers.signal(Server::Archive, "CONT")?;
        }
        servers.settings = quick_settings(&servers);
        wait_for("a new Archive", || {
            servers.keep_running(&BOTH)?;
            let now = servers.process(Server::Archive);
            Ok((now.is_some() && now != old).then_some(()))
        })?;
        let _new = connect(&mut servers)?;
        assert!(archive.check_open().is_err(), "a new Archive does not revive it");
    }
    Ok(())
}

/// `check_open` takes no answers off the connection: the listings on it stay complete.
#[test]
#[serial]
fn archive_check_open_takes_no_answers() -> TestResult {
    let mut servers = start_servers(&[])?;
    let (client, archive) = connect(&mut servers)?;
    let publication = client.add_exclusive_publication(CHANNEL, STREAM, *TIMEOUT)?;
    archive.start_recording(CHANNEL, STREAM, SourceLocation::Local, AutoStop::Enabled)?;
    wait_for("the recording", || {
        archive.do_work()?;
        Ok(archive.poll_for_recording(STREAM, publication.session_id())?)
    })?;

    let found = Rc::new(Cell::new(0));
    let counted = found.clone();
    let on_recording = Handler::new(move |_: &AeronArchiveRecordingDescriptor| counted.set(counted.get() + 1));
    let mut poller = AeronArchiveRecordingDescriptorPoller::new(&archive, 10, &on_recording)?;
    for _ in 0..50 {
        let id = archive.next_correlation_id();
        poller.reset(id, i32::MAX, &on_recording);
        assert!(
            archive
                .proxy()
                .list_recordings_for_uri(id, 0, i32::MAX, CHANNEL, STREAM)
        );
        wait_for("the listing", || {
            archive.check_open()?;
            poller.poll()?;
            Ok(poller.is_dispatch_complete().then_some(()))
        })?;
    }
    assert_eq!(found.get(), 50);
    Ok(())
}

/// Only work ends a row of failures at once. Connecting does not, and a quiet service needs as long as
/// the limit.
#[test]
fn recovery_retries_after_a_pause_and_stops_at_the_limit() {
    let start = Instant::now();
    let at = |seconds: u64| start + Duration::from_secs(seconds);
    let new = || Retry::new(Duration::from_secs(1), Duration::from_secs(10));

    let mut retry = new();
    assert!(retry.is_due(start));
    assert_eq!(retry.failed(start, "a"), Ok(()));
    assert!(!retry.is_due(start) && retry.is_due(at(1)));
    assert_eq!(retry.failed(at(10), "b"), Ok(()));
    assert_eq!(retry.failed(at(11), "c"), Err("c"), "the row began at 0");

    let mut retry = new();
    assert_eq!(retry.failed(start, "a"), Ok(()));
    retry.working();
    assert_eq!(retry.failed(at(11), "b"), Ok(()), "it had worked");
    assert_eq!(retry.failed(at(22), "c"), Err("c"));

    // It connects and fails, again and again
    let mut retry = new();
    for second in 0..=10 {
        assert_eq!(retry.failed(at(second), "a"), Ok(()));
        retry.standing(at(second));
    }
    assert_eq!(retry.failed(at(11), "b"), Err("b"));

    // Nothing to do for a long time, and then a failure
    let mut retry = new();
    assert_eq!(retry.failed(start, "a"), Ok(()));
    retry.standing(at(1));
    retry.standing(at(11));
    assert_eq!(retry.failed(at(12), "b"), Ok(()), "it had stood for 11 seconds");
}

/// Requests through `archive.proxy()` do not wait. A refusal, also a late one, comes from `do_work`.
/// Silence is neither: the Archive can still do what it was asked.
#[test]
#[serial]
fn recovery_requests_tell_success_refusal_and_silence_apart() -> TestResult {
    let mut servers = start_servers(&[])?;
    let (client, archive) = connect(&mut servers)?;
    let (local, auto_stop) = (SourceLocation::Local, AutoStop::Enabled);
    let start = |publication: &AeronExclusivePublication| {
        let channel = cformat!("aeron:ipc?session-id={}", publication.session_id());
        let id = archive.next_correlation_id();
        let before = Instant::now();
        let sent = archive.proxy().start_recording(&channel, STREAM, local, auto_stop, id);
        assert!(sent && before.elapsed() < *TIMEOUT / 4, "{:?}", before.elapsed());
    };
    let refusal = || {
        let error = wait_for("the refusal", || Ok(archive.do_work().err()))?;
        let code = error.native_code().ok_or("no code")?;
        Ok::<_, Box<dyn Error>>(AeronArchiveErrorCode::from_native_code(code))
    };

    let publication = client.add_exclusive_publication(CHANNEL, STREAM, *TIMEOUT)?;
    start(&publication);
    let recording = wait_for("the recording", || {
        archive.do_work()?;
        Ok(archive.poll_for_recording(STREAM, publication.session_id())?)
    })?;
    // Refused at once: the same request again
    start(&publication);
    assert_eq!(refusal()?, AeronArchiveErrorCode::ActiveSubscription);

    // Refused late: the Archive accepts, and then sees that the publication starts at another position
    publication.offer(&[0; 64])?;
    let id = recording.recording_id();
    drop(publication);
    wait_for("the end", || Ok(archive.get_stop_position(id)?))?;
    let publication = client.add_exclusive_publication(CHANNEL, STREAM, *TIMEOUT)?;
    let channel = cformat!("aeron:ipc?session-id={}", publication.session_id());
    let request = archive.next_correlation_id();
    let sent = archive
        .proxy()
        .extend_recording(id, &channel, STREAM, local, auto_stop, request);
    assert!(sent);
    assert_eq!(refusal()?, AeronArchiveErrorCode::InvalidExtension);

    // Silence, from an Archive that is frozen for less than its timeout
    servers.signal(Server::Archive, "STOP")?;
    start(&publication);
    let started = Instant::now();
    while started.elapsed() < *TIMEOUT / 4 {
        archive.do_work()?;
        assert!(archive.poll_for_recording(STREAM, publication.session_id())?.is_none());
    }
    servers.signal(Server::Archive, "CONT")?;
    wait_for("the late recording", || {
        Ok(archive.poll_for_recording(STREAM, publication.session_id())?)
    })?;
    Ok(())
}
