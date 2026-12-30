# Client guide

> The code samples come from tested source files. GitHub shows them as include lines, so read this page in the [book](https://mimran1980.github.io/ergo-aeron/docs/client-guide.html).

Read [Send and receive](client.md) first. This page covers what a larger program needs: settings, errors,
callbacks, channels, and what to do when the driver stops.

## Settings of the client

`Aeron::connect_dir` uses Aeron's default settings. To change them, create an `AeronContext`, set everything,
then create the client from it. The client may not see a setting that you change later.

```rust,ignore
{{#include ../ergo-aeron/examples/basic_pub_sub.rs:error_handler}}
```

- `set_driver_timeout` is how long the client waits for a driver when it connects. It is also how long a
  running driver may stay silent before the client closes. The default is 10 seconds.
- `set_client_name(c"pricer")` shows the name in the driver's **counters**, the numbers that a driver keeps in shared
  memory for monitoring. A name can have up to 100 bytes.
- `exit_on_error()` ends the process on a client error. Without it, your program goes on. Some errors leave the client
  open, and `client.check_open()` tells you.
- A context works for one client.

### The conductor thread

Each client starts one thread, the conductor. It talks to the driver: it adds and removes streams, tells you
about new publishers and notices a lost driver. Messages do not pass through it.

With nothing to do, it sleeps for 16 ms. Adding a stream or closing a client can take that much longer.
To change the wait, choose it when you create the context:

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:client_idle_strategy}}
```

| `NativeIdleStrategy` | When the thread has no work |
| --- | --- |
| `NoOp` | Returns at once. Uses a whole core |
| `BusySpin` | Keeps spinning. Uses a whole core. On x86-64 each spin also runs a pause instruction |
| `Yielding` | Yields the thread |
| `Sleeping(period)` | Sleeps for the period |
| `Backoff { max_spins, max_yields, min_park, max_park }` | Spins, then yields, then sleeps. `DEFAULT_BACKOFF` has Aeron's settings, up to 1 ms |

These are for Aeron's own threads. For a loop in your code, use an [idle strategy type](client.md#idle-strategies).
To run the conductor's work on your own thread, see [invoker mode](thread-safety.md#client-agent-invoker).

## Errors

**A call that fails** returns an `AeronCError`. It is a copy, so you can send it to another thread.

- `error.kind()` names the cause. Match on it. A missing driver is `ClientErrorDriverTimeout`. `Native(code)` is a cause
  without a name: [print the error](#a-bug-or-your-setup) to see it.
- `error.native_code()` is Aeron's number for the cause, or the operating system's. `error.message()` is Aeron's text.
  Both return an `Option`, because an error from a Rust check has no number.
- `error.driver_code()` says why the media driver refused a request, such as `UnknownHost` or `StorageSpace`.
- `error.is_retryable()` is true if the same call can work a moment later. Set a deadline for your retries. One case is a
  new subscription on an address whose last one has just gone: the driver needs some milliseconds to close it.
  `add_subscription` and the other calls that wait retry this for you. After an `async_` call, you do it.

`offer` and `try_claim` return an [`AeronOfferError`](client.md#send). Archive requests return an
[`AeronArchiveError`](archive-guide.md#errors).

A call with a timeout, such as `add_publication`, returns the kind `TimedOut` when the time is up. It can
take slightly longer than the timeout, because it sleeps for up to 1 ms between tries. With a timeout of zero,
`add_publication` and the other `add_` calls send nothing, and `poll_blocking` tries once.

**An error in the background**, such as a lost driver, has no call that can return it. The client records the
latest one:

- `client.check_open()` returns it once the client has closed. Call it when a poll returns 0 in a receive loop that
  runs for ever. [Send loops and loops with a time limit do not need it](client.md#when-to-call-check_open).
- `client.last_error()` returns it even if the client is still open. `client.error_count()` says how many there were, so a
  loop can see new ones, and how many it missed. Both take a lock, so call them now and then, not on each poll.

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:client_error}}
```

