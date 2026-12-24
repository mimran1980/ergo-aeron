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
use example::service::{CHANNEL, Failure, Level, Made, Service, Settings, Step, Stream, Work};
use example::writer::after_offer;

const STREAM: i32 = 5001;

type TestResult = Result<(), Box<dyn Error>>;

static TIMEOUT: LazyLock<Duration> = LazyLock::new(|| {
    let slow = std::env::var_os("ERGO_AERON_VALGRIND").is_some();
    Duration::from_secs(if slow { 10 } else { 2 })
});
/// A test fails when what it waits for takes longer. Nothing else may depend on the speed of the machine.
const PATIENCE: Duration = Duration::from_secs(120);
const BOTH: [Server; 2] = [Server::Driver, Server::Archive];
/// How many messages an outbox takes that are not recorded yet.
const LIMIT: usize = 100;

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

/// The values of the driver's counters of one kind.
fn values(aeron_dir: &str, wanted: AeronCounterTypeId) -> Vec<i64> {
    let mut found = Vec::new();
    // An error means that there is no driver
    let _ = AeronCnc::read(&cformat!("{aeron_dir}"), |cnc| {
        cnc.counters_reader().foreach_typed_counter_fn(|value, _, kind, _, _| {
            if kind == wanted {
                found.push(value);
            }
        });
    });
    found
}

/// Counts the driver's counters of one kind that have a value.
fn count(aeron_dir: &str, wanted: AeronCounterTypeId) -> usize {
    values(aeron_dir, wanted).iter().filter(|value| **value > 0).count()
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
        Ok(context.connect(*TIMEOUT).ok())
    })?;
    Ok((client, archive))
}

