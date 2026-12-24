//! Sends SBE messages of different lengths with `try_claim`, and decodes them where they lie in the log.
//! The book shows the parts between the ANCHOR lines.

use ergo_aeron::prelude::*;
use ergo_aeron::testing::EmbeddedDriver;
use std::collections::VecDeque;
use std::error::Error;
use std::time::{Duration, Instant};

// ANCHOR: include
#[allow(unused, clippy::all)] // generated code, of which a program uses only a part
mod orders {
    include!(concat!(env!("OUT_DIR"), "/orders.rs"));
}
use orders::{NewOrderDecoder, NewOrderEncoder, NewOrderFixedFields};
// ANCHOR_END: include

// ANCHOR: send
/// Returns `false` when Aeron refuses the claim for now. Call it again on the next turn of your loop.
fn send(publication: &AeronPublication, order: &NewOrderFixedFields, symbol: &str) -> Result<bool, Box<dyn Error>> {
    // 1. The symbol decides how long the message is, so compute the length first
    let length = NewOrderEncoder::try_compute_length_with_header(symbol.len())?;

    // 2. Claim exactly that many bytes of the log
    let mut claim = match publication.try_claim(length) {
        Ok(claim) => claim,
        Err(refused) if refused.is_retryable() => return Ok(false),
        Err(error) => return Err(error.into()),
    };

    // 3. Encode straight into the log. An error here drops the claim, and no reader sees the message
    let message = NewOrderEncoder::try_wrap_and_apply_header(claim.data(), 0)?
        .fixed(order)
        .symbol_as_str(symbol)?;
    debug_assert_eq!(message.encoded_length_with_header(), length);

    // 4. Now the readers see it
    claim.commit();
    Ok(true)
}
// ANCHOR_END: send

#[derive(Default, Debug, PartialEq)]
struct Totals {
    messages: usize,
    bytes: usize,
    btc_quantity: u32,
}

// ANCHOR: receive
fn on_order(message: &[u8], totals: &mut Totals) -> Result<(), Box<dyn Error>> {
    let order = NewOrderDecoder::try_decode(message, 0)?;
    if order.symbol_as_str()?.starts_with("BTC") {
        totals.btc_quantity += order.quantity();
    }
    totals.messages += 1;
    totals.bytes += message.len();
    Ok(())
}
// ANCHOR_END: receive

// ANCHOR: turn
/// Sends the next order and handles what has arrived. Returns how much it did, for the idle strategy.
fn turn(
    publication: &AeronPublication,
    subscription: &AeronSubscription,
    waiting: &mut VecDeque<(NewOrderFixedFields, &str)>,
    totals: &mut Totals,
) -> Result<i32, Box<dyn Error>> {
    let mut work = 0;
    // After a refusal the order stays first in the queue, for the next turn
    if let Some((order, symbol)) = waiting.front()
        && send(publication, order, symbol)?
    {
        waiting.pop_front();
        work += 1;
    }

    let mut result = Ok(());
    work += subscription.poll_fragments(
        |message, _header| {
            if let Err(error) = on_order(message, totals) {
                result = Err(error);
            }
        },
        10,
    )?;
    result?;
    Ok(work)
}
// ANCHOR_END: turn

#[test]
fn each_message_is_as_long_as_its_symbol_needs() -> Result<(), Box<dyn Error>> {
    let timeout = Duration::from_secs(5);
    let driver = EmbeddedDriver::launch()?;
    let client = Aeron::connect_dir(driver.dir())?;
    let subscription = client.add_subscription(AERON_IPC_STREAM, 1001, timeout)?;
    let publication = client.add_publication(AERON_IPC_STREAM, 1001, timeout)?;

    let order = |order_id, quantity| NewOrderFixedFields { order_id, quantity };
    let mut waiting = VecDeque::from([(order(1, 5), "BTCUSDT"), (order(2, 7), "1000PEPEUSDT")]);
    let mut totals = Totals::default();
    let mut idle = BackoffIdleStrategy::new();
    let start = Instant::now();
    while totals.messages < 2 && start.elapsed() < timeout {
        idle.idle(turn(&publication, &subscription, &mut waiting, &mut totals)?);
    }

    // Header 8, order ID 8, quantity 4 and the length of the symbol 2, then the symbol
    let bytes = (22 + 7) + (22 + 12);
    let expected = Totals {
        messages: 2,
        bytes,
        btc_quantity: 5,
    };
    assert_eq!(totals, expected);
    Ok(())
}
