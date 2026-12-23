use ergo_aeron::*;
use futures_util::{SinkExt, StreamExt};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use ticker_example::*;
use tokio::time::{sleep, Duration};
use websocket_lite::{ClientBuilder, Message, Opcode, Result};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let stop = shutdown_flag()?;
    let mode = std::env::args().nth(1);
    let check = mode.as_deref() == Some("--check");
    let live = mode.as_deref() == Some("--live");
    let mut pending = String::new();
    let mut sent = 0;

    let mut connecting = Connecting::default();
    while !stop.load(Ordering::Relaxed) {
        let Some((archive, client)) = connecting.poll()? else {
            sleep(Duration::from_millis(1)).await;
            continue;
        };
        let first = sent;
        let result = async {
            // Exclusive: a writer restarted within 10 seconds still gets its own session to record.
            let adding = client.async_add_exclusive_publication(AERON_IPC_STREAM, STREAM)?;
            let publication = until("no publication", || Ok(adding.poll()?)).await?;
            let session = publication.session_id();
            let channel = cformat!("aeron:ipc?session-id={session}");
            // This runtime has one thread, so no call here may wait for an answer. The proxy only sends the
            // request. `do_work` returns a refusal, and the sign of success is that the recording runs.
            let id = archive.next_correlation_id();
            let proxy = archive.proxy();
            if !proxy.start_recording(&channel, STREAM, SourceLocation::Local, AutoStop::Enabled, id) {
                return Err("the Archive takes no requests".into());
            }
            let progress = until("the Archive does not record", || {
                archive.do_work()?;
                Ok(archive.poll_for_recording(STREAM, session)?)
            })
            .await?;
            println!("recording stream {STREAM} as id={}", progress.recording_id());

            // Cancel even an idle WebSocket read or a stalled handshake.
            tokio::select! {
                result = publish(&publication, &mut pending, &mut sent, live, check) => result?,
                result = watch(&stop, &client, &archive, &progress) => result?,
            }

            let position = publication.position();
            until("the recording did not get every price", || match progress.check()? {
                RecordingState::Recording(recorded) => Ok((recorded >= position).then_some(())),
                state => Err(format!("recording did not reach {position}: {state:?}").into()),
            })
            .await?;
            // The recording stops when its publication has closed.
            drop(publication);
            until("the recording did not stop", || {
                Ok((!matches!(progress.check()?, RecordingState::Recording(_))).then_some(()))
            })
            .await?;
            let count = sent - first;
            if check && count != BATCH {
                return Err(format!("recorded {count} of {BATCH} prices").into());
            }
            println!(
                "recorded {count} messages id={} position={position}",
                progress.recording_id()
            );
            Ok(())
        }
        .await;
        match result {
            Err(e) if !check && !stop.load(Ordering::Relaxed) => {
                eprintln!("connecting again after {sent} offers: {e}");
                connecting.failed();
            }
            finished => return finished,
        }
    }
    Ok(())
}

/// Returns when `stop` is set. Fails when nobody records the prices any more, also while the feed is
/// idle: another subscriber can keep the offers successful.
async fn watch(stop: &AtomicBool, client: &Aeron, archive: &AeronArchive, recording: &RecordingProgress) -> Result<()> {
    while !stop.load(Ordering::Relaxed) {
        sleep(Duration::from_millis(100)).await;
        client.check_open()?;
        archive.check_open()?;
        // The Archive sends a ping every second, and ends a connection that leaves them unread.
        archive.do_work()?;
        let state = recording.check()?;
        if !matches!(state, RecordingState::Recording(_)) {
            return Err(format!("recording {} has ended: {state:?}", recording.recording_id()).into());
        }
    }
    Ok(())
}

/// Calls `look` every millisecond until it finds something, for at most TIMEOUT. Other tasks run
/// between two looks.
async fn until<T>(otherwise: &str, mut look: impl FnMut() -> Result<Option<T>>) -> Result<T> {
    let start = Instant::now();
    loop {
        if let Some(found) = look()? {
            return Ok(found);
        }
        if start.elapsed() > TIMEOUT {
            return Err(otherwise.into());
        }
        sleep(Duration::from_millis(1)).await;
    }
}

async fn publish(
    publication: &AeronExclusivePublication,
    pending: &mut String,
    sent: &mut u64,
    live: bool,
    check: bool,
) -> Result<()> {
    let mut feed = None;
    while !check || *sent < BATCH {
        // A price belongs to the writer until Aeron accepts it, even across a driver restart.
        if pending.is_empty() && live {
            let Some(socket) = &mut feed else {
                let source = ClientBuilder::new("wss://stream.binance.com/ws/btcusdt@ticker")?;
                match source.async_connect().await {
                    Ok(connection) => feed = Some(connection),
                    Err(e) => {
                        eprintln!("feed unavailable, retrying after {e}");
                        sleep(Duration::from_secs(1)).await;
                    }
                }
                continue;
            };
            match socket.next().await {
                Some(Ok(msg)) if msg.opcode() == Opcode::Text => pending.push_str(std::str::from_utf8(msg.data())?),
                Some(Ok(msg)) if msg.opcode() == Opcode::Ping => {
                    socket.send(Message::pong(msg.into_data())).await?;
                    continue;
                }
                Some(Ok(msg)) if msg.opcode() == Opcode::Pong => continue,
                _ => {
                    eprintln!("feed disconnected, reconnecting");
                    feed = None;
                    sleep(Duration::from_secs(1)).await;
                    continue;
                }
            }
        } else if pending.is_empty() {
            if !check {
                sleep(Duration::from_millis(100)).await;
            }
            price(pending, *sent)?;
        }
        let start = Instant::now();
        loop {
            match publication.offer(pending.as_bytes()) {
                Ok(_) => break,
                Err(e) if e.is_retryable() && start.elapsed() < TIMEOUT => sleep(Duration::from_millis(1)).await,
                Err(e) => return Err(e.into()),
            }
        }
        pending.clear();
        *sent += 1;
    }
    Ok(())
}
