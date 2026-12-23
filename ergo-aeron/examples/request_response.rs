//! # Request/response channels
//!
//! Port of Aeron's `response_server.c` and `response_client.c` samples.
//! This example also sets an explicit response session ID, covered by Aeron 1.53.2 system tests.
//! A client subscribes on a `control-mode=response` channel and stamps its
//! subscription registration id onto the request publication (`response-correlation-id=`);
//! the server reads each client's requests from that client's own image and answers on a
//! response publication keyed by the image's correlation id. No addressing logic in user
//! code. The driver wires responses back to the requester.
//!
//! Both sides read through an assembler, so a request or response can be longer than one fragment.
//!
//! ```bash
//! cargo run --release --features archive,media-driver --example request_response
//! ```

use ergo_aeron::testing::{EmbeddedDriver, find_unused_udp_ports};
use ergo_aeron::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const REQUEST_STREAM_ID: i32 = 10001;
const RESPONSE_STREAM_ID: i32 = 10002;
const RESPONSE_SESSION_ID: i32 = 71;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // embedded media driver with RAII teardown (stops + joins on drop)
    let driver = EmbeddedDriver::launch()?;

    let aeron = Aeron::connect_dir(driver.dir())?;

    let [request_port, response_port] = find_unused_udp_ports(21000).ok_or("no free UDP ports")?;
    let request_endpoint = format!("localhost:{request_port}");
    let response_control_endpoint = format!("localhost:{response_port}");
    let request_channel = AeronUriStringBuilder::udp(&request_endpoint)?.build()?;

    // server (its own Aeron client, as it would be in a separate process)
    // Requests arrive on the request channel; each connecting client's image carries a
    // correlation id, which keys the response publication back to that client.
    let running = Arc::new(AtomicBool::new(true));
    let server = {
        let running = running.clone();
        let response_control = response_control_endpoint.clone();
        let request_channel = request_channel.clone();
        let aeron_dir = driver.dir().to_string();
        std::thread::spawn(move || -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
            let ctx = AeronContext::new()?;
            ctx.set_dir(&cformat!("{aeron_dir}"))?;
            let aeron = Aeron::new(&ctx)?;
            aeron.start()?;

            // the image callback runs on the client conductor thread, so it only queues the new client
            let new_clients: Arc<Mutex<Vec<(i32, i64)>>> = Arc::default();
            let on_image_clients = new_clients.clone();
            let image_handler = SharedHandler::new_shared(
                move |_subscription: &AeronSubscriptionLent<'_>, image: &AeronImageLent<'_>| {
                    if let Ok(constants) = image.get_constants() {
                        on_image_clients
                            .lock()
                            .unwrap()
                            .push((constants.session_id(), constants.correlation_id()));
                    }
                },
            );
            // Blocks until the driver answers. That is fine at start-up. The loop below never waits:
            // it adds the publication of each new client with a call that it polls
            let server_subscription = aeron
                .async_add_subscription_with_handlers(
                    &request_channel,
                    REQUEST_STREAM_ID,
                    Some(&image_handler),
                    Handlers::NONE,
                )?
                .poll_blocking(Duration::from_secs(5))?;

            // declared after the subscription, so the retained images drop before it closes
            let mut clients: Vec<Client> = Vec::new();
            // One assembler serves every image: it keeps the half-received message of each session
            let mut assembler = AeronFragmentClosureAssembler::new()?;
            let mut idle = BackoffIdleStrategy::new();
            while running.load(Ordering::Acquire) {
                let mut work = 0;
                aeron.check_open()?;
                let arrived = std::mem::take(&mut *new_clients.lock().unwrap());
                for (session_id, correlation_id) in arrived {
                    // `None` when the client has already gone away
                    let Some(image) = server_subscription.image_by_session_id(session_id) else {
                        continue;
                    };
                    let channel = AeronUriStringBuilder::udp_control(&response_control, ControlMode::Response)?
                        .session_id(SessionId::Id(RESPONSE_SESSION_ID))?
                        .response_correlation_id(correlation_id)?
                        .build()?;
                    let pending = aeron.async_add_publication(&channel, RESPONSE_STREAM_ID)?;
                    clients.push(Client {
                        image,
                        pending: Some(pending),
                        publication: None,
                        reply: None,
                    });
                }

                for client in &mut clients {
                    if let Some(pending) = &client.pending {
                        client.publication = pending.poll()?;
                        if client.publication.is_none() {
                            continue;
                        }
                        client.pending = None;
                        println!(
                            "[server] response publication ready for session {session_id}",
                            session_id = client.image.get_constants()?.session_id()
                        );
                    }
                    let Some(publication) = &client.publication else {
                        continue;
                    };
                    // requests wait in the client's image until its reply can be delivered
                    if !publication.is_connected() {
                        continue;
                    }
                    // offer each reply once a pass, so a slow client does not hold up the others
                    if let Some(reply) = &client.reply {
                        match publication.offer(reply) {
                            Ok(_) => client.reply = None,
                            Err(e) if e.is_retryable() => continue,
                            Err(e) => return Err(format!("server reply failed: {e}").into()),
                        }
                    }
                    // one fragment, so at most one request: its reply must go before the next one
                    let reply = &mut client.reply;
                    work += client.image.poll(
                        &mut assembler.with(|request, _header| {
                            let answer = request.to_ascii_uppercase();
                            println!(
                                "[server] request {:?} -> reply {:?}",
                                String::from_utf8_lossy(request),
                                String::from_utf8_lossy(&answer)
                            );
                            *reply = Some(answer);
                        }),
                        1,
                    )?;
                }
                clients.retain(|client| !client.image.is_closed());
                idle.idle(work);
            }
            Ok(())
        })
    };

    // client
    // Steps 1 and 2 block until the driver answers. That is fine at start-up
    // 1. subscribe for responses on a control-mode=response channel
    let response_subscription = aeron
        .async_add_subscription(
            &AeronUriStringBuilder::udp_control(&response_control_endpoint, ControlMode::Response)?
                .session_id(SessionId::Id(RESPONSE_SESSION_ID))?
                .build()?,
            RESPONSE_STREAM_ID,
        )?
        .poll_blocking(Duration::from_secs(5))?;
    // 2. stamp the subscription's registration id onto the request publication
    let registration_id = response_subscription.get_constants()?.registration_id();
    let request_publication = aeron
        .async_add_publication(
            &AeronUriStringBuilder::udp(&request_endpoint)?
                .response_correlation_id(registration_id)?
                .build()?,
            REQUEST_STREAM_ID,
        )?
        .poll_blocking(Duration::from_secs(5))?;
    println!("[client] requesting with response-correlation-id={registration_id}");

    // 3. send a request (retry until the server's subscription connects)
    offer(&request_publication, b"hello response channels")?;

    // 4. await the response
    let mut reply = None;
    let mut assembler = AeronFragmentClosureAssembler::new()?;
    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    while reply.is_none() && start.elapsed() < Duration::from_secs(10) {
        let fragments = assembler.poll(
            &response_subscription,
            |buf, header| {
                assert_eq!(header.session_id(), RESPONSE_SESSION_ID);
                reply = Some(String::from_utf8_lossy(buf).into_owned());
            },
            16,
        )?;
        idle.idle(fragments);
    }
    let reply = reply.ok_or("no response received")?;
    println!("[client] got response {reply:?}");
    assert_eq!(reply, "HELLO RESPONSE CHANNELS");

    running.store(false, Ordering::Release);
    server
        .join()
        .expect("server thread panicked")
        .map_err(|e| e.to_string())?;
    println!("request/response roundtrip complete");
    Ok(())
}

/// A connected requester: its request image, and the response publication keyed by the
/// image's correlation id, added without blocking the server loop.
struct Client {
    image: AeronImage,
    pending: Option<AeronAsyncAddPublication>,
    publication: Option<AeronPublication>,
    /// A reply that the publication has not taken yet.
    reply: Option<Vec<u8>>,
}

/// Offers `message`, trying again for up to 10 s while the publication refuses it.
fn offer(publication: &AeronPublication, message: &[u8]) -> Result<i64, AeronOfferError> {
    let start = Instant::now();
    let mut idle = BackoffIdleStrategy::new();
    loop {
        match publication.offer(message) {
            Err(e) if e.is_retryable() && start.elapsed() < Duration::from_secs(10) => idle.idle(0),
            outcome => return outcome,
        }
    }
}