To hear about an error at once, set a handler before you create the client. This one counts:

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:count_errors}}
```

The handler runs on the conductor thread, and closing the client waits for that thread. So do not block, allocate or
log in it.

### A bug or your setup?

**Print an error with `{error}`.** `{error:?}` puts its whole text in one line, and so does a `main` that returns it.
The text has several lines, and one of them gives the cause, such as `term length not a power of 2: length=102400`. The
names in front, such as `[aeron_archive_poll_for_response, ..client.c:2187]`, are only where Aeron noticed the problem.

Most errors come from the setup:

| You see | Cause |
| --- | --- |
| `ClientErrorDriverTimeout` when you connect | No driver runs in that directory, or your user may not write to its files. Compare it with the driver's `AERON_DIR`, and [run both as the same user](media-driver.md#the-driver-directory) |
| `Active media driver detected` | A driver runs in that directory, or one died there less than 10 seconds ago |
| `insufficient usable storage`, `No space left on device`, exit by SIGBUS | The driver's shared memory is full. See [the driver directory](media-driver.md#the-driver-directory) |
| `invalid URI scheme or transport` | The channel does not start with `aeron:ipc` or `aeron:udp?`. `aeron:udp` alone lacks its endpoint |
| `port invalid`, `port out of range`, `Unable to resolve host` | The `endpoint` is not `host:port`, or no host has that name |
| `failed to bind` when you add a subscription | The `endpoint` is not an address of the subscriber's own host, or another program uses the port |
| `NotConnected` that does not end | No subscriber has the same channel and stream ID, or a firewall drops the packets |
| `existing publication has clashing sessionId` | The old publication with your session ID still exists. Try again later |
| A crash (`SIGSEGV`) in a program without `unsafe` | A bug in ergo-aeron or Aeron |

[Report a bug](https://github.com/mimran1980/ergo-aeron/issues) with the ergo-aeron version, the driver's version, your
system and the full error text.

## Callbacks

Aeron calls your code in two ways.

| | During your call | Later, on another thread |
| --- | --- | --- |
| Examples | `poll_fragments`, `for_each_image`, `list_recordings_fn` | `set_error_handler`, `add_subscription_with_handlers`, `close_with_handler` |
| What you pass | A closure. It can borrow local variables | A closure or a `SharedHandler`. It must be `Send` |
| Runs on | Your thread | The conductor thread |
| Cost of the callback | A plain call | A lock each time. These events are rare |

### Callback arguments are borrowed

Whatever Aeron passes to a callback, such as a message, a header or an image, is valid only during that
call. The compiler rejects code that keeps it. Copy the fields that you need, for example
`header.position()` or `descriptor.recording_id()`.

### Callbacks that Aeron keeps

A setter takes your closure and returns a `SharedHandler`. Call `handler.lock()` to read or change its state.

- To hear about publishers that come and go, pass two handlers to `add_subscription_with_handlers`. Make them with
  `SharedHandler::new_shared(closure)`. For an optional callback that you do not want, pass `Handlers::NONE`.
- `lock()` waits while the callback runs. The conductor skips a client error handler that you hold locked. So
  hold the lock briefly, or share an atomic with the callback, as `count_errors` does.
- **Dropping your `SharedHandler` does not remove the callback.** The conductor can call it even after you close
  the subscription, so the client keeps it until the client itself has closed.
- So a program that adds streams with handlers in a loop uses more and more memory until it closes the client. If you pass
  the same `SharedHandler` to every stream, the client keeps your closure once and only a small entry for each stream.

If a callback can panic, read [callback panics](callback-panics.md).

## Assemblers

An assembler joins the fragments of a long message. `AeronFragmentClosureAssembler` takes a
[new closure on each poll](client.md#messages-longer-than-one-fragment). The other kinds are for these needs:

| You need | Use |
| --- | --- |
| One callback with state of its own | `FragmentAssembler::new(callback)` |
| To stop at a message, or to get it again | `AeronControlledFragmentClosureAssembler`, or `ControlledFragmentAssembler::new(callback)` |
| To poll one publisher's image | `AeronImageFragmentAssembler`, or `AeronImageControlledFragmentAssembler` |

`FragmentAssembler` owns its callback. Read the callback's state between polls with `handler()`:

```rust,ignore
{{#include ../ergo-aeron/examples/basic_pub_sub.rs:fixed_assembler}}
```

A controlled callback returns what Aeron does next. `Continue` goes on, and `Commit` records the progress at once.
`Abort` stops this publisher's messages and delivers this one again on the next poll. The same poll still goes on to the
other publishers. Here `Abort` keeps a message that cannot be passed on yet:

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:controlled_poll}}
```

### Reserving assembler buffers

An assembler allocates a buffer when the first message longer than one fragment arrives, and again for a
larger one. To allocate before trading starts, reserve room for your largest message. An image assembler has one
buffer. A subscription assembler has one for each session.

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:reserve_buffers}}
```

`delete_session_buffer(session_id)` frees the buffer of a publisher that has gone.

## Images

A subscription has one image for each publisher session. You need images only to treat publishers separately.

- `for_each_image(visitor)` and `with_image_by_session_id(id, closure)` lend you an image during the call.
- `image_at_index(i)` and `image_by_session_id(id)` return a handle that you can keep and poll. They allocate, so
  call them once. When the publisher has gone, the handle polls nothing.
- Never poll an image while its subscription is being polled, on another thread or inside a callback. They share
  one position, so messages would arrive twice or not at all. The compiler does not catch this.
- In the callback for a publisher that has gone, `image.position()` is how far you have read. It is final once your
  polling thread has polled the last fragment.

## Closing

Dropping a handle closes it. The client itself closes when its last clone and everything made from it have been dropped.

- `close()` does the same and returns the error, if there is one.
- `close_with_handler(handler)` calls your handler once the close has finished. It fails if another clone is still
  alive. Use a timeout when you wait for the handler. Do not hold the handler's lock during the call: if the client has
  already closed, the handler runs inside it.
- `revoke_with_handler(handler)` on an exclusive publication does not wait until subscribers have read everything. They
  can lose the rest. Wait for the handler before you close the client.

**A sender may exit after its last `offer` returned `Ok`**, if the driver is a program of its own. The message is in
the driver's shared memory. Over IPC, the driver keeps the log until every connected subscriber has read it. Over UDP,
it sends the rest while a receiver is connected, then keeps the log for another 5 seconds to send lost packets again.
That time is called **linger**. An embedded driver ends with your program, so wait until the subscriber has everything.
If you must know that a message arrived, wait for the receiver's answer, or for the recording.

**A receiver must end cleanly.** Ctrl-C and SIGTERM end a Rust program without dropping anything. The driver then keeps
the dead subscriber for up to 10 seconds, by default. An IPC publisher whose window is full waits that long, and sends to
nobody. So catch the signal, end your loop, and let `main` drop the subscription and the client:

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:stop_on_sigterm}}
```

