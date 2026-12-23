# Archive guide

> The code samples come from tested source files. GitHub shows them as include lines, so read this page in the [book](https://mimran1980.github.io/ergo-aeron/docs/archive-guide.html).

Read the [Archive page](archive.md) first. This page covers waiting for a recording, replay limits, joining a live
stream, and what to do when the Archive fails. Aeron's wiki describes [the Archive
server](https://github.com/aeron-io/aeron/wiki/Aeron-Archive) and its settings, and [persistent
subscriptions](https://github.com/aeron-io/aeron/wiki/Persistent-Subscriptions).

<a id="hot-path-costs"></a>

## What each call costs

Only the first two calls belong in a busy loop. Make the others on a thread that may wait.

| Call | Cost |
| --- | --- |
| `progress.check()` on a [recording](#waiting-for-a-recording) | Reads shared memory. Never waits |
| `ps.poll_messages(..)` on a [persistent subscription](#persistent-subscriptions) | Polls its Archive connection, then delivers messages |
| `archive.do_work()`, `archive.poll_for_error()` | A lock, and one look for an answer from the Archive |
| `publication.get_archive_position()` | A lock and a scan of all the driver's counters |
| `archive.wait_for_recording(..)` | Blocks until the recording runs. Scans the counters every millisecond |
| Every request, such as `start_recording`, `start_replay` or `list_recordings_fn` | Waits for the Archive's answer. Sleeps for up to 1 ms between looks |

To change how requests wait, create the context with
`AeronArchiveContext::with_idle_strategy(NativeIdleStrategy::Yielding)` or another
[strategy](client-guide.md#the-conductor-thread).

## Waiting for a recording

The Archive shows how far it has recorded in a counter, which clients of the same media driver can read.

1. After you start or extend a recording, call `archive.wait_for_recording(stream_id, session_id, timeout)?`. It waits
   until the Archive records, and returns a `RecordingProgress`. If you know the recording ID, call
   `archive.wait_for_recording_id(id, timeout)?`.
2. Call `check()` on each pass of your loop. It never waits. Compare the position with the one that your last `offer`
   returned, as the [record and replay example](archive.md#2-wait-for-the-archive) does.

| `check()` returns | What to do |
| --- | --- |
| `Recording(position)` | The Archive has everything up to `position` |
| `Stopped`, `CounterReplaced` | The recording has ended. It may still have reached your position: compare `archive.get_stop_position(id)` |

When the wait fails, the error says why:

| Error | Cause |
| --- | --- |
| `the Archive has no recording of session .. on stream ..` | You did not call `start_recording`, or its channel or stream ID is not the publication's |
| `recording .. stopped at position ..` | The publication has closed, or somebody stopped the recording |
| `the Archive is not on this client's media driver ..` | Your client uses another driver than the Archive, or the Archive is older than 1.49 |
| `there was no time to ask the Archive why` | The timeout is only a few milliseconds |
| `recordings .. and .. both have session ..` | Two channels use the same stream ID and session ID. Wait by recording ID |
| An error from the Archive, such as `cannot extend recording ..` | The Archive accepted your request, and could not record. If the Archive context has an error handler, that gets this error and the wait times out |

**In a loop that must not wait**, look the counter up yourself:

1. Call `RecordingPos::find_counter_id_by_stream(&counters, stream_id, session_id, Some(archive_id))?`, or
   `find_counter_id_by_recording_id`. Take `archive_id` from `archive.get_archive_id()`. **Do this only for an Archive on
   your client's own driver.** An Archive on another host can have the same ID as a local one. To rule that out, give each
   Archive its own with `-Daeron.archive.id`.
2. If the answer is `None`, the Archive does not record yet. Try again on a later pass.
3. Create the progress with `RecordingProgress::new(&client, counter_id)?`.

`find_counter_id_by_session` does not check the stream. If you choose session IDs yourself, several streams can have
the same one, and it can return another stream's counter.

**On another host**, you cannot read that counter. Ask the Archive instead:

1. Call `archive.find_last_matching_recording(0, channel_part, stream_id, session_id)?`. It returns `None` until a
   recording matches. `channel_part` is any part of the recorded channel.
2. Call `archive.get_max_recorded_position(id)?` until it reaches your position.

Set a deadline for both steps. If you choose session IDs yourself, step 1 can return an older recording with the same
one. That recording has stopped, so its position never moves, and `get_stop_position(id)?` is `Some`.

## Finding recordings

- `list_recordings_fn(from_id, limit, closure)?` calls your closure for each recording and returns how many there
  were. Do not call the Archive inside the closure. Keep a copy with `descriptor.to_owned()`.
- `find_recording_for_stream(stream_id)?` returns the newest recording of a stream. It reads the whole list, so save the
  recording ID instead of asking on every start.
- The Archive refuses a listing while an earlier one, such as one that timed out, still runs. The error then has the
  wrong `code`. Match on its message.
- `get_recording_position(id)?` is `Some` only while the recording runs, and `get_stop_position(id)?` only after it
  has stopped. `get_max_recorded_position(id)?` works in both cases.

**Do not restart a consumer at the end of the recording.** It would skip the messages that it has not read. Start at
[the consumer's own position](#after-a-crash-of-the-archive-or-its-driver).

## Replay limits

A replay starts at the beginning of the recording. `position(..)` starts it after a message that you name by its
position. Take that from `offer`, or from `header.position()` of a whole message: in one fragment of a long message, it
points inside the message. It must also lie before the end of a stopped recording. `limit(..)` chooses the end:

| `ReplayLimit` | The replay ends |
| --- | --- |
| `Available` (default) | At what is recorded when the Archive gets the request, even if the recording goes on |
| `FollowLive` | When the recording stops. Until then it delivers what is added |
| `Bytes(n)` | After `n` bytes, headers and padding included. It finishes the fragment that it is in, so a long message can be cut between two fragments |

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:replay_limits}}
```

An `Available` replay of an empty recording fails with `AeronArchiveErrorCode::EmptyRecording`. A `FollowLive` replay
of one waits for the first message, if the recording is still running.

## Persistent subscriptions

A persistent subscription replays a recording, then changes over to the live stream. If it loses the live stream,
it goes back to the recording and joins again later. It needs Aeron Archive 1.51 or later.

The first change from the recording to the live stream misses and repeats nothing. **Losing the live stream during a poll
can repeat or lose messages, and you get no error:**

- The messages of that poll can come again.
- Rarely, a message of three or more fragments is lost. With the default MTU, that is one longer than 2,752 bytes.

This happens in Aeron's C code when the driver drops a slow subscriber of a `tether=false` channel, or when the publisher
revokes its publication. Put a sequence number in each message, skip the numbers that you have already seen, and treat a
missing number as an error. Or use a client in [invoker mode](thread-safety.md#client-agent-invoker) for this
subscription. In our tests with a slow subscriber, that client repeated and lost nothing.

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:persistent_subscription}}
```

- `recording_id` is needed even if you start live. Save it when you record.
- `live_channel` is the channel that a live **subscriber** would use, and `live_stream_id` is the recorded stream.
  If several publishers share the stream, add `session-id` to the channel.
- Give the replay a stream ID of its own, and a channel that the Archive can reach. For an Archive on another host,
  replace `localhost` with your own address.
- `start_position` takes `StartPosition::Beginning`, `StartPosition::At(position)` or `StartPosition::Live`. The
  default is `Live`, with no replay.
- Many persistent subscriptions can share a client. Give each one an Archive context of its own, and do not change
  that context while the subscription is open.

The optional listener tells you when the subscription joins and leaves the live stream. It runs on the thread that polls.

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:persistent_listener}}
```

<a id="duty-cycle"></a>

### Poll it

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:duty_cycle}}
```

- Check `has_failed()` after **every** poll. A failed subscription can return zero work for ever, with no error.
- Remember a position only after you have processed the message. [After a
  crash](#after-a-crash-of-the-archive-or-its-driver) you start from it.
- Use `poll_messages` or `controlled_poll_messages`, never both on one subscription. Each has its own buffer for a
  long message.
- The closure gets whole messages, so you need no assembler. Count messages there: the work count includes other steps.
- `ps.is_live()` is true once the subscription has changed over. It can still be behind.

**The first receiver of a UDP stream can wait before it joins.** Say the Archive records on the publisher's host, the
publisher's channel has `ssc=true`, and nobody else receives the stream. No receiver then holds the publisher
back, and your subscription can need up to the image liveness timeout, 10 seconds by default, to join. It misses and
repeats nothing. To avoid the wait, keep another receiver on the stream, or shorten `AERON_IMAGE_LIVENESS_TIMEOUT` on
the subscriber's driver.

### After a crash of the Archive or its driver

A persistent subscription alone does not protect you from an Archive crash. A live message can arrive before the
Archive has recorded it. The crash then loses it from the recording, and a new message takes its position.
[Resume without losing messages](client-guide.md#resume-without-losing-messages) has the rules to follow. It also
covers power loss and an Archive that refuses to start.

These errors mean that your start position was not recorded. Start from a position that is.

| Error contains | Cause |
| --- | --- |
| `must be less than the limit position` | The recording ends before the start position. |
| `does not point to a valid frame` | New messages of another size have taken the position. |

To continue a recording that stopped:

1. Read `stop_position` from its `RecordingDescriptor`. If it is `None`, the Archive is still recording. Try later.
2. Add an exclusive publication with the recording's session ID. Give its channel that position with
   `AeronUriStringBuilder::set_initial_position`, and the recording's MTU with `mtu_length`. The error
   `existing publication has clashing sessionId` means that the old publication is not gone yet. Try again.
3. Call `archive.extend_recording`.
4. Send nothing until `archive.wait_for_recording_id` [has returned](#waiting-for-a-recording).

The `resume` function of the [reconnect example](../ergo-aeron/examples/reconnect.rs) does this.

If only the Archive crashes, your client and the live stream keep running, but nothing is recorded:

- By default, `RecordingProgress::check` returns `Stopped` after about 10 seconds. Until then, an IPC publisher gets
  back pressure once its window is full.
- The publisher must then close its publication and continue the recording with a new one.
- The restarted Archive has a new counter, and a new ID unless you set `aeron.archive.id`. Publisher and consumer must
  connect to it again and look the counter up again.

## Replay merge

A replay merge moves a UDP subscription that you manage from history to live messages, once. Prefer a persistent
subscription, unless you need to control the live subscription yourself. The
[replay merge example](../ergo-aeron/examples/replay_merge.rs) shows all of it.

1. Give the merge an Archive connection of its own. Any other call on that connection can take an answer that the
   merge waits for. One context can make both connections, as below.
2. Create a UDP subscription with `control-mode=manual`, the live stream ID and the publisher's session ID. Pass it to
   `AeronArchiveReplayMerge::new`, with the replay and live destinations.
3. Poll the merge until `is_merged()`, as below. Set a deadline, because two cases never end: a subscriber that is
   slower than the publisher, and a publisher that has stopped.
4. Drop the merge and its clones. Then poll the subscription directly.

The two connections:

```rust,ignore
{{#include ../ergo-aeron/examples/replay_merge.rs:two_connections}}
```

The loop:

```rust,ignore
{{#include ../ergo-aeron/examples/replay_merge.rs:merge_loop}}
```

- If a deadline passes, drop the merge. Start a new one when the publisher is back: at your last position if it
  continues the recording, or at the beginning if it makes a new one.
- If the Archive refuses the replay, for example because the recording does not exist, the error of the poll has the
  wrong `kind()`. Match on its message.
- Dropping an unfinished merge waits for the driver. If the driver has died, that takes up to 10.5 seconds by default.

## Errors

A request that the Archive refuses returns an `AeronArchiveError`. Match on its `code`, an `AeronArchiveErrorCode`.
Settings and `connect` return an `AeronCError`. In a function that returns `AeronCError`, `?` converts the first into
the second.

An error can also arrive after you stopped waiting for it. If you hold an Archive connection, call `archive.do_work()`
now and then on its thread:

- It passes late errors to the context's error handler. Without a handler it returns them.
- Without a handler, the next request drops a late error. After `start_recording` or `extend_recording`, call
  [`wait_for_recording`](#waiting-for-a-recording) before any other request, with a timeout of a few seconds. It
  returns the error of an Archive that refuses when it sees the publication. An error in the last second of the timeout
  can be lost, because the wait then asks the Archive for the reason. A recording that fails later, for example because the disk is full, stops:
  `check()` then returns `Stopped`, and `archive.do_work()` returns the error.
- It passes recording signals, such as start and stop, to the context's signal consumer.
- It returns an error when the connection is lost, before your next request finds out.

Set handlers on the context before you connect. A connection keeps the ones that its context had then. To
change one later, keep the `SharedHandler` that the setter returned, and change what is inside
`handler.lock()`. Never do that from inside the callback, because it would wait for itself.

### When the Archive goes away

After a crash, it takes the client some 10 seconds, by default, to find the Archive's connection gone. Until then a
request can fail with a timeout or a connection error, after waiting up to 10 seconds. Then one call returns
`NotConnected`, and later calls on that connection return `IllegalState`. If a request times out or fails to connect, take
the Archive as gone and follow the steps below. Call `archive.do_work()` every few seconds
on a connection that you keep: the Archive can close one that nobody reads.

1. Drop the connection, its clones and the contexts from `retain_archive_context()`.
2. Call `client.check_open()`. If the client has closed too, [create everything
   again](client-guide.md#driver-failure-and-reconnecting).
3. Connect again. A request that timed out may have worked, so look at which recordings and replays run
   before you repeat it.

The [error handling example](../ergo-aeron/examples/archive_error_handling.rs) does this.
