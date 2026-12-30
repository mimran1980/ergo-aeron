# Archive

> The code samples come from tested source files. GitHub shows them as include lines, so read this page in the [book](https://mimran1980.github.io/ergo-aeron/docs/archive.html).

The Aeron Archive is a server that records streams to disk and replays them. A **recording** is one session
of a stream, saved to disk. It has a **recording ID**. A message keeps its **position** in the recording, so you
can start a replay at a position that `offer` or `header.position()` gave you. That is the end of the message, so the
replay starts with the next one. To get the message itself again, start at `header.start_position()`.

Requests on an `AeronArchive` wait for the Archive's answer. Make them before your loop starts, or send them [without
waiting](failure-recovery.md#no-step-waits) through `archive.proxy()`.
A replay is a subscription like any other, so you can poll it on the trading thread. See
[what each call costs](archive-guide.md#what-each-call-costs).

Add the `archive` feature in `Cargo.toml`. Keep `media-driver` if you also run a driver inside your program:

```toml
[dependencies]
ergo-aeron = { version = "0.1", features = ["archive", "media-driver"] }
```

## Run an Archive for development

The server is a Java program that brings its own media driver, so stop your `aeronmd` first. You need Java 17 or later and
[`aeron-all-1.54.4.jar`](https://repo1.maven.org/maven2/io/aeron/aeron-all/1.54.4/) from Maven Central.

```sh
java --add-opens java.base/jdk.internal.misc=ALL-UNNAMED -cp aeron-all-1.54.4.jar \
  "-Daeron.dir=${AERON_DIR:-/dev/shm/aeron-$(id -un)}" \
  '-Daeron.archive.control.channel=aeron:udp?endpoint=localhost:8010' \
  '-Daeron.archive.replication.channel=aeron:udp?endpoint=localhost:0' \
  io.aeron.archive.ArchivingMediaDriver
```

- `aeron.dir` is the driver's directory. Java does not read `AERON_DIR`, so this line passes it on. On macOS, set
  `AERON_DIR` first, to a directory that holds nothing else.
- The **control channel** is where the Archive listens for requests. The **replication channel** receives recordings
  from another Archive. The server needs both, even if you never copy one.
- It saves recordings in `aeron-archive` under the current directory. `-Daeron.archive.dir` changes that. Keep
  recordings out of the driver directory, because [each start of the driver deletes what is
  there](media-driver.md#the-driver-directory).
- **Do not publish on stream 10 of `aeron:ipc` beside an Archive.** The Archive reads its own commands there, and
  each of your messages gives it an error. Its other default streams are 20 and 30.

In tests, start the same server from Rust. Set `ERGO_AERON_ARCHIVE_JAR` to the path of the jar. The helper makes
a new directory inside each of the first two paths, and removes them when `process` drops.

```rust,ignore
{{#include ../ergo-aeron/examples/record_and_replay.rs:start_archive}}
```

This server's client and image timeouts are 60 seconds, so it notices a lost client late. To see the events of its driver
and Archive, run the test with `JAVA_TOOL_OPTIONS="-Daeron.event.log=admin -Daeron.event.archive.log=all"`.

## Connect

Your client needs a media driver on its own host. Here it shares the driver that the `java` command started:

```rust,ignore
{{#include ../ergo-aeron/examples/archive_connect.rs:connect_archive}}
```

- `connect` blocks until the Archive answers. That is fine at start-up. In the loop of a service, call
  `context.async_connect()` once, and then `poll()` on what it returns on each pass.
- **`async_connect` itself waits for the media driver**: some 30 ms, and up to the driver timeout if the driver is frozen.
  For an Archive on your own host, use the request channel `aeron:ipc` and the response channel
  `aeron:ipc?control-mode=response`. Then it does not wait.
- The request channel is the Archive's address. The response channel is an address of your host that the Archive can
  reach. With port 0, the system chooses a free port.
- After a [reconnect](client-guide.md#driver-failure-and-reconnecting), call `context.set_aeron(&client)?` with
  the new client before you connect to the Archive again.
- If the server checks credentials, declare the context with `let mut` and call `context.set_credentials(bytes)`.
- **Without an error handler, as here, `archive.do_work()?` returns late errors**, such as a refusal to record. With one,
  [only the handler gets them](archive-guide.md#errors).

## Record and replay a stream

These steps are the [record_and_replay example](../ergo-aeron/examples/record_and_replay.rs). In a checkout, run it with
`ERGO_AERON_SYS_FROM_SOURCE=1 cargo run -p ergo-aeron --release --example record_and_replay`.

### 1. Record

Ask the Archive to record a stream and add the publication. The Archive starts to record a moment later. Look for the
recording with `poll_for_recording`, which never waits, until it is there:

```rust,ignore
{{#include ../ergo-aeron/examples/record_and_replay.rs:find_recording}}
```

Then send. The `offer` helper [retries as shown before](client.md#publish-message).

```rust,ignore
{{#include ../ergo-aeron/examples/record_and_replay.rs:record}}
```

**The loop of a service must not wait**, as this example does. Start from the [state
machine](archive-guide.md#waiting-for-a-recording) instead.

- Start the recording first. The Archive records from the moment that it joins the stream.
- With `AutoStop::Enabled`, the Archive stops when the first publication that it records has closed, **even if others
  still send on the stream**. For several publishers use `Disabled`, and
  [stop the request](#stop-a-recording-and-continue-it) yourself.
- `SourceLocation::Local` is for a publication on the Archive's own driver. For a stream from another host, use
  `Remote`. The Archive joins that one over the network, and another receiver can be faster. If you send before you have
  found the recording, the first messages can be missing from it.
- **For a local UDP stream, also run a receiver.** The Archive alone does not count as a subscriber there, so `offer`
  returns `NotConnected` until a receiver joins. To publish without one, add `ssc=true` to the publication's channel.

### 2. Wait for the Archive

`offer` returns before the Archive has the message. Check the recording until it has reached the position that your last
`offer` returned. `check` never waits either:

```rust,ignore
{{#include ../ergo-aeron/examples/record_and_replay.rs:recording_progress}}
```

After the last `offer`:

```rust,ignore
{{#include ../ergo-aeron/examples/record_and_replay.rs:wait_until_recorded}}
```

The message is now in the Archive's file. A power failure can still lose it, unless you [make each write wait for the
disk](client-guide.md#resume-without-losing-messages). Save the `recording.recording_id()` for the replay.

### 3. Replay

Replay to another stream ID. On the original one, the recorder and the live subscribers would get the old
messages again.

```rust,ignore
{{#include ../ergo-aeron/examples/record_and_replay.rs:replay}}
```

- `start_replay` returns a `ReplaySessionId`. Its `image_session_id()` goes into the channel, so that you receive this
  replay only. `stop_replay` takes the whole ID.
- A poll can return 0 before the replay is complete. Stop at the number of messages that you expect, or when
  `header.position()` reaches what the last `offer` returned. Set a deadline. A recording can end in padding, which
  gives you no message: to read up to its stop position, compare that with the image's `position()`.
- To start part-way, pass a saved position to `.position(..)`. [Replay limits](archive-guide.md#replay-limits) set the
  end.

## Stop a recording and continue it

`start_recording` makes a **request**, which the Archive keeps as a subscription. `archive.stop_recording_subscription(id)`,
with the ID that `start_recording` returned, stops the request and all its recordings.

A recording also stops when its publication closes. With `AutoStop::Disabled` the request stays, and makes a new recording
of the next publication. So stop the request before you continue a recording.

**If the publisher kept sending, call `start_recording` again.** You get a second recording with a new ID. Messages
sent in between are in neither.

A recording cannot have a gap. To continue one, close the publication, and add a new one that starts where the recording
ends. The [continue_recording example](../ergo-aeron/examples/continue_recording.rs) waits for each step. In the loop of a
service, do it as [the writer of `failure_recovery`](failure-recovery.md#the-writer) does.

```rust,ignore
{{#include ../ergo-aeron/examples/continue_recording.rs:continue_recording}}
```

- **Step 2 starts with the channel you gave `start_recording`.** Add the publisher's other settings, such as `ssc=true`.
  Keep the initial term ID, term length and MTU. The new publication can use a fresh session ID.
- **If the publisher is another program,** send it the text of `channel`. It does step 3 and replies with its session ID
  for step 4. It sends no messages until you say that the recording runs. If it is on another host, use
  `SourceLocation::Remote` in step 4.
- If you set the old session ID explicitly, step 3 can fail with `existing publication has clashing sessionId` for a
  second or two, or some 10 seconds after a crash. If it goes on, a
  [failed request](#if-the-archive-refuses-or-fails-to-record) can still hold the old publication.

### If the Archive refuses or fails to record

`Ok` from `start_recording` or `extend_recording` means only that the Archive took the request. When it sees the
publication, it can still refuse. `archive.do_work()` then returns the reason. Here the publisher had kept sending:

```text
cannot extend recording 7 image.joinPosition=787776 != rec.stopPosition=363200
```

**Then stop the request with `archive.try_stop_recording_subscription(id)?`.** Otherwise the Archive can stay a subscriber
that never reads. After up to 32 MiB over IPC, `offer` returns `BackPressured`, until you stop the request or the Archive
ends. Closing your Archive client does not help.

- Do the same when a recording fails later, such as on a full disk. `check()` then returns `Stopped`.
- The call returns `false` if the Archive has cleaned up. With `Enabled` it always does, except after a refused
  `start_recording`.
- The call waits. In a loop, use `archive.proxy().stop_recording_subscription(correlation_id, id)` with a fresh
  correlation ID and the **subscription ID returned by the original request**. If it returns `false`, try again on
  the next pass. A stop by channel and stream can stop a replacement recording if the Archive has already cleaned up.
  In that case a stop by ID reports `UnknownSubscription` through `do_work()` or your error handler. Ignore that
  error only for this cleanup request.

## Follow a recording into live messages

A consumer that joins late, or that restarts, reads the recording first and then the live stream. Use a
[persistent subscription](archive-guide.md#persistent-subscriptions). It does the switch for you, without a
missing or repeated message. **Set its `start_position`**: the default is live messages only. If it loses the live
stream later, messages can come twice or, rarely, get lost, so put a sequence number in each one. An [Archive
crash](archive-guide.md#after-a-crash-of-the-archive-or-its-driver) needs more care.

## When a request takes too long

By default, a request fails after 10 seconds without an answer. Change that with `context.set_message_timeout(duration)`
or `AERON_ARCHIVE_MESSAGE_TIMEOUT=10s`. The Archive may still have done what you asked, so
[check before you ask again](archive-guide.md#when-the-archive-goes-away).

## More examples

| Example | Shows |
| --- | --- |
| [non_blocking_recording](../ergo-aeron/examples/non_blocking_recording.rs) | A state machine for a service with an Archive on its host: connect, record and publish in one loop. No step waits for an answer |
| [failure_recovery](failure-recovery.md) | A service that survives every failure of the driver, the Archive and its partners, with no message lost |
| [recording_replication](../ergo-aeron/examples/recording_replication.rs) | A copy of a recording on a second Archive |
| [recording_throughput](../ergo-aeron/examples/recording_throughput.rs) | How fast your disk records |
| [archive_error_handling](../ergo-aeron/examples/archive_error_handling.rs) | Errors, signals and a restarted Archive |