## Building channel URIs

`AeronUriStringBuilder` has a method for each setting, so you cannot misspell one. The driver checks the values
when you add the stream.

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:channels}}
```

- Start with `ipc()`, `udp(endpoint)` or `udp_control(control, mode)`. Finish with `build()`, or with
  `build_into(&mut string)` to reuse a string.
- Common settings are `term_length`, `mtu_length` and `session_id(SessionId::Id(42))`. `fc(ChannelFlowControl::Min {
  .. })` sets the flow control, which decides whether the fastest or the slowest of several receivers sets the pace.
  `put_str(key, value)` sets any other one.
- A time setting has two forms. `linger_timeout` takes a `Duration`, and `linger_timeout_ns` takes Aeron's number.
- `param_owned(key)` reads a setting back. It is `None` if the setting is not there.

The same builder reads a channel that you got from elsewhere, such as a configuration file. Text that is not a channel
is an error:

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:read_channel}}
```

A channel for a spy keeps its `aeron-spy:` prefix, so `build()` returns the same channel. `init_on_string(channel)` reads
one into a builder that you have already.

## Text without hidden allocations

Aeron takes C strings. A literal such as `c"aeron:ipc"` costs nothing, and a computed one allocates where you
can see it:

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:channel_strings}}
```

Some calls take a `&str` and allocate a C string each time. They are for setup: `Aeron::connect_dir`,
`AeronArchive::connect`, and the channels of the persistent subscription and replication builders.

Text that a setter can change has three getters. For the driver directory of a context:

- `get_dir_owned()` returns a `String`. It allocates.
- `with_dir(|text| ...)` lends a `&str` to the closure. It does not allocate. Do not call a setter in the closure.
- `unsafe { get_dir() }` returns a `&str`. It does not allocate. Do not call a setter while you hold it.

## Driver failure and reconnecting

A client cannot outlive its media driver. When the driver stops, the client closes for good. Your
process keeps running and must create everything again.

- **What closes.** The client and everything made from it: publications, subscriptions, the Archive
  connection and persistent subscriptions. An Archive that uses the same driver stops too.
- **How you notice.** `offer` and `try_claim` return `Closed`. A poll returns 0 for ever, so a receive loop without a
  time limit calls `client.check_open()` when it does.
  The first error can be `ClientErrorClientIllegalState`. The next check gives the cause.
- **How long it takes.** By default, half a second after a clean stop, and about 10 seconds after a crash.
  `context.set_driver_timeout(..)` changes the second.
  With a short timeout, a pause of the host can close the client too.
- **When a new driver can start.** By default, also about 10 seconds after a crash. Before that, `aeronmd` exits
  with an error in the same directory, so keep restarting it.

To reconnect:

1. Drop the client and everything made from it.
2. Create a new client. **Without a running driver, this blocks** for the driver timeout, and then returns an error. So
   first call `Aeron::is_driver_active(dir, Duration::from_secs(3))` on each pass, until it returns `true`. It looks once
   and never waits. `dir` is a C string here, such as `&cformat!("{dir}")`. Try again, but not for ever: a wrong setting
   fails every time. `Aeron::check_driver` takes the same arguments, and its error says why no driver runs there.
3. Connect to the Archive again, with `async_connect` and `poll`.
4. Create your publications and subscriptions again, with the `async_add_` calls and `poll`.

**A service does this in its loop, one look on each pass, and goes on with its other work.** [When something
fails](failure-recovery.md) says for each failure what to make again, and has an example that you can copy. Three calls wait
for an answer: `async_connect` and the `build` of a persistent subscription for the media driver, and each Archive
request for the Archive. The example [uses another form of each](failure-recovery.md#no-step-waits). Creating the client takes
some milliseconds in any case.

To end the process instead, call `context.exit_on_error()?` before you create the client. On a client error it
prints `ERROR: (<code>): <message>` to stderr and exits with status 1, as Aeron's own handler does. It replaces
your own error handler.

Messages sent while a subscriber is away are lost to it, unless the Archive records them.

### What a crash can lose from a recording

**`offer` returns `Ok` before the Archive has the message on disk.** It puts the message in shared memory. A
subscriber can read it there before the Archive writes it to its file.

A crash loses the messages that were not written. They can be many. After the driver crashes, a publisher can
keep sending until its window is full. Nothing records those messages, but subscribers on the same host still receive
them over IPC. `offer` then returns `BackPressured` until the client notices the crash, after about 10 seconds by
default. To know earlier, watch for a `position()` that stands still for some seconds although you have messages to
send, or run [`aeron-stat`](media-driver.md#read-driver-statistics).

After the restart, the publisher continues from the end of the recording. **New messages then get the
positions of the lost ones:**

```text
Before the crash    recorded 1 2 3, consumer processed 1 2 3 4 5
After the restart   recorded 1 2 3 6 7 8
```

A consumer that starts after its last message, 5, starts at message 8. If all messages have the same size, it
skips 6 and 7, and Aeron reports no error. If its position falls inside a new message, the persistent
subscription fails each time with `does not point to a valid frame`.

### Resume without losing messages

With these rules, the publisher and the consumers can be separate processes and restart in any order.

**Publisher**

1. Give each message a sequence number, one higher than the last. Continue the numbers after a restart.
2. Keep your own copy of each message, with the position that `offer` returned for it. Drop the copy only when
   `RecordingProgress::check` has passed the position of a later message, so you always keep the last confirmed one.
3. When `check` returns `Stopped` or `CounterReplaced`, or `archive.check_open()` fails, close the publication and connect
   again. If only the Archive crashes, these are your only signs. The client and the publication stay open.
4. After a restart or a reconnect, continue the recording at its stop position. First drop the copies that the
   recording holds up to that position. Then send the rest again, in order. Each one gets a new position.

Where you keep the copy depends on the message:

- **You may not lose it, such as an order.** Save it to disk before you confirm it to its sender, or be able to
  get it again from its source. A copy in memory is lost if the publisher crashes too.
- **The next one replaces it, such as a price.** Keep no copy and send only new messages after a restart. The
  next message shows the consumer a gap. If there is no next message, nothing shows the loss.

**Consumer**

1. Check the sequence number first. Drop a number that you have already processed, because some messages arrive
   twice. At a gap, stop and report it at once. For prices, report it and continue. Never drop messages by
   position, because new messages reuse positions.
2. Process the message. Save its sequence number together with the state that it changed.
3. Remember `header.position()` of the last message you finished. When the recording has reached that position,
   store it. Never store the recording's own position, because the recording can be far ahead of you.
4. Start the persistent subscription at the stored position. Do this after a restart, and also when
   `on_live_left` runs. The old subscription would continue after messages that may not be recorded.
5. When `check` says that the recording stopped, connect to the Archive again. Then look for the recording again with
   `poll_for_recording_id`.

The [`failure_recovery` example](failure-recovery.md#the-example) follows these rules. Its tests kill the driver and the
Archive, and check that the consumer and the recording have every message. It keeps its state in memory, because its
process stays alive. **If yours can end, [save that state](failure-recovery.md#when-the-process-ends).** Without it, the
example refuses a stream that already has a recording.

The publisher keeps its messages in an outbox. `sent` counts the messages that went out on the present publication:

```rust,ignore
{{#include ../ergo-aeron/examples/failure_recovery/writer.rs:outbox}}
```

After a failure, it adds a publication that continues the recording. [The steps before and
after](failure-recovery.md#the-writer) ask the Archive, and wait until it records:

```rust,ignore
{{#include ../ergo-aeron/examples/failure_recovery/writer.rs:add_publication}}
```

The consumer subscribes at its stored position:

```rust,ignore
{{#include ../ergo-aeron/examples/failure_recovery/reader.rs:subscribe}}
```

On each pass it reads. `left_live` is set by the listener's `on_live_left`:

```rust,ignore
{{#include ../ergo-aeron/examples/failure_recovery/reader.rs:read}}
```

It reads how far the recording has got from shared memory, not with a request:

```rust,ignore
{{#include ../ergo-aeron/examples/failure_recovery/reader.rs:store_position}}
```

And what it does with each message:

```rust,ignore
{{#include ../ergo-aeron/examples/failure_recovery/reader.rs:inbox}}
```

Some cases need more:

- **The consumer is on another host.** `RecordingProgress` needs a client of the Archive's own media driver.
  Without one, call `archive.get_max_recorded_position(recording_id)` on a separate thread with its own Archive
  connection. It waits for the Archive's answer, by default up to 10 seconds when the Archive is down.
- **The host can lose power.** A recorded message is in the Archive's file, but the operating system may not have
  written it to disk. The recording then ends earlier after the restart, usually without an error. To prevent that,
  start the Archive with `-Daeron.archive.file.sync.level=1` and `-Daeron.archive.catalog.file.sync.level=1`. Each
  write then waits for the disk. If only the processes die, the operating system still writes what is in the file.
- **The Archive refuses to start.** It never shortens a recording by itself. It exits with this error at every start:

  ```text
  Found potentially incomplete last fragment straddling page boundary in file: /archive/0-16777216.rec
  Run `ArchiveTool verify` for corrective action!
  ```

  The last message crosses a 4,096-byte page of the file, and its part in a later page is all zeros. Either the crash
  interrupted the write, or the message really holds those zeros. The Archive cannot tell, so you must decide. The
  tool cuts off this one message, even if it is complete and `check` had confirmed it:

  1. Copy the Archive's directory.
  2. Run the tool from the Archive's own jar. The file name starts with the recording ID, here 0. Answer `y` to cut
     off the last fragment.

     ```sh
     java --add-opens java.base/jdk.internal.misc=ALL-UNNAMED -cp aeron-all-1.54.4.jar \
       io.aeron.archive.ArchiveTool /archive verify 0
     ```

  3. Start the Archive and compare the recording's stop position with the last position that `check` gave your
     publisher. If the stop position is lower, a confirmed message is gone. Send it again before you send anything
     new. If you no longer have it, stop and report the loss.
  4. Start a consumer whose stored position is higher than the stop position at the stop position.

  For messages that you may not lose, drop a copy only when `check` is past its position. A later message is then in
  the file, and the tool cannot cut this one. Save the last confirmed position too.

### Stop without losing messages

A clean stop loses messages as well if the publisher is still sending. Stop in this order:

1. The publisher stops sending.
2. It [waits for the recording](archive-guide.md#waiting-for-a-recording) to reach the position that its last `offer`
   returned.
3. Stop the Archive and the driver.

## Driver diagnostics

To look at a running driver, start with [Debug and monitor](debug-and-monitor.md). To read the same
data from your own program:

- `Aeron::is_driver_active(dir, timeout)` says whether a driver runs there. It needs no client, and never waits.
- `Aeron::check_driver(dir, timeout)?` does the same, and its error says why not. `ClientErrorDriverTimeout` means that
  none runs there now, so look again later. Any other error stays until somebody acts: your process may not read the
  driver's files, or the driver is an incompatible version.
- `AeronCnc::read(dir, closure)` opens the driver's file for one look. It needs no client.
- `AeronCnc::open(dir)?` keeps it open. Read its counters and `driver_heartbeat_ms()` as often as you like. The
  heartbeat is `None` after a clean stop of the driver.
- `AeronCncMetadata::load_from_file(dir)?` reads only the driver's settings. It works on a read-only mount and returns
  `None` while the driver is starting.
- `client.counters_reader()` reads the counters through a client that you already have.

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:read_counters}}
```

The reader returns plain numbers for types and states. Convert them to names:

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:inspect_counter}}
```

A counter that Aeron keeps for a stream has the stream in its key. `StreamCounterKey::from_key(counter_type, key)` gives you
the session ID, the stream ID and the registration ID. It returns `None` for any other counter.

### Counters of your own

`client.add_counter(..)` adds a counter that lives as long as your handle. `client.add_static_counter(..)` adds
one that keeps its value across client restarts, until the driver stops. To open it again, call
`add_static_counter` with the same type ID and registration ID.

To find a counter without its number, use the counters reader:

- `find_by_type_id_and_registration_id` finds a counter by its own registration ID.
- `find_by_stream_registration_id` finds one that Aeron keeps for a stream, such as a publisher's limit. Pass the
  subscription's `registration_id()` or the publication's `original_registration_id()`.

### Session IDs and positions

- `client.async_next_session_id(stream_id)` gives you a free session ID before you add a publication. Call
  `poll()` on the request until it returns `Some(id)`.
- `ergo_aeron::logbuffer` converts between a position, a term ID and an offset, for example to find a gap in
  a stream. A term is one of the three parts of a log. Take the initial term ID and
  `position_bits_to_shift` from the same stream.
