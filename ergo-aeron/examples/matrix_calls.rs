//! Per-call IPC measurements. Each run averages batches of 1,024 calls.

use ergo_aeron::{Aeron, AeronContext, AeronPublication, AeronSubscription};
use std::error::Error;
use std::hint::black_box;
use std::io::{self, Write};
use std::time::Duration;

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const BATCH: usize = 1024;
const TIMEOUT: Duration = Duration::from_secs(10);

fn barrier(stage: &str) -> Result<()> {
    println!("{stage}");
    io::stdout().flush()?;
    if io::stdin().read_line(&mut String::new())? == 0 {
        return Err("supervisor disconnected".into());
    }
    Ok(())
}

fn publish<const CLAIM: bool>(tx: &AeronPublication) -> Result<i64> {
    let data = [7; 32];
    while tx.position_limit() - tx.position() < (64 * BATCH) as i64 {}
    let start = Aeron::nano_clock();
    for _ in 0..BATCH {
        loop {
            let result = if CLAIM {
                tx.try_claim(32).map(|mut claim| {
                    claim.data().copy_from_slice(black_box(&data));
                    claim.commit()
                })
            } else {
                tx.offer(black_box(&data))
            };
            match result {
                Ok(position) => {
                    black_box(position);
                    break;
                }
                Err(e) if e.is_retryable() => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(Aeron::nano_clock() - start)
}

fn poll<const READ: bool>(rx: &AeronSubscription) -> Result<i64> {
    let mut n = 0;
    let mut bytes = 0;
    let start = Aeron::nano_clock();
    while n < BATCH {
        n += rx.poll_fragments(
            |data, header| {
                bytes += data.len();
                if READ {
                    black_box(header.session_id());
                    black_box(header.stream_id());
                    black_box(header.term_id());
                    black_box(header.reserved_value());
                }
            },
            BATCH - n,
        )? as usize;
    }
    let elapsed = Aeron::nano_clock() - start;
    if black_box(bytes) != BATCH * 32 {
        return Err("incomplete batch".into());
    }
    Ok(elapsed)
}

fn round(tx: &AeronPublication, rx: &AeronSubscription, reverse: bool) -> Result<[i64; 4]> {
    // Rotate which publish method precedes each poll. Keep both poll times for the header slope.
    let offer = publish::<false>(tx)?;
    let first = if reverse { poll::<true>(rx)? } else { poll::<false>(rx)? };
    let claim = publish::<true>(tx)?;
    let second = if reverse { poll::<false>(rx)? } else { poll::<true>(rx)? };
    let (plain, reads) = if reverse { (second, first) } else { (first, second) };
    Ok([offer, claim, plain, reads])
}

fn main() -> Result<()> {
    if cfg!(debug_assertions) {
        return Err("build with --release".into());
    }
    let mut args = std::env::args().skip(1);
    let warmup: usize = args.next().ok_or("warmup batches")?.parse()?;
    let count: usize = args.next().ok_or("batches")?.parse()?;
    let context = AeronContext::new()?;
    context.set_pre_touch_mapped_memory(true)?;
    let client = Aeron::new(&context)?;
    client.start()?;
    let tx = client.add_publication(c"aeron:ipc", 100, TIMEOUT)?;
    let rx = client.add_subscription(c"aeron:ipc", 100, TIMEOUT)?;
    while !tx.is_connected() || !rx.is_connected() {
        std::thread::yield_now();
    }
    let mut rounds = vec![[-1; 4]; count];
    barrier("ready debug_assertions=false")?;
    for i in 0..warmup {
        round(&tx, &rx, i % 2 == 1)?;
    }
    barrier("warm")?;
    for (i, row) in rounds.iter_mut().enumerate() {
        *row = round(&tx, &rx, i % 2 == 1)?;
    }
    barrier("done")?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    for value in rounds.into_iter().flatten() {
        out.write_all(&value.to_le_bytes())?;
    }
    out.flush()?;
    Ok(())
}
