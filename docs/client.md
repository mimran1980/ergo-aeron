# Send and receive

> The code samples come from tested source files. GitHub shows them as include lines, so read this page in the [book](https://mimran1980.github.io/ergo-aeron/docs/client.html).

The [first page](../README.md) explains publication, subscription, channel, stream ID and media driver.
Samples without a `use` line assume `use ergo_aeron::*;`, and import the standard library types that they name, such
as `std::time::{Duration, Instant}` and `std::sync::atomic::{AtomicBool, Ordering}`. The shorter
`ergo_aeron::prelude::*` has the names that most programs need. [Aeron's documentation](https://aeron.io/docs/) explains
the ideas behind them.

This page adds these words:

- A **fragment** is one piece of a message. A short message is one fragment.
- A **session** is the messages of one publisher, in order. Its **session ID** tells it apart from others on the same
  stream. Programs on one host that add the same publication share a session. An exclusive publication has its own.
- A **log** is the shared memory that holds a session's messages.
- A **position** is a place in that log, counted in bytes. It includes headers and padding.
- An **image** is what a subscription keeps for each session that it receives.

Sending and polling take no lock. They allocate nothing, except to put long messages together.
[What sending and polling cost](thread-safety.md#what-sending-and-polling-cost) has the details.

## Connect

Start a media driver in one terminal:

```sh
cargo install ergo-aeron-driver
aeronmd
```

It prints nothing. To see that it runs, run `aeron-stat` in another terminal.

Then run a client there. This is the start of the [`ipc_hello` example](../ergo-aeron/examples/ipc_hello.rs).
The two functions that it calls are below.

```rust,ignore
{{#include ../ergo-aeron/examples/ipc_hello.rs:ipc_hello}}
```

- The driver and its clients meet in a directory: `/dev/shm/aeron-<user name>` on Linux, unless you set `AERON_DIR`
  for both. If they use different ones, connecting fails after 10 seconds with `CnC file not created:
  <directory>/cnc.dat`. `Aeron::connect_dir(dir)` takes the directory in code. Keep nothing else in it, because [each
  start of the driver deletes what is there](media-driver.md#the-driver-directory).
- `add_subscription` and `add_publication` wait until the driver has answered, at most for the timeout.
  In a loop that may not wait, call `async_add_publication` and then `poll()` on what it returns, as the
  [non-blocking publisher](../ergo-aeron/examples/non_blocking_publisher.rs) does.
- To set a name, a timeout or an error handler, [create the context yourself](client-guide.md#settings-of-the-client).

<a id="errors-and-offer-results"></a>

## Send

`offer` never waits. It copies the message into the publication's log and returns the new position, or it
returns an error at once. Retry while `is_retryable()` is true, until a deadline of yours:

<a id="publish-message"></a>

```rust,ignore
{{#include ../ergo-aeron/examples/ipc_hello.rs:publish_message}}
```

What a call that sends can return in place of a position:

| Error | Retry | What it means |
| --- | --- | --- |
| `NotConnected` | Yes | No subscriber is connected yet, or the last one has gone. |
| `BackPressured` | Yes | The readers are too far behind: the window that you may send ahead of them is full. See [back pressure](media_driver_configuration_and_backpressure_guide.md#back-pressure). |
| `AdminAction` | Yes | Aeron was moving to the next part of its log. |
| `MessageTooLong(lengths)` | No | Split the message. `lengths.max_length()` is the limit. |
| `TooManyParts` | No | `offer_parts` takes up to 64 parts. |
| `Closed` | No | The publication is closed. If `client.check_open()` fails too, [connect again](failure-recovery.md). |
| `MaxPositionExceeded` | No | The stream has reached its last position. Close every publication on it, then add a new one. |
| `Error(cause)` | No | Another failure. `cause` names it. |

**`Ok` does not mean that anyone has the message.** It is in the log. A subscriber may not have read it, and
the Archive may not have written it. If an order still does not go out at your deadline, stop, or save it for later.
[A sender may exit](client-guide.md#closing) after its last `Ok`, if the driver is a program of its own.

### Message size

- A message of up to `publication.max_payload_length()?` bytes is one fragment. That is the packet size (MTU) without the
  header, 1,376 bytes with default settings.
- A longer one is split into fragments, and the [receiver joins them](#messages-longer-than-one-fragment).
- The limit is `publication.max_message_length()?`. It is an eighth of a term, and never more than 16 MiB. A log has three
  equal parts, and each is a [term](media_driver_configuration_and_backpressure_guide.md#choose-the-buffers).

Compare the length with the limit before your retry loop. Aeron looks at the length last, so it can answer
`NotConnected` or `BackPressured` to a message that is too long and will never fit.

### Other ways to send

| Call | Use it to |
| --- | --- |
| `offer_parts(&[header, body])` | Send several slices as one message, without joining them first |
| `offer_reserved(message, value)` | Put a number of yours, such as the send time, in the header |
| `offer_with_supplier(message, closure)` | The same, with a closure that computes the number for each fragment |
| `try_claim(length)` | Write the message straight into the log. See below |
| `try_claim_with(length, closure)` | The same in one call. It commits when the closure returns `Ok` |
| `offer_raw(message)` | Get Aeron's number back instead of a Rust result. See below |

When one thread sends, use `client.add_exclusive_publication(..)`. It has the same calls, and it saves the
atomic add that lets threads share a publication.

### When a refused send must cost as little as possible

Use `offer` and `try_claim` on a hot path. They are cleaner, the compiler makes you handle each refusal, and a
successful call costs no more. In instructions, for a release build with 32-byte messages on Aeron 1.54.4:

- `offer`: 144 for both on arm64 and on x86-64.
- `try_claim` with `commit`, exclusive: 80 against 90 for the C calls on arm64, and 101 against 109 on x86-64.

Only a refused call costs more, 14 to 19 instructions, to turn it into an error that names the reason.
`offer_raw(message)` makes Aeron's C call and nothing else, so it pays only in a loop that is refused most of the
time. It returns the new position or a negative code, and it does not tell "too long" apart from other failures.
For claims, keep `try_claim`: `try_claim_raw` is slower on success.

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:offer_raw}}
```

### Write a message without a copy

`try_claim` reserves space in the log. Fill it, then call `commit()` straight away. The
[zero-copy example](../ergo-aeron/examples/zero_copy_claim.rs) retries a claim as `offer` does:

<a id="claim-slot"></a>

```rust,ignore
{{#include ../ergo-aeron/examples/zero_copy_claim.rs:claim_slot}}
```

It writes a sequence number into the message, and the send time into the header. The receiver reads that
time with `header.reserved_value()`.

```rust,ignore
{{#include ../ergo-aeron/examples/zero_copy_claim.rs:commit_claim}}
```

- A claim is one fragment, at most `max_payload_length()` bytes. Use `offer` for longer messages.
- Dropping a claim without `commit()` cancels it, and no subscriber sees it.
- Subscribers get nothing after your claim until you finish it. On an `AeronPublication`, the driver can take the
  space back after 15 seconds. On an `AeronExclusivePublication` it never does, so the stream stands still until you
  finish the claim or the publication closes.
- When the length of your message varies, compute it before you claim. [Send SBE messages](sbe.md) shows how.

## Receive

`poll_fragments` never waits. It calls your closure once for each fragment that has arrived, up to the
limit in the last argument, and returns how many there were. A **fragment** is one piece of a message.

### Messages that fit in one fragment

A message of up to `publication.max_payload_length()?` bytes is one fragment. When yours are never longer, each
call of your closure is a whole message:

```rust,ignore
{{#include ../ergo-aeron/examples/ipc_hello.rs:poll_fragments}}
```

- The message and the header are valid only inside the closure. Copy what you keep.
- Do not print, log or allocate in the closure of a busy loop. The next message waits for it.
- The header has `session_id()`, `stream_id()` and `reserved_value()`. `start_position()` is where the message starts in
  the stream, and `position()` is where it ends.

<a id="messages-longer-than-one-fragment"></a>

### Longer messages

Poll through an assembler. Your closure then gets whole messages. Keep the assembler for as long as the subscription.

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:closure_assembler}}
```

A message in one fragment goes straight to your closure. The assembler copies a longer one into a buffer,
which it allocates for the first such message. To avoid that while you trade,
[reserve the buffer](client-guide.md#reserving-assembler-buffers). A subscriber that joins a running stream can start
inside a long message, and the assembler then leaves out the rest of that one.

### When to call `check_open()`

`client.check_open()` reads a flag. When the client has closed, it returns why. A subscription of a closed client
returns 0 for ever, so call it when a poll returns 0 in a receive loop that runs for ever. A send loop does not
need it: `offer` returns `Closed`, which is not retryable. A loop with a time limit does not need it either.

## A loop for a dedicated core

`BackoffIdleStrategy` sleeps for up to 1 ms when nothing arrives, and a message that arrives then has to wait.
On a core that does nothing else, never sleep:

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:hot_loop}}
```

This loop runs for ever, so it calls `check_open()`. Pin the thread to its core yourself, because Aeron does not.

<a id="idle-strategies"></a>

An idle strategy decides how a loop waits. Keep one for each loop and give it the work count after each pass.

| Strategy | When the work count is 0 |
| --- | --- |
| `BusySpinIdleStrategy` | Spins with the CPU's pause instruction. Uses a whole core |
| `NoOpIdleStrategy` | Returns at once. Uses a whole core |
| `YieldingIdleStrategy` | Yields the thread |
| `SleepingIdleStrategy` | Sleeps for the time that you choose |
| `BackoffIdleStrategy` | Spins 10 times, yields 20 times, then sleeps from 1 µs up to 1 ms |

If your loop idles only after a refused offer, call `reset()` once an offer succeeds. Otherwise the next wait
starts with the long sleep of the last one.

### Before trading starts

- **Add your streams early.** Each client has a thread of its own, the conductor. It adds and removes streams, notices
  a new publisher and closes the client. When it has nothing to do, it sleeps for 16 ms, so those can take that much
  longer. Messages do not pass through it and never wait for it. If you must add streams while you trade, choose a
  [shorter sleep](client-guide.md#the-conductor-thread).
- **Touch the memory early.** The first use of each page of a new log costs a page fault.
  [Pre-touch](media_driver_configuration_and_backpressure_guide.md#touch-the-memory-before-you-need-it) moves that
  cost to the start.

## Channels

| Messages go | Channel |
| --- | --- |
| Between programs on one host | `aeron:ipc` |
| To one receiver over UDP | `aeron:udp?endpoint=10.0.0.5:40123`, the receiver's address. Use the same channel on both hosts |
| To several receivers over UDP | See [several receivers](mdc_mds_guide.md) |

With port 0, the system chooses a free port, and `subscription.local_addresses()?` returns it.

Write a fixed channel as `c"aeron:ipc"` and a computed one as `cformat!("aeron:udp?endpoint={host}:40123")`.

**Aeron ignores a setting that it does not know, and tells nobody.** `aeron:ipc?term-lenght=64k` works, with the default
term length. So for more settings use the [channel builder](client-guide.md#building-channel-uris), which has a method for
each.

## Examples

Set up [a checkout](../BUILD.md#working-on-this-repository), then run one with
`cargo run -p ergo-aeron --example basic_pub_sub`. Cargo tells you if one also needs `--features examples`.

| Example | Shows |
| --- | --- |
| [basic_pub_sub](../ergo-aeron/examples/basic_pub_sub.rs) | 1 MiB messages between two threads |
| [basic_publisher](../ergo-aeron/examples/basic_publisher.rs), [basic_subscriber](../ergo-aeron/examples/basic_subscriber.rs) | Aeron's own first examples, over UDP |
| [request_response](../ergo-aeron/examples/request_response.rs) | A server that answers each client on its own channel |
| [file_transfer](../ergo-aeron/examples/file_transfer.rs) | A file in chunks, checked at the end |
| [streaming_rate](../ergo-aeron/examples/streaming_rate.rs) | The rate that a receiver sees |
| [embedded_ping_pong](../ergo-aeron/examples/embedded_ping_pong.rs) | Round-trip times over UDP |
| [retained_images](../ergo-aeron/examples/retained_images.rs) | Polling one publisher's image by itself |
