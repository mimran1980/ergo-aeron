use ergo_aeron::*;
use futures_util::{SinkExt, StreamExt};
use std::sync::atomic::Ordering;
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

    while let Some((archive, client)) = archive_connect(&stop)? {
        let first = sent;
        let result = async {
            // Exclusive: a writer restarted within 10 seconds still gets its own session to record.
            let publication = client.add_exclusive_publication(AERON_IPC_STREAM, STREAM, TIMEOUT)?;
            let session = publication.session_id();
            let channel = cformat!("aeron:ipc?session-id={session}");
            let recording = archive.start_recording(&channel, STREAM, SourceLocation::Local, AutoStop::Enabled)?;
            // The Archive allocates the recording's position counter a moment after the recording starts.
            let start = Instant::now();
            let progress = loop {
                let archive_id = Some(archive.get_archive_id());
                let counter = RecordingPos::find_counter_id_by_session(&client.counters_reader(), session, archive_id);
                match counter.map(|counter| RecordingProgress::new(&client, counter)) {
                    Some(Ok(progress)) => break progress,
                    Some(Err(e)) if start.elapsed() > TIMEOUT => return Err(e.into()),
                    None if start.elapsed() > TIMEOUT => return Err("the recording did not start in time".into()),
                    _ => sleep(Duration::from_millis(1)).await,
                }
            };
            println!("recording stream {STREAM} as id={}", progress.recording_id());

            // Cancel even an idle WebSocket read or a stalled handshake.
            tokio::select! {
                result = publish(&publication, &mut pending, &mut sent, live, check) => result?,
                () = async {
                    while !stop.load(Ordering::Relaxed) && !client.is_closed() {
                        sleep(Duration::from_millis(100)).await;
                    }
                } => client.check_open()?,
            }

            let position = publication.position();
            let start = Instant::now();
            loop {
                match progress.check()? {
                    RecordingState::Recording(recorded) if recorded >= position => break,
                    RecordingState::Recording(_) if start.elapsed() < TIMEOUT => sleep(Duration::from_millis(1)).await,
                    state => return Err(format!("recording did not reach {position}: {state:?}").into()),
                }
            }
            archive.stop_recording_subscription(recording)?;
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
        if check || !client.is_closed() {
            return result;
        }
        eprintln!("driver closed after {sent} offers, reconnecting");
    }
    Ok(())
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
