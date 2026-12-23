//! Linux IPC ping-pong with an embedded driver. See docs/hugepages.md for mount and sizing instructions.

#[allow(dead_code, reason = "the shared argument parser only accepts message counts")]
mod benchmark_support;

use benchmark_support::{MessageCounts, print_histogram, spawn_peer};
use ergo_aeron::*;
use hdrhistogram::Histogram;
use std::env;
use std::error::Error;
use std::ffi::{CStr, CString};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const PAGE: usize = 2 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(5);
const MOUNT: &str = "This example requires Linux hugetlbfs with 2 MiB pages. On a dedicated host run
sudo sysctl -w vm.nr_hugepages=256
sudo mkdir -p /mnt/huge
sudo mount -t hugetlbfs -o pagesize=2M,size=512M,uid=$(id -u) none /mnt/huge
For a tmpfs comparison use --dir /dev/shm/aeron --allow-tmpfs";

fn main() {
    if let Err(error) = example() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn example() -> Result<()> {
    let mut dir = match env::var("AERON_DIR") {
        Ok(value) => value,
        Err(env::VarError::NotPresent) => "/mnt/huge/aeron".into(),
        Err(error) => return Err(error.into()),
    };
    let mut allow_tmpfs = false;
    let mut counts = MessageCounts {
        warmup: 100_000,
        measured: 1_000_000,
    };
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--dir" => dir = args.next().ok_or("missing directory")?,
            "--allow-tmpfs" => allow_tmpfs = true,
            "--messages" => counts.measured = args.next().ok_or("missing message count")?.parse()?,
            "--warmup" => counts.warmup = args.next().ok_or("missing warmup count")?.parse()?,
            _ => return Err(format!("unknown argument {arg}").into()),
        }
    }
    if counts.measured == 0 {
        return Err("--messages must be positive".into());
    }

    let histogram = run(checked_directory(&dir, allow_tmpfs)?, &counts)?;
    report(&histogram);
    Ok(())
}

fn report(histogram: &Histogram<u64>) {
    print_histogram(histogram);
    // Keep the occupied HDR buckets for pooling across repetitions in the x86 lab.
    if env::var_os("RTT_HISTOGRAM").is_some() {
        print!("hdr,{},{}", histogram.len(), histogram.min());
        for bin in histogram.iter_recorded() {
            print!(",{}:{}", bin.value_iterated_to(), bin.count_at_value());
        }
        println!();
    }
}

fn checked_directory(dir: &str, allow_tmpfs: bool) -> Result<AeronDriverContext> {
    // Resolve symlinks before the report looks up the mount by path. Aeron recreates its directory.
    let path = std::path::absolute(dir)?;
    let parent = path
        .parent()
        .ok_or(MOUNT)?
        .canonicalize()
        .map_err(|e| format!("{dir}: {e}. {MOUNT}"))?;
    let path = parent.join(path.file_name().ok_or(MOUNT)?);
    let context = AeronDriverContext::new()?;
    context.set_dir(&CString::new(path.to_str().ok_or("non-UTF-8 directory")?)?)?;
    let report = environment::inspect_environment(&context);
    let mount = report.mount.ok_or(MOUNT)?;
    let huge = mount.filesystem == "hugetlbfs" && mount.options.split(',').any(|o| o == "pagesize=2M");
    let tmpfs = allow_tmpfs && mount.filesystem == "tmpfs" && path.starts_with("/dev/shm");
    if !(huge || tmpfs) {
        return Err(format!("{dir} is on {}. {MOUNT}", mount.filesystem).into());
    }
    if path != report.directory || path.try_exists()? || path.is_symlink() {
        return Err("use a fresh Aeron directory, never an existing driver or mount point".into());
    }
    println!("{} on {} ({})", path.display(), mount.filesystem, mount.options);
    Ok(context)
}