/// The numbers of all messages in a recording that has ended, up to its last byte.
fn read_recording(servers: &mut Servers, recording: i64) -> Result<Vec<u64>, Box<dyn Error>> {
    let (client, archive) = connect(servers)?;
    let stop = wait_for("the end of the recording", || Ok(archive.get_stop_position(recording)?))?;
    let params = AeronArchiveReplayParams::builder()
        .position(0)
        .limit(ReplayLimit::Available)
        .build()?;
    let session = wait_for("a replay", || {
        Ok(archive.start_replay(recording, CHANNEL, STREAM + 2, &params).ok())
    })?;
    let channel = cformat!("aeron:ipc?session-id={}", session.image_session_id());
    let subscription = client.add_subscription(&channel, STREAM + 2, PATIENCE)?;
    let (mut numbers, mut end) = (Vec::new(), 0);
    wait_for("the replay", || {
        subscription.poll_fragments(
            |message, header| {
                numbers.push(u64::from_le_bytes(*message.first_chunk().unwrap()));
                end = header.position();
            },
            100,
        )?;
        Ok((end >= stop).then_some(()))
    })?;
    Ok(numbers)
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
    /// How far the clock of the service is ahead. A test turns it to let time pass on any machine.
    ahead: Duration,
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
        let streams = ids.iter().map(|id| Stream::new(*id, LIMIT)).collect();
        let service = Service::new(settings(&servers.aeron_dir()), streams);
        Ok(Self {
            servers,
            up: up.to_vec(),
            service,
            sent: vec![0; ids.len()],
            received: vec![0; ids.len()],
            sends: true,
            ahead: Duration::ZERO,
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
            if self.sends && stream.outbox.push(&sent.to_le_bytes()).is_ok() {
                *sent += 1;
            }
            // One more, if the end of the recording was cut off
            assert!(stream.outbox.unrecorded() <= LIMIT + 1);
        }
        let before = self.made(0);
        let (received, started) = (&mut self.received, Instant::now());
        let work = self.service.poll(started + self.ahead, &mut |stream_id, message| {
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

    /// Makes all levels again. Then nothing happens for twice the limit on the service's clock, and for a
    /// while on the clock of the servers.
    fn start_again_and_stay_quiet(&mut self) -> TestResult {
        let before = self.made(0);
        let streams = std::mem::take(&mut self.service.streams);
        self.service = Service::new(settings(&self.servers.aeron_dir()), streams);
        // The state in which the subscription waits for a publisher. The next one is live
        const AWAIT_LIVE: i64 = 15;
        let sends = self.service.streams[0].sends;
        // The clock must not turn while a request is open: on that clock, its answer would be late
        self.pass_until("every level to be up", |world| {
            let dir = world.servers.aeron_dir();
            let states = values(&dir, AeronCounterTypeId::ArchivePersistentSubscriptionState);
            let made = world.made(0);
            let reads = made.subscriptions > before.subscriptions && states == [AWAIT_LIVE + i64::from(sends)];
            // The new recording has a counter once the Archive has done what the writer asked last
            let records = made.publications > before.publications
                && values(&dir, AeronCounterTypeId::ArchiveRecordingPosition).len() == 1;
            reads && (records || !sends)
        })?;
        // The writer sees that counter on its next pass
        self.pass()?;
        let up = self.made(0);
        let (started, end) = (Instant::now(), self.ahead + 2 * PATIENCE);
        self.pass_until("a quiet time", |world| {
            world.ahead += Duration::from_millis(100);
            world.ahead > end && started.elapsed() > *TIMEOUT
        })?;
        assert_eq!(self.made(0), up, "made again in the quiet time");
        assert_eq!(up.subscriptions, before.subscriptions + 1);
        Ok(())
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
        // A pass that waits for a dead driver or Archive takes the whole timeout. The others take some
        // milliseconds, so there is room for a slow machine
        assert!(
            self.longest_pass < *TIMEOUT * 3 / 4,
            "a pass took {:?}",
            self.longest_pass
        );
        // Ends the old service, which may use the only replay that the Archive allows
        let streams = std::mem::take(&mut self.service.streams);
        self.service = Service::new(settings(""), Vec::new());
        for (stream, sent) in streams.into_iter().zip(self.sent.clone()) {
            let recording = stream.inbox.recording_id.ok_or("nothing was recorded")?;
            let numbers = read_recording(&mut self.servers, recording)?;
            let wrong = numbers
                .iter()
                .zip(0..)
                .position(|(number, expected)| *number != expected);
            assert_eq!(
                (numbers.len() as u64, wrong),
                (sent, None),
                "messages, and the first wrong one"
            );
        }
        Ok(())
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
    // Each client looks at the driver every half second. The Archive can be the first to give up. Longer
    // does no harm, because the driver stays frozen
    world.pass_for(*TIMEOUT)?;
    world.servers.signal(Server::Driver, "CONT")?;
    world.recovers_with(ONE_OF_EACH)
}

#[test]
#[serial]
fn recovery_from_a_driver_frozen_for_a_moment_makes_nothing_again() -> TestResult {
    let mut world = World::working()?;
    world.freeze(Server::Driver)?;
    // The other half is the room for a slow machine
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
        // Until the client has given up, and longer does no harm
        world.pass_for(*TIMEOUT * 2)?;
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
    let mut service = Service::new(settings(&aeron_dir), vec![Stream::new(STREAM, LIMIT)]);
    let (mut sent, mut received) = (0_u64, 0_u64);
    let mut run_until = |clients: u32, goal: u64| {
        wait_for("the service", || {
            if service.streams[0].outbox.push(&sent.to_le_bytes()).is_ok() {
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

/// Every public field of an outbox and an inbox, as text: what the page tells the reader to save.
fn save(stream: &Stream) -> String {
    let (outbox, inbox) = (&stream.outbox, &stream.inbox);
    let mut text = format!(
        "{} {} {} {} {}",
        outbox.next,
        outbox.session_id.unwrap(),
        inbox.recording_id.unwrap(),
        inbox.stored.unwrap_or(-1),
        inbox.next,
    );
    for (message, end) in &outbox.messages {
        let bytes: Vec<String> = message.iter().map(u8::to_string).collect();
        text += &format!("\n{end} {}", bytes.join(" "));
    }
    text
}

fn restore(text: &str) -> Result<Stream, Box<dyn Error>> {
    let numbers = |line: &str| line.split(' ').map(str::parse::<i64>).collect::<Result<Vec<_>, _>>();
    let mut stream = Stream::new(STREAM, LIMIT);
    let mut lines = text.lines();
    let first = numbers(lines.next().ok_or("nothing is saved")?)?;
    stream.outbox.next = first[0] as u64;
    stream.outbox.session_id = Some(first[1] as i32);
    stream.inbox.recording_id = Some(first[2]);
    stream.inbox.stored = Some(first[3]).filter(|position| *position >= 0);
    stream.inbox.next = first[4] as u64;
    for line in lines {
        let line = numbers(line)?;
        let message = line[1..].iter().map(|byte| *byte as u8).collect();
        stream.outbox.messages.push_back((message, line[0]));
    }
    Ok(stream)
}

const NEW_ORDER: &[u8] = b"a new order";
/// The file for the saved state, for a process that makes one.
const SAVE_TO: &str = "ERGO_AERON_TEST_SAVE_TO";
/// The file with the saved state, for a process that goes on from one.
const GO_ON_FROM: &str = "ERGO_AERON_TEST_GO_ON_FROM";

/// Does nothing by itself. The next tests run it as a process that is killed, and then as the new one.
#[test]
fn recovery_service_that_starts_again() -> TestResult {
    let Ok(aeron_dir) = std::env::var(SERVICE_DIR) else {
        return Ok(());
    };
    let stream = match std::env::var(GO_ON_FROM) {
        Ok(file) => restore(&std::fs::read_to_string(file)?)?,
        Err(_) => Stream::new(STREAM, LIMIT),
    };
    let mut service = Service::new(settings(&aeron_dir), vec![stream]);
    let mut delivered = 0_u64;

    if let Ok(file) = std::env::var(SAVE_TO) {
        while delivered < 500 {
            let next = service.streams[0].outbox.next;
            if next < 1_000 {
                let _ = service.streams[0].outbox.push(&next.to_le_bytes());
            }
            service.poll(Instant::now(), &mut |_, _| delivered += 1)?;
        }
        // Save each message before a poll can send it. What the polls then change is not saved any more
        while service.streams[0].outbox.unrecorded() < LIMIT {
            let next = service.streams[0].outbox.next;
            service.streams[0].outbox.push(&next.to_le_bytes()).unwrap();
        }
        std::fs::write(file, save(&service.streams[0]))?;
        let mut told = false;
        loop {
            service.poll(Instant::now(), &mut |_, _| ())?;
            if !told && service.streams[0].outbox.unrecorded() == 0 {
                println!("\nall messages are recorded, and the saved state does not know it");
                told = true;
            }
        }
    }

    let first = service.streams[0].inbox.next;
    let (mut taken, mut new_orders) = (false, 0);
    let started = Instant::now();
    while started.elapsed() < PATIENCE && new_orders == 0 {
        // The saved outbox is full, so it takes the order when some messages are recorded
        taken = taken || service.streams[0].outbox.push(NEW_ORDER).is_ok();
        let result = service.poll(Instant::now(), &mut |_, message| {
            if message == NEW_ORDER {
                new_orders += 1;
            } else {
                assert_eq!(message, (first + delivered).to_le_bytes(), "missing, or twice");
                delivered += 1;
            }
        });
        if let Err(error) = result {
            println!("\nstopped: {error}");
            break;
        }
    }
    println!("\ndelivered {delivered} old messages and {new_orders} new ones");
    println!("{} messages wait", service.streams[0].outbox.unrecorded());
    Ok(())
}

/// Runs a service that saves its state and is killed, and then a new one. Returns the new one's output.
fn start_again(servers: &Servers, with_the_saved_state: bool) -> Result<String, Box<dyn Error>> {
    let file = servers.root.join("saved-state");
    let process = |variable: Option<&str>| -> Result<Command, Box<dyn Error>> {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["recovery_service_that_starts_again", "--exact", "--nocapture"])
            .env(SERVICE_DIR, servers.aeron_dir())
            .stdout(Stdio::piped());
        command.envs(variable.map(|variable| (variable, &file)));
        Ok(command)
    };
    let mut first = process(Some(SAVE_TO))?.spawn()?;
    let mut lines = BufReader::new(first.stdout.take().ok_or("no output")?).lines();
    let all_recorded = |line: String| line.starts_with("all messages are recorded");
    let recorded = lines.by_ref().map_while(Result::ok).any(all_recorded);
    first.kill()?;
    first.wait()?;
    assert!(recorded);

    let second = process(with_the_saved_state.then_some(GO_ON_FROM))?
        .spawn()?
        .wait_with_output()?;
    let output = String::from_utf8(second.stdout)?;
    println!("{output}");
    assert!(second.status.success());
    Ok(output)
}

/// A new process without the state of the old one would give a new order the number of an old one, and
/// every reader would drop it as a repeat. So the service refuses.
#[test]
#[serial]
fn recovery_from_a_restart_without_the_saved_state_ends_with_its_reason() -> TestResult {
    let mut servers = start_servers(&[])?;
    drop(connect(&mut servers)?);
    let output = start_again(&servers, false)?;
    assert!(output.contains("does not know"), "the service went on");
    assert!(output.contains("delivered 0 old messages and 0 new ones"));
    assert!(output.contains("1 messages wait"), "the new order is still there");
    Ok(())
}

/// With the saved state, the new process loses nothing and delivers nothing twice. The recording can
/// have repeats, because the old process sent messages after it had saved them. The readers drop those.
#[test]
#[serial]
fn recovery_from_a_restart_with_the_saved_state_goes_on() -> TestResult {
    let mut servers = start_servers(&[])?;
    drop(connect(&mut servers)?);
    let output = start_again(&servers, true)?;
    assert!(output.contains("and 1 new ones"));

    let saved = restore(&std::fs::read_to_string(servers.root.join("saved-state"))?)?;
    let recording = saved.inbox.recording_id.ok_or("no recording")?;
    let mut expected = 0;
    for number in read_recording(&mut servers, recording)? {
        assert!(number <= expected, "message {expected} is missing");
        expected = expected.max(number + 1);
    }
    assert_eq!(
        expected,
        saved.outbox.next + 1,
        "the messages of the old process, and the new order"
    );
    Ok(())
}

/// A subscriber that stays, but never reads again. The limit ends that, before the messages take all
/// the memory.
#[test]
#[serial]
fn recovery_from_a_subscriber_that_never_reads_again_ends_with_its_reason() -> TestResult {
    let mut world = World::working()?;
    let (client, _archive) = connect(&mut world.servers)?;
    let _stuck = client.add_subscription(CHANNEL, STREAM, PATIENCE)?;
    // Long enough for a slow machine to make the levels again
    let settings = Settings {
        give_up_after: *TIMEOUT * 4,
        ..settings(&world.servers.aeron_dir())
    };
    let streams = std::mem::take(&mut world.service.streams);
    world.service = Service::new(settings, streams);
    let reason = world.reason_to_stop()?;
    assert!(reason.contains("to be recorded"), "{reason}");
    let outbox = &mut world.service.streams[0].outbox;
    assert!(outbox.push(b"one more").is_err(), "the outbox has a limit");
    Ok(())
}

/// A stream that only reads: another service sends and records, and the reader gets the recording ID.
#[test]
#[serial]
fn recovery_of_a_service_that_only_reads_makes_only_its_subscription_again() -> TestResult {
    let mut world = World::new(&BOTH, &[])?;
    world.pass_messages()?;
    let mut stream = Stream::new(STREAM, 0);
    stream.sends = false;
    stream.inbox.recording_id = world.service.streams[0].inbox.recording_id;
    let mut reader = Service::new(settings(&world.servers.aeron_dir()), vec![stream]);
    let mut received = 0_u64;
    // Both services go on in turn. A reader that stops would hold the writer
    let mut both_until = |world: &mut World, done: &dyn Fn(&World, u64) -> bool| {
        world.pass_until("the reader", |world| {
            let poll = reader.poll(Instant::now(), &mut |_, message| {
                assert_eq!(message, received.to_le_bytes(), "a message is missing or came twice");
                received += 1;
            });
            poll.unwrap();
            done(world, received)
        })
    };
    // During the replay it would go on by itself. The two are the service's own and this reader
    let joined = AeronCounterTypeId::ArchivePersistentSubscriptionLiveJoinedCount;
    both_until(&mut world, &|world, _| count(&world.servers.aeron_dir(), joined) == 2)?;
    world.kill(&[Server::Archive])?;
    both_until(&mut world, &|world, _| world.made(0).publications == 2)?;
    let goal = world.sent[0] + 500;
    both_until(&mut world, &|_, received| received > goal)?;
    assert_eq!(
        reader.streams[0].made,
        Made {
            clients: 1,
            subscriptions: 2,
            ..NOTHING
        }
    );
    drop(reader);
    world.finish()
}

/// A stream without new messages is no trouble, however long that lasts: not before the first message, not
/// for a reader that has just come back, and not for one whose publisher has gone.
#[test]
#[serial]
fn recovery_from_a_long_quiet_time_is_not_needed() -> TestResult {
    let mut world = World::new(&BOTH, &[])?;
    world.sends = false;
    world.pass_until("the recording", |world| {
        world.service.streams[0].inbox.recording_id.is_some()
    })?;
    world.start_again_and_stay_quiet()?;

    world.sends = true;
    world.pass_messages()?;
    world.sends = false;
    world.pass_until("the last message", |world| {
        world.service.streams[0].outbox.unrecorded() == 0 && world.received == world.sent
    })?;
    // The new subscription starts with a replay
    world.start_again_and_stay_quiet()?;

    // Now without a publisher. The recording has ended
    world.service.streams[0].sends = false;
    world.start_again_and_stay_quiet()?;

    world.service.streams[0].sends = true;
    world.sends = true;
    world.pass_messages()?;
    world.finish()
}

/// A restarted reader with an old position replays for longer than the limit, and all of it is repeats.
/// The replay moves, so the service goes on and its loop does not slow down.
#[test]
#[serial]
fn recovery_from_an_old_position_replays_for_longer_than_the_limit() -> TestResult {
    let mut world = World::new(&BOTH, &[])?;
    world.pass_until("a long recording", |world| world.sent[0] >= 10_000)?;
    world.sends = false;
    world.pass_until("the last message", |world| {
        world.service.streams[0].outbox.unrecorded() == 0 && world.received == world.sent
    })?;
    let mut streams = std::mem::take(&mut world.service.streams);
    streams[0].sends = false;
    streams[0].inbox.stored = None;
    world.service = Service::new(settings(&world.servers.aeron_dir()), streams);
    let first = world.service.streams[0].inbox.repeats;
    let started = Instant::now();
    while world.service.streams[0].inbox.repeats < first + world.sent[0] {
        let before = world.service.streams[0].inbox.repeats;
        let now = Instant::now() + world.ahead;
        let moved = world.service.poll(now, &mut |_, _| panic!("a repeat was delivered"))?;
        let repeats = world.service.streams[0].inbox.repeats - before;
        assert!(moved > 0 || repeats == 0, "the loop would slow down during the replay");
        if repeats > 0 {
            // On the service's clock, the replay takes 1,000 polls or more, and each of them this long
            world.ahead += PATIENCE / 400;
        }
        assert!(started.elapsed() < PATIENCE, "the replay does not end");
    }
    assert!(world.ahead > 2 * PATIENCE, "the replay was too short to show anything");
    world.service.streams[0].sends = true;
    world.sends = true;
    world.pass_messages()?;
    world.finish()
}

/// One confirmed message is work, also when it stays in the outbox. Otherwise a service that works
/// again could still give up.
#[test]
#[serial]
fn recovery_counts_each_confirmed_message_as_work() -> TestResult {
    let mut world = World::new(&BOTH, &[])?;
    world.sends = false;
    world.pass_until("the publication", |world| {
        world.service.streams[0].inbox.recording_id.is_some()
    })?;
    for message in 0..3 {
        let next = world.sent[0].to_le_bytes();
        world.service.streams[0].outbox.push(&next).unwrap();
        world.sent[0] += 1;
        let mut work = 0;
        let mut poll = || -> Result<i32, Box<dyn Error>> {
            let received = &mut world.received[0];
            work += world.service.poll(Instant::now(), &mut |_, _| *received += 1)?;
            Ok(work)
        };
        wait_for("the message, recorded and delivered", || {
            Ok((poll()? >= 2).then_some(()))
        })?;
        // No more than that comes after it
        let started = Instant::now();
        while started.elapsed() < *TIMEOUT / 4 {
            assert_eq!(poll()?, 2, "message {message} was recorded and delivered");
        }
    }
    world.finish()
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
        // The driver can do that half a second before the client counts its own pause as too long
        std::thread::sleep(*TIMEOUT);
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
        if first == Server::Driver {
            world.pass_until("the client", |world| world.made(0).clients == 1)?;
        }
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
    // Long enough for a slow machine to start a second driver
    let settings = Settings {
        give_up_after: *TIMEOUT * 4,
        ..settings(&world.servers.aeron_dir())
    };
    world.service = Service::new(settings, vec![Stream::new(STREAM, LIMIT)]);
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
/// there, because the driver keeps it for 30 seconds here. The service makes a new connection, because
/// the old one can refuse to be asked again.
#[test]
#[serial]
fn recovery_from_a_request_without_an_answer_connects_to_the_archive_again() -> TestResult {
    let patient = [
        "-Daeron.client.liveness.timeout=30000000000",
        "-Daeron.publication.unblock.timeout=31000000000",
    ];
    let mut world = World::new(&BOTH, &patient)?;
    world.pass_until("the connection", |world| world.made(0).archive_connections == 1)?;
    world.freeze(Server::Archive)?;
    // Until the service has given up on the answer. Longer does no harm, up to the 30 seconds
    world.pass_for(*TIMEOUT * 2)?;
    world.servers.signal(Server::Archive, "CONT")?;
    world.pass_messages()?;
    assert_eq!(
        world.made(0),
        Made {
            archive_connections: 2,
            ..ONE_OF_EACH
        }
    );
    world.finish()
}

/// Everybody waits for a subscriber that does not read. That is what back pressure is for.
#[test]
#[serial]
fn recovery_from_a_slow_subscriber_makes_nothing_again() -> TestResult {
    let mut world = World::working()?;
    let (client, _archive) = connect(&mut world.servers)?;
    let slow = client.add_subscription(CHANNEL, STREAM, PATIENCE)?;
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
    let publication = client.add_publication(CHANNEL, STREAM, PATIENCE)?;
    let send = |publication: &AeronPublication, message: &[u8]| {
        publication
            .offer(message)
            .inspect_err(|error| assert!(after_offer(error.clone()).is_ok(), "{error}"))
            .is_ok()
    };
    assert!(!send(&publication, b"nobody listens"));
    for _ in 0..2 {
        let subscriber = client.add_subscription(CHANNEL, STREAM, PATIENCE)?;
        wait_for("the subscriber", || Ok(send(&publication, b"hello").then_some(())))?;
        drop(subscriber);
        // For a moment, the log can still take messages, although nobody listens
        wait_for("a refusal", || {
            Ok((!send(&publication, b"nobody listens")).then_some(()))
        })?;
        assert!(!publication.is_connected());
    }
    drop(publication);

    let subscription = client.add_subscription(CHANNEL, STREAM, PATIENCE)?;
    let mut sessions = Vec::new();
    for _ in 0..2 {
        let publication = client.add_exclusive_publication(CHANNEL, STREAM, PATIENCE)?;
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
    let publication = client.add_exclusive_publication(CHANNEL, stream, PATIENCE)?;
    let other = wait_for("the other recording", || {
        Ok(archive.poll_for_recording(stream, publication.session_id())?)
    })?;
    let _subscription = client.add_subscription(CHANNEL, stream + 1, PATIENCE)?;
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
        // Longer than one attempt to connect, also on a slow machine
        settings.give_up_after = *TIMEOUT * 2;
        change(&mut settings);
        world.service = Service::new(settings, vec![Stream::new(STREAM, LIMIT)]);
        world.reason_to_stop()
    };
    let reason = stop_with(&|settings| settings.aeron_dir = c"/no/such/directory".into())?;
    assert!(reason.contains("no media driver"), "{reason}");
    let reason = stop_with(&|settings| settings.archive_stream = 7)?;
    assert!(reason.contains("archive connect timeout"), "{reason}");
    let reason = stop_with(&|_| ())?;
    assert!(reason.contains("max recordings exceeded"), "{reason}");
    Ok(())
}

#[test]
#[serial]
fn recovery_from_a_message_that_is_too_long_ends_at_once() -> TestResult {
    let mut world = World::working()?;
    world.pass_until("a free place in the outbox", |world| {
        world.service.streams[0].outbox.push(&vec![0; 1 << 20]).is_ok()
    })?;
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
    world.service = Service::new(settings(&world.servers.aeron_dir()), Vec::new());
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
    let publication = client.add_exclusive_publication(&channel.build()?, STREAM, PATIENCE)?;
    let recording = wait_for("the recording", || {
        archive.do_work()?;
        Ok(archive.poll_for_recording(STREAM, publication.session_id())?)
    })?;
    world.service.streams[0].outbox.session_id = Some(publication.session_id());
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
            // The two clients find out by themselves, so on a slow machine not at the same moment
            assert!(gone < failed + *TIMEOUT, "the look comes later than the error");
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
    let publication = client.add_exclusive_publication(CHANNEL, STREAM, PATIENCE)?;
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

#[test]
fn recovery_retries_after_a_pause() {
    let start = Instant::now();
    let mut retry = Retry::new(Duration::from_secs(1), Duration::from_secs(10));
    assert!(retry.is_due(start));
    assert!(!retry.waiting(start));
    assert!(retry.is_due(start), "waiting needs no pause");
    assert!(!retry.failed(start));
    assert!(!retry.is_due(start) && retry.is_due(start + Duration::from_secs(1)));
}

/// A level with a limit of 120 seconds, and a clock that the test turns.
struct Clock {
    level: Level<()>,
    now: Instant,
}

impl Clock {
    fn new() -> Self {
        let settings = Settings {
            give_up_after: Duration::from_secs(120),
            ..settings("")
        };
        Self {
            level: Level::new(&settings),
            now: Instant::now(),
        }
    }

    /// Runs the level ten times a second. Returns whether it goes on.
    fn goes_on(&mut self, seconds: u64, step: fn() -> Result<Step, Failure>) -> bool {
        (0..seconds * 10).all(|_| {
            self.now += Duration::from_millis(100);
            self.level.run(self.now, |()| step()).is_ok()
        })
    }
}

fn waits() -> Result<Step, Failure> {
    Ok(Step::Waiting("a test"))
}
fn rests() -> Result<Step, Failure> {
    Ok(Step::Up(Work::default()))
}
fn repeats() -> Result<Step, Failure> {
    Ok(Step::Up(Work {
        moved: 10,
        ..Work::default()
    }))
}
fn works() -> Result<Step, Failure> {
    Ok(Step::Up(Work {
        new: 1,
        moved: 1,
        trouble: false,
    }))
}
/// This level is up, and one below it is not.
fn trouble_below() -> Result<Step, Failure> {
    Ok(Step::Up(Work {
        trouble: true,
        ..Work::default()
    }))
}
fn fails() -> Result<Step, Failure> {
    Err(Failure::Again("a test".into()))
}

/// Connecting ends nothing, and neither do repeats: a service can do both and fail again for ever.
#[test]
fn recovery_limit_ends_what_makes_no_progress() {
    for trouble in [waits, fails] {
        let mut clock = Clock::new();
        assert!(clock.goes_on(119, trouble) && !clock.goes_on(2, trouble));
    }
    for between in [rests, repeats] {
        let mut clock = Clock::new();
        let mut again = || clock.goes_on(1, waits) && clock.goes_on(1, between) && clock.goes_on(1, fails);
        assert!((0..59).all(|_| again()), "two of three seconds count");
        assert!(!(0..2).all(|_| again()));
    }
    // The level below has its own limit. Here it only counts when this level fails too
    let mut clock = Clock::new();
    assert!(clock.goes_on(300, trouble_below) && !clock.goes_on(1, fails));
}

/// A long replay of old messages is no reason to stop, and a new message ends all trouble.
#[test]
fn recovery_limit_starts_again_when_something_moves() {
    let mut clock = Clock::new();
    assert!(clock.goes_on(119, waits) && clock.goes_on(300, repeats) && clock.goes_on(119, waits));
    let mut clock = Clock::new();
    assert!(clock.goes_on(119, fails) && clock.goes_on(1, works) && clock.goes_on(119, fails));
}

/// The time in which everything was fine does not count.
#[test]
fn recovery_limit_leaves_out_the_time_in_which_all_was_well() {
    let mut clock = Clock::new();
    assert!(clock.goes_on(30, waits) && clock.goes_on(95, rests));
    assert!(clock.goes_on(119, waits), "the first order after a quiet time");
    assert!(!clock.goes_on(2, waits));

    let mut clock = Clock::new();
    assert!(clock.goes_on(30, fails) && clock.goes_on(95, rests));
    assert!(clock.goes_on(60, fails), "a second failure after a quiet time");
}

/// A process that was frozen, for example with its virtual machine, has not waited in that time.
#[test]
fn recovery_limit_leaves_out_the_time_in_which_the_process_stood_still() {
    let mut clock = Clock::new();
    assert!(clock.goes_on(1, waits));
    clock.now += Duration::from_secs(600);
    assert!(clock.goes_on(100, waits));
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
        // A request that waits for the frozen Archive takes 10 seconds
        assert!(sent && before.elapsed() < *TIMEOUT / 2, "{:?}", before.elapsed());
    };
    let refusal = || {
        let error = wait_for("the refusal", || Ok(archive.do_work().err()))?;
        let code = error.native_code().ok_or("no code")?;
        Ok::<_, Box<dyn Error>>(AeronArchiveErrorCode::from_native_code(code))
    };

    let publication = client.add_exclusive_publication(CHANNEL, STREAM, PATIENCE)?;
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
    let publication = client.add_exclusive_publication(CHANNEL, STREAM, PATIENCE)?;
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
