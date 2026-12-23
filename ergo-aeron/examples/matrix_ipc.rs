//! IPC peers for scripts/x86-lab. The supervisor pins the main thread after client start.

use ergo_aeron::{Aeron, AeronContext, AeronExclusivePublication, AeronSubscription};
use std::cell::Cell;
use std::error::Error;
use std::io::{self, Write};
use std::time::Duration;

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const TIMEOUT: Duration = Duration::from_secs(10);
const REWARM: usize = 1000;

struct Lane {
    tx: AeronExclusivePublication,
    rx: AeronSubscription,
    next: Cell<i64>,
}

fn barrier(stage: &str) -> Result<()> {
    println!("{stage}");
    io::stdout().flush()?;
    if io::stdin().read_line(&mut String::new())? == 0 {
        return Err("supervisor disconnected".into());
    }
    Ok(())
}

/// What the callbacks need, as in cping_pong.c. A closure that calls one of these methods captures one
/// pointer. A closure that names the fields captures a pointer to each, and writes them all on every poll.
struct Run<'a> {
    lane: &'a Lane,
    streams: i64,
    size: usize,
    sent: usize,
    samples: &'a mut [[i64; 2]],
}

#[cold]
fn fail(why: &str) -> ! {
    eprintln!("{why}");
    std::process::exit(1)
}

fn offer(tx: &AeronExclusivePublication, data: &[u8]) -> bool {
    match tx.offer(data) {
        Ok(_) => true,
        Err(e) if e.is_retryable() => false,
        Err(e) => fail(&e.to_string()),
    }
}

impl Run<'_> {
    fn echo(&mut self, data: &[u8]) {
        if data.len() != self.size {
            fail("fragmented ping");
        }
        while !offer(&self.lane.tx, data) {}
    }

    fn receive(&mut self, data: &[u8]) {
        let end = Aeron::nano_clock();
        if data.len() != self.size {
            fail("fragmented echo");
        }
        let mut word = [0; 8];
        word.copy_from_slice(&data[..8]);
        let seq = i64::from_ne_bytes(word);
        word.copy_from_slice(&data[8..16]);
        let due = i64::from_ne_bytes(word);
        if seq != self.lane.next.get() || seq >= self.sent as i64 {
            fail("out-of-order echo");
        }
        self.samples[seq as usize] = [due, end - due];
        self.lane.next.set(seq + self.streams);
    }
}

fn pong(lanes: &[Lane], size: usize, total: usize) -> Result<()> {
    let mut run = Run {
        lane: &lanes[0],
        streams: lanes.len() as i64,
        size,
        sent: 0,
        samples: &mut [],
    };
    let mut echoed = 0;
    while echoed < total {
        for lane in lanes {
            run.lane = lane;
            echoed += lane.rx.poll_fragments(|data, _| run.echo(data), 1)? as usize;
        }
    }
    Ok(())
}

fn ping(lanes: &[Lane], size: usize, interval: i64, samples: &mut [[i64; 2]]) -> Result<[i64; 2]> {
    let count = samples.len();
    for (index, lane) in lanes.iter().enumerate() {
        lane.next.set(index as i64);
    }
    let mut run = Run {
        lane: &lanes[0],
        streams: lanes.len() as i64,
        size,
        sent: 0,
        samples,
    };
    let mut payload = [0_u8; 1024];
    let mut received = 0;
    let start = Aeron::nano_clock();
    let mut due = start;
    while received < count {
        // A late offer never resets the open-loop clock. Keep polling on back pressure.
        if run.sent < count && (interval != 0 || received == run.sent) {
            let now = Aeron::nano_clock();
            if interval == 0 {
                due = now;
            }
            if now >= due {
                payload[..8].copy_from_slice(&(run.sent as i64).to_ne_bytes());
                payload[8..16].copy_from_slice(&due.to_ne_bytes());
                if offer(&lanes[run.sent % lanes.len()].tx, &payload[..size]) {
                    run.sent += 1;
                    due += interval;
                }
            }
        }
        for lane in lanes {
            run.lane = lane;
            received += lane.rx.poll_fragments(|data, _| run.receive(data), 1)? as usize;
        }
    }
    Ok([start, Aeron::nano_clock() - start])
}

fn main() -> Result<()> {
    if cfg!(debug_assertions) {
        return Err("build with --release".into());
    }
    let mut args = std::env::args().skip(1);
    let is_ping = args.next().ok_or("role")? == "ping";
    let streams: i32 = args.next().ok_or("streams")?.parse()?;
    let size = args.next().ok_or("bytes")?.parse()?;
    let interval = args.next().ok_or("interval_ns")?.parse()?;
    let warmup: usize = args.next().ok_or("warmup")?.parse()?;
    let count: usize = args.next().ok_or("count")?.parse()?;
    let context = AeronContext::new()?;
    context.set_pre_touch_mapped_memory(true)?;
    let client = Aeron::new(&context)?;
    client.start()?;
    let mut lanes = Vec::new();
    for i in 0..streams {
        let base = 100 + 2 * i;
        let (out, back) = (base + i32::from(!is_ping), base + i32::from(is_ping));
        let tx = client.add_exclusive_publication(c"aeron:ipc", out, TIMEOUT)?; // blocks: start-up
        let rx = client.add_subscription(c"aeron:ipc", back, TIMEOUT)?; // blocks: start-up
        if tx.max_payload_length()? < size {
            return Err("payload exceeds MTU".into());
        }
        lanes.push(Lane {
            tx,
            rx,
            next: Cell::new(0),
        });
    }
    for lane in &lanes {
        while !lane.tx.is_connected() || !lane.rx.is_connected() {
            std::thread::yield_now();
        }
    }
    barrier("ready debug_assertions=false")?;
    if is_ping {
        let mut samples = vec![[-1; 2]; count];
        ping(&lanes, size, interval, &mut samples[..warmup])?;
        barrier("warm")?;
        ping(&lanes, size, interval, &mut samples[..REWARM])?;
        let timing = ping(&lanes, size, interval, &mut samples)?;
        barrier("done")?;
        let mut out = io::BufWriter::new(io::stdout().lock());
        for value in timing.into_iter().chain(samples.into_iter().flatten()) {
            out.write_all(&value.to_le_bytes())?;
        }
        out.flush()?;
    } else {
        pong(&lanes, size, warmup + REWARM + count)?;
        barrier("done")?;
    }
    Ok(())
}