fn run(context: AeronDriverContext, counts: &MessageCounts) -> Result<Histogram<u64>> {
    context.set_file_page_size(PAGE)?;
    context.set_ipc_term_buffer_length(8 * PAGE)?;
    context.set_term_buffer_length(8 * PAGE)?;
    context.set_term_buffer_sparse_file(false)?;
    context.set_dir_delete_on_shutdown(true)?;
    let dir = CString::new(context.get_dir_owned())?;
    let driver = AeronDriver::new(&context).map_err(AeronCError::capture_errmsg)?;
    // Run all driver agents on background threads, until this drops.
    let _driver = driver.start()?;

    let running = Arc::new(AtomicBool::new(true));
    let pong_dir = dir.clone();
    let pong = spawn_peer("pong", running.clone(), move |running| {
        let (_client, tx, rx) = connect(&pong_dir, 2, 1, "PONG_CPU")?;
        while running.load(Ordering::Acquire) {
            let mut echo = Ok(());
            rx.poll_fragments(|data, _| echo = send(&tx, data, running), 1)?;
            echo?;
        }
        Ok(())
    })?;
    let result = ping(&dir, counts, &running);
    running.store(false, Ordering::Release);
    pong.join().map_err(|_| "pong thread failed")??;
    result
}

fn connect(
    dir: &CStr,
    out: i32,
    input: i32,
    pin: &str,
) -> Result<(Aeron, AeronExclusivePublication, AeronSubscription)> {
    let context = AeronContext::new()?;
    context.set_dir(dir)?;
    context.set_pre_touch_mapped_memory(true)?;
    let client = Aeron::new(&context)?;
    client.start()?;
    // Both calls block until the driver answers. That is fine at start-up, before the loops
    let tx = client
        .async_add_exclusive_publication(c"aeron:ipc", out)?
        .poll_blocking(TIMEOUT)?;
    let rx = client
        .async_add_subscription(c"aeron:ipc", input)?
        .poll_blocking(TIMEOUT)?;
    // Pin just this thread after the client conductor has inherited the housekeeping mask.
    if let Some(cpu) = env::var_os(pin) {
        let tid = std::fs::read_link("/proc/thread-self")?;
        let status = std::process::Command::new("taskset")
            .arg("-pc")
            .arg(cpu)
            .arg(tid.file_name().ok_or("missing thread ID")?)
            .status()?;
        if !status.success() {
            return Err(format!("failed to apply {pin}").into());
        }
    }
    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    while !tx.is_connected() || !rx.is_connected() {
        if start.elapsed() > TIMEOUT {
            return Err("IPC peer did not connect".into());
        }
        idle.idle(0);
    }
    Ok((client, tx, rx))
}

fn send(tx: &AeronExclusivePublication, data: &[u8], running: &AtomicBool) -> Result<()> {
    loop {
        match tx.offer(data) {
            Ok(_) => return Ok(()),
            Err(e) if e.is_retryable() && running.load(Ordering::Acquire) => std::hint::spin_loop(),
            Err(e) => return Err(e.into()),
        }
    }
}

fn ping(dir: &CStr, counts: &MessageCounts, running: &AtomicBool) -> Result<Histogram<u64>> {
    let (_client, tx, rx) = connect(dir, 1, 2, "PING_CPU")?;
    let mut histogram = Histogram::new_with_bounds(1, 60_000_000_000, 3)?;
    let mut payload = [0; 32];
    for n in [counts.warmup, counts.measured] {
        histogram.reset();
        for i in 0..n {
            payload[..8].copy_from_slice(&(i as u64).to_le_bytes());
            let start = Aeron::nano_clock();
            send(&tx, &payload, running)?;
            let mut matched = false;
            while rx.poll_fragments(|reply, _| matched = reply == payload, 1)? == 0 {
                if !running.load(Ordering::Acquire) {
                    return Err("pong stopped".into());
                }
                std::hint::spin_loop();
            }
            if !matched {
                return Err("unexpected IPC reply".into());
            }
            histogram.record((Aeron::nano_clock() - start).try_into()?)?;
        }
    }
    Ok(histogram)
}

#[test]
fn ipc_excludes_warmup_and_removes_its_files() -> Result<()> {
    // Exercise the driver and both clients independently of the Linux mount check.
    let dir = env::temp_dir().join(format!("hugepages-test-{}", std::process::id()));
    std::fs::create_dir(&dir)?;
    let context = AeronDriverContext::new()?;
    context.set_dir(&CString::new(dir.to_str().ok_or("non-UTF-8 test directory")?)?)?;
    let counts = MessageCounts {
        warmup: 1_000,
        measured: 300_000, // cross a 16 MiB term boundary
    };
    let histogram = run(context, &counts)?;
    report(&histogram);
    assert_eq!(histogram.len(), counts.measured as u64);
    assert!(!dir.try_exists()?);
    Ok(())
}
