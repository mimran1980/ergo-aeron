//! A driver that is killed and restarted while a publisher and a subscriber are busy, as when
//! Kubernetes replaces a driver pod.

#[allow(dead_code)] // this file uses a part of the shared helper
mod common;

use common::{Driver, TestResult};
use ergo_aeron::{Aeron, AeronCError, AeronContext, AeronErrorType, IntoCString};
use std::ffi::CStr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::{Duration, Instant};

const BINARY: &str = env!("CARGO_BIN_EXE_aeronmd");
const STREAM: i32 = 1001;
const HANG_LIMIT: Duration = Duration::from_secs(30);

/// What the two application threads tell the test while they run.
struct Progress {
    stop_publisher: AtomicBool,
    stop_subscriber: AtomicBool,
    /// The first number the publisher sends after it has reconnected, or -1 before that.
    first_after_restart: AtomicI64,
    /// The last number the subscriber received, or -1.
    last_received: AtomicI64,
}

/// Stops both threads when the test ends early, so that they never outlive the driver's directory.
struct StopOnDrop<'a>(&'a Progress);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.stop_publisher.store(true, Ordering::Release);
        self.0.stop_subscriber.store(true, Ordering::Release);
    }
}

fn connect(dir: &Path) -> Result<Aeron, AeronCError> {
    let context = AeronContext::new()?;
    context.set_dir(&dir.to_string_lossy().into_c_string())?;
    // As the driver's own timeout. It must stay above 1 s, how often the driver writes its heartbeat.
    context.set_driver_timeout(Duration::from_millis(2_500))?;
    context.set_keepalive_interval(Duration::from_millis(50))?;
    let client = Aeron::new(&context)?;
    client.start()?;
    Ok(client)
}

/// Why a closed client was lost. Aeron closes the client just before it reports the last error.
fn reason_lost(client: &Aeron) -> Option<AeronErrorType> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let reason = client.last_error().map(|error| error.kind());
        if reason == Some(AeronErrorType::ClientErrorDriverTimeout) || Instant::now() > deadline {
            return reason;
        }
        std::thread::park_timeout(Duration::from_micros(200));
    }
}

/// Sends 0, 1, 2 and so on. A refused number is sent again, an accepted one is not. When the
/// client fails it is dropped and built again. Returns how many numbers were accepted and why
/// each client was lost.
fn publish(dir: &Path, channel: &CStr, progress: &Progress) -> (i64, Vec<Option<AeronErrorType>>) {
    let mut next = 0_i64;
    let mut lost = Vec::new();
    let stopped = || progress.stop_publisher.load(Ordering::Acquire);
    while !stopped() {
        // Both fail while the driver is down, so an application tries again
        let Ok(client) = connect(dir) else { continue };
        let Ok(publication) = client.add_publication(channel, STREAM, Duration::from_secs(1)) else {
            continue;
        };
        if !lost.is_empty() {
            progress.first_after_restart.store(next, Ordering::Release);
        }
        while !stopped() && !client.is_closed() {
            match publication.offer(&next.to_le_bytes()) {
                Ok(_) => next += 1,
                Err(refused) if refused.is_retryable() => std::thread::park_timeout(Duration::from_micros(50)),
                Err(error) => assert!(client.is_closed(), "{error:?}"),
            }
        }
        if client.is_closed() {
            lost.push(reason_lost(&client));
        }
    }
    (next, lost)
}

/// Collects the numbers in the order they arrive, and builds the client again when it fails.
/// Returns them with the reason each client was lost and when the first number came after that.
fn subscribe(
    dir: &Path,
    channel: &CStr,
    progress: &Progress,
) -> (Vec<i64>, Vec<Option<AeronErrorType>>, Option<Instant>) {
    let mut received = Vec::new();
    let mut lost = Vec::new();
    let mut resumed = None;
    let stopped = || progress.stop_subscriber.load(Ordering::Acquire);
    while !stopped() {
        let Ok(client) = connect(dir) else { continue };
        let Ok(subscription) = client.add_subscription(channel, STREAM, Duration::from_secs(1)) else {
            continue;
        };
        while !stopped() && !client.is_closed() {
            let polled = subscription.poll_fragments(
                |data, _| received.push(i64::from_le_bytes(data.try_into().expect("an 8-byte message"))),
                256,
            );
            match polled {
                Ok(0) => std::thread::park_timeout(Duration::from_micros(50)),
                Ok(_) => {
                    if !lost.is_empty() {
                        resumed.get_or_insert_with(Instant::now);
                    }
                    progress
                        .last_received
                        .store(received[received.len() - 1], Ordering::Release);
                }
                Err(error) => assert!(client.is_closed(), "{error:?}"),
            }
        }
        if client.is_closed() {
            lost.push(reason_lost(&client));
        }
    }
    (received, lost, resumed)
}

fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let started = Instant::now();
    while !condition() {
        assert!(started.elapsed() < HANG_LIMIT, "no {what} after {HANG_LIMIT:?}");
        std::thread::park_timeout(Duration::from_micros(200));
    }
}

/// An application survives a driver restart by dropping the failed client and building it again.
/// Messages in flight when the driver dies are lost, and no message is repeated or reordered.
///
/// Most of the 3 s this takes is the 2.5 s driver timeout, which is the behaviour under test: the
/// driver refuses to start while its predecessor's last heartbeat is younger than that.
#[test]
fn publisher_and_subscriber_recover_when_the_driver_is_killed_and_restarted() -> TestResult {
    let settings = [
        "-Daeron.driver.timeout=2500",
        // Aeron's default. With `true`, the refused restart below deletes the dead driver's
        // directory as it exits, and the next one starts at once.
        "-Daeron.dir.delete.on.shutdown=false",
    ];
    let mut driver = Driver::start(BINARY, &settings)?;
    let dir = driver.dir.clone();
    let address = std::net::UdpSocket::bind("127.0.0.1:0")?.local_addr()?;
    let channel = format!("aeron:udp?endpoint={address}|term-length=64k").into_c_string();
    let progress = Progress {
        stop_publisher: AtomicBool::new(false),
        stop_subscriber: AtomicBool::new(false),
        first_after_restart: AtomicI64::new(-1),
        last_received: AtomicI64::new(-1),
    };
    let last_received = || progress.last_received.load(Ordering::Acquire);
    let first_after_restart = || progress.first_after_restart.load(Ordering::Acquire);
    std::thread::scope(|scope| {
        let _stop = StopOnDrop(&progress);
        let publisher = scope.spawn(|| publish(&dir, &channel, &progress));
        let subscriber = scope.spawn(|| subscribe(&dir, &channel, &progress));
        wait_until("traffic", || last_received() >= 1_000);

        driver.kill()?;
        // What an operator sees when the driver comes back too soon. A host without
        // `/sys/devices/system/cpu/cpu0/topology/die_id`, such as an AWS Graviton VM, prints the
        // other text: Aeron still holds the error from reading that file.
        let (status, stderr) = driver.start_too_soon()?;
        assert_eq!(status.code(), Some(1), "{stderr}");
        let reason = if stderr.contains("aeron_topology_read_sysfs_cpu_file") {
            "CnC check error"
        } else {
            "Active media driver detected"
        };
        let refusal = format!("{reason}: {}", dir.join("cnc.dat").display());
        assert!(stderr.contains(&refusal), "{stderr}");
        let restarted = driver.start_again()?;

        wait_until("traffic after the restart", || {
            first_after_restart() >= 0 && last_received() >= first_after_restart() + 1_000
        });
        progress.stop_publisher.store(true, Ordering::Release);
        let (accepted, publisher_lost) = publisher.join().map_err(|_| "the publisher panicked")?;
        wait_until("last message", || last_received() == accepted - 1);
        progress.stop_subscriber.store(true, Ordering::Release);
        let (received, subscriber_lost, resumed) = subscriber.join().map_err(|_| "the subscriber panicked")?;

        assert_eq!(publisher_lost, [Some(AeronErrorType::ClientErrorDriverTimeout)]);
        assert_eq!(subscriber_lost, [Some(AeronErrorType::ClientErrorDriverTimeout)]);
        // Only the messages in flight when the driver died are missing: the last ones that the old
        // publication accepted
        let first = first_after_restart();
        let split = received.partition_point(|&number| number < first);
        assert!(
            received[..split].iter().copied().eq(0..split as i64),
            "a message before the kill is missing, repeated or out of order"
        );
        assert!(
            received[split..].iter().copied().eq(first..accepted),
            "a message accepted after the restart is missing, repeated or out of order"
        );
        let resumed = resumed
            .and_then(|resumed| resumed.checked_duration_since(restarted))
            .ok_or("no message after the restart")?;
        println!(
            "first message {resumed:?} after the restart, {} of {first} messages lost with the old driver",
            first - split as i64
        );
        assert!(resumed < Duration::from_secs(5), "{resumed:?}");
        Ok(())
    })
}
