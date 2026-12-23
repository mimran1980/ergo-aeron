//! IPC peers for scripts/x86-lab. The supervisor pins the main thread after client start.

use ergo_aeron::{Aeron, AeronContext, AeronExclusivePublication, AeronSubscription};
use std::error::Error;
use std::io::{self, Write};
use std::time::Duration;

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const TIMEOUT: Duration = Duration::from_secs(10);
const REWARM: usize = 1000;

struct Lane {
    tx: AeronExclusivePublication,
    rx: AeronSubscription,
    next: i64,
}

fn barrier(stage: &str) -> Result<()> {
    println!("{stage}");
    io::stdout().flush()?;
    if io::stdin().read_line(&mut String::new())? == 0 {
        return Err("supervisor disconnected".into());
    }
    Ok(())
}

fn offer(tx: &AeronExclusivePublication, data: &[u8]) -> Result<bool> {
    match tx.offer(data) {
        Ok(_) => Ok(true),
        Err(e) if e.is_retryable() => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn pong(lanes: &[Lane], size: usize, total: usize) -> Result<()> {
    let mut echoed = 0;
    while echoed < total {
        for lane in lanes {
            let mut result = Ok(());
            lane.rx.poll_fragments(
                |data, _| {
                    result = (|| -> Result<()> {
                        if data.len() != size {
                            return Err("fragmented ping".into());
                        }
                        while !offer(&lane.tx, data)? {}
                        echoed += 1;
                        Ok(())
                    })();
                },
                1,
            )?;
            result?;
        }
    }
    Ok(())
}

fn ping(lanes: &mut [Lane], size: usize, interval: i64, samples: &mut [[i64; 2]]) -> Result<[i64; 2]> {
    let streams = lanes.len();
    for (index, lane) in lanes.iter_mut().enumerate() {
        lane.next = index as i64;
    }
    let mut payload = [0_u8; 1024];
    let mut sent = 0;
    let mut received = 0;
    let start = Aeron::nano_clock();
    let mut due = start;
    while received < samples.len() {
        // A late offer never resets the open-loop clock. Keep polling on back pressure.
        if sent < samples.len() && (interval != 0 || received == sent) {
            let now = Aeron::nano_clock();
            if interval == 0 {
                due = now;
            }
            if now >= due {
                payload[..8].copy_from_slice(&(sent as i64).to_ne_bytes());
                payload[8..16].copy_from_slice(&due.to_ne_bytes());
                if offer(&lanes[sent % streams].tx, &payload[..size])? {
                    sent += 1;
                    due += interval;
                }
            }
        }
        for lane in &mut *lanes {
            let mut valid = true;
            lane.rx.poll_fragments(
                |data, _| {
                    let end = Aeron::nano_clock();
                    let mut word = [0; 8];
                    if data.len() != size {
                        valid = false;
                        return;
                    }
                    word.copy_from_slice(&data[..8]);
                    let seq = i64::from_ne_bytes(word);
                    word.copy_from_slice(&data[8..16]);
                    let scheduled = i64::from_ne_bytes(word);
                    if seq != lane.next || seq >= sent as i64 {
                        valid = false;
                        return;
                    }
                    samples[seq as usize] = [scheduled, end - scheduled];
                    lane.next += streams as i64;
                    received += 1;
                },
                1,
            )?;
            if !valid {
                return Err("fragmented or out-of-order echo".into());
            }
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
        let tx = client.add_exclusive_publication(c"aeron:ipc", base + i32::from(!is_ping), TIMEOUT)?;
        let rx = client.add_subscription(c"aeron:ipc", base + i32::from(is_ping), TIMEOUT)?;
        if tx.max_payload_length()? < size {
            return Err("payload exceeds MTU".into());
        }
        lanes.push(Lane { tx, rx, next: 0 });
    }
    for lane in &lanes {
        while !lane.tx.is_connected() || !lane.rx.is_connected() {
            std::thread::yield_now();
        }
    }
    barrier("ready debug_assertions=false")?;
    if is_ping {
        let mut samples = vec![[-1; 2]; count];
        ping(&mut lanes, size, interval, &mut samples[..warmup])?;
        barrier("warm")?;
        ping(&mut lanes, size, interval, &mut samples[..REWARM])?;
        let timing = ping(&mut lanes, size, interval, &mut samples)?;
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
