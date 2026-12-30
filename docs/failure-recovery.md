# When something fails

> The code samples come from tested source files. GitHub shows them as include lines, so read this page in the [book](https://mimran1980.github.io/ergo-aeron/docs/failure-recovery.html).

Nothing repairs an Aeron handle. After a failure you drop it, and make a new one. This page says how much to drop, and what
to keep. The [`failure_recovery` example](https://github.com/mimran1980/ergo-aeron/tree/main/ergo-aeron/examples/failure_recovery)
does all of it in one loop, and no step of it waits for an answer, except in [one short gap](#no-step-waits).

**What the tests cover.** They kill, freeze and stop a real media driver and a real Archive, Aeron's Java ones, on one host.
The streams use IPC, and the timeouts are 2 seconds. A stream or an Archive on another host is not tested: a lost network
shows as a partner that has gone, but the times can differ. A power loss is not tested either, and neither is a replay
that never arrives.

## What is gone, and what do I make again?

**Look from the top down.** The first thing that has gone goes with everything made from it:

```text
client                                    gone when its media driver has gone
 |-- Archive connection                   gone when the Archive has gone
 |    `-- publication and its recording   if one ends, make both again
 `-- persistent subscription              gone when it fails, or loses the live stream
```

**For up to 10 seconds, nobody can tell.** A slow subscriber, a dead Archive and a dead driver look the same: `offer`
returns `BackPressured`. Try later, and one of the rows below appears. The early sign is a `position()` that stands
still although you have messages to send.

Whatever fails, keep the messages that are not recorded yet, the reader's stored position, and the recording ID. Keep them
[on disk](#when-the-process-ends) if your process can end too. The times are Aeron's defaults.

### The client

Look with `client.check_open()` on each pass. A poll does not tell you: on a dead client it returns 0 for ever.

Each row is something that your program can see. "Make again" is what to drop and create anew, and "Keep" is what still
works. The last column is the time between the failure and the moment when you see it.

| You see | Make again | Keep | It means | You see it after |
| --- | --- | --- | --- | --- |
| `ClientErrorDriverTimeout` | The client and everything made from it | – | The driver was killed, or frozen for too long | 10 seconds |
| The same, with `MediaDriver has been shutdown` | The same | – | The driver stopped cleanly | 0.5 seconds |
| `ClientErrorConductorServiceTimeout` or `ClientErrorClientTimeout` | The same | – | **The driver is fine.** Your own process was frozen for more than 10 seconds, for example with its virtual machine | At once when it goes on |
| Nothing, after only your loop stood still for some seconds | Nothing | All | The client has a thread of its own. In [invoker mode](thread-safety.md#client-agent-invoker) it has none, and closes. After some minutes, the Archive ends its connection, because nobody read it | – |
| `Aeron::check_driver` returns an error | Nothing. Look again before you create a client | – | No driver runs yet. If the kind is not `ClientErrorDriverTimeout`, your process may not read the driver's files, or the versions do not fit | – |

**A dead driver or your own pause?** The log tells you. `MediaDriver keepalive: age=10124ms` is a silent driver, so look
there. `service interval exceeded` and `client timeout from driver` are pauses of your own process. So is
`unexpected close of heartbeat timestamp counter`, although its kind is `ClientErrorDriverTimeout`: the driver gave your
client up just before the pause ended. Look for a frozen container, a debugger, or a machine without a free CPU. If the
whole machine stood still, you can see either.

When the driver goes, or is frozen for that long, an Archive on the same host ends too. Something must start both again,
such as systemd or Kubernetes. After a crash, a new one refuses to start for about 10 seconds.

### Recording

Look with `archive.check_open()` on each pass. It never waits, and takes no answers off the connection.

The columns are those of [the client's table](#the-client).

| You see | Make again | Keep | It means | You see it after |
| --- | --- | --- | --- | --- |
| `archive.check_open()` fails, and goes on failing | The Archive connection, the publication and the recording | The client | The Archive has gone. `do_work()` returns `NotConnected`, and later `IllegalState` | 10 seconds over IPC, 12 over UDP. After a clean stop, 1 second |
| `check()` returns `Stopped`, and `archive.check_open()` works | The publication. [Continue the recording](archive.md#stop-a-recording-and-continue-it) with it | The client, the Archive connection | Only this recording has stopped. Or the Archive has gone, and the row above follows up to 2 seconds later | At once |
| `poll` of `async_connect` fails with a timeout | The Archive connection | The client | No Archive runs yet, or it has another stream ID | Your message timeout |
| `do_work()` returns an error of the Archive, such as `InvalidExtension`. Ignore `UnknownSubscription` after a stop | The publication, a moment later. First [stop the request](archive.md#if-the-archive-refuses-or-fails-to-record), or the Archive can block the publisher for ever | The client, the Archive connection | The Archive refuses to record | At once |
| No answer to a request before your deadline | The Archive connection, the publication and the recording. First look at the recordings, because the request may have worked | The client | The Archive is slow, or dead. The old connection can refuse to be asked again | Your deadline |

### Sending

What you can see when you send, and what to do. The columns are those of [the client's table](#the-client).

| You see | Make again | Keep | It means | You see it after |
| --- | --- | --- | --- | --- |
| `offer` returns `NotConnected` | Nothing | All | Nobody listens now | At once |
| `offer` returns `BackPressured` or `AdminAction` | Nothing. Stop when no message was recorded for too long | All | A subscriber is slow. Or it was killed: over IPC, [that lasts up to 10 seconds](client-guide.md#closing). Or it is the start of something worse. [One that never reads again](#a-subscriber-that-never-reads-again) holds the stream for ever | At once |
| `offer` returns `Closed` | See [the client](#the-client) | – | The client has gone, and closed the publication | – |
| Adding the publication fails with `clashing sessionId` | The publication, a moment later | The client, the Archive connection | The driver still has the old one. This ends by itself, unless a [failed request](archive.md#if-the-archive-refuses-or-fails-to-record) holds it | Some seconds after a crash |
| `offer` returns `MessageTooLong` | Nothing. Stop | – | It never fits. Split the message | At once |
| `offer` returns `MaxPositionExceeded` | Nothing. Stop | – | The stream is used up. With the shortest term, 64 KiB, that takes 128 TiB | At once |

After `MaxPositionExceeded`, go on by hand: let the readers finish the old recording, then start the publisher and the
readers with a new stream ID. A longer term makes a longer stream.

### Reading

What you can see when you read, and what to do. The columns are those of [the client's table](#the-client).

| You see | Make again | Keep | It means | You see it after |
| --- | --- | --- | --- | --- |
| A plain subscription receives nothing | Nothing. A new publisher joins by itself | All | The publisher has gone | – |
| `on_live_left` runs | The persistent subscription, at your stored position | The client | The publisher has gone, or has made a new publication | At once if it closed. 10 seconds if it was killed |
| `has_failed()` is true | The same | The client | See `get_failure_reason_owned()` | At once |
| A persistent subscription receives nothing, and `is_replaying()` is false | Nothing. It goes on by itself, without a limit | All | It is live, or waits for the publisher or the Archive. Its listener's `on_error` tells you about the Archive | – |
| A persistent subscription receives nothing, not even repeats, and `is_replaying()` is true | Nothing. Stop after a limit | All | The replay does not arrive. It starts again by itself, for ever | – |
| A sequence number is missing | Nothing. Stop | – | The message is lost | At once |

**With a live channel over UDP, the example can stop although nothing is lost.** If the reader cannot reach the live channel,
it stays in the replay. When no new message comes for longer than the limit, that looks like a replay that does not arrive.

### When to stop

**No answer means try again. A refusal means stop, unless it can end by itself.** You cannot always see which: a clashing
session ID ends by itself, a wrong channel does not, and both have the same error code. So try again after each, with a
pause and a limit.

- **Count the failures until a new message arrives or is recorded.** A new connection or a repeated message does not
  reset the count, because a service can get both and still fail for ever. Time without a failure does not count.
- **Count the waiting when something must come and nothing moves:** an answer, a replay, or the recording of a message that
  you have sent. It ends as soon as something moves. A long replay of old messages moves, and a service with nothing to
  do does not wait.
- Do not count a pause of your own process, such as a frozen virtual machine.
- When the limit is over, return the error from `main`. The process ends with exit code 1, and systemd or Kubernetes starts
  it again. That is the next bigger restart, and it needs [the saved state](#when-the-process-ends).
- Do not end the process inside a callback. It would skip everything that your program does at its end.

### When the process ends

A new process knows nothing of the old one. **If it began to count at 0 again, a new order would get the number of an old
one, and every reader would drop it as a repeat.** So the example refuses a stream whose recording it does not know:

```text
stream 5001 has recording 0, and this service does not know what it holds. Restore the saved state of the stream, or
use a new stream ID
```

To go on in a new process, save these to disk, and put them back before the first `poll`. They are the public fields of
`Outbox` and `Inbox`:

| Save | When | Without it |
| --- | --- | --- |
| Each message, and the number of the next one | Before the `poll` that can send it | The order is lost, or a new one gets its number |
| The session ID | Once, as soon as it is there | The service does not know its recording, and refuses |
| The position of each message | Now and then | Some messages go out twice, and the readers drop them |
| The recording ID | Once, as soon as it is there | The reader waits until the writer has found the recording |
| The next number of the reader | Together with what the message changed | A message counts twice in your program, or never |
| The stored position of the reader | Now and then, never without its next number | The reader starts at the beginning, and drops what it knows |

**Save first, then answer.** Save the state before you confirm an order to its sender, and before you count a message as
handled.

If you need none of the old messages, use a new stream ID for each process instead.

### A subscriber that never reads again

Every subscriber on your host can hold an IPC publication, also one that somebody left in a debugger, or the Archive
[after it refused or failed to record](archive.md#if-the-archive-refuses-or-fails-to-record). `offer` then returns
`BackPressured`, and nothing on your side is broken.

- **The outbox has a limit.** Then `push` returns `OutboxFull`. Keep the message and try later, or refuse it to whoever
  sent it to you.
- **The service gives up** when no message was recorded for `give_up_after`.
- **To limit how long one reader can hold the others,** add `tether=false|rejoin=false` to that reader's channel. The
  driver drops a reader that stays far behind, so it loses messages.
  - This takes 10 to 12 seconds, and until then `offer` can still return `BackPressured`. To shorten it to about 5, set
    `untethered-window-limit-timeout=2s` on the **publication's** channel, or
    `AERON_UNTETHERED_WINDOW_LIMIT_TIMEOUT=2s` on the driver. The driver does not start if the variable is `1s` or less.
  - Without `rejoin=false`, the driver lets the reader back in 10 seconds later. If it still does not read, it holds the
    others again. With it, the reader needs a new subscription to come back.

## The example

One loop calls `service.poll`, and goes on with its other work:

```rust,ignore
{{#include ../ergo-aeron/examples/failure_recovery/main.rs:run}}
```

The example has these files:

| File | What it has | Copy it |
| --- | --- | --- |
| `service.rs` | The client, the levels, and what a failure means | Always |
| `retry.rs` | The pause and the limit | Always |
| `writer.rs` | The Archive connection, the publication and its recording | To send |
| `reader.rs` | The persistent subscription | To read |

### A level

Each level is an enum with one state for each step. It owns what is made from it. When a `poll` fails, this drops the
state, and everything below goes with it:

```rust,ignore
{{#include ../ergo-aeron/examples/failure_recovery/service.rs:level}}
```

The top level is the client. It looks at itself first, and then polls the levels below:

```rust,ignore
{{#include ../ergo-aeron/examples/failure_recovery/service.rs:client}}
```

The Archive connection does the same one level lower. The look at the top costs 1 ns for the client and 2 ns for the
Archive connection, so the example does it on each pass:

```rust,ignore
{{#include ../ergo-aeron/examples/failure_recovery/writer.rs:archive}}
```

**For a second stream, add it to the list:** `vec![Stream::new(5001, limit), Stream::new(5002, limit)]`. Each stream has its
own levels below the client. While one is made again, the others go on. When one reaches the limit, the whole service stops.
A stream that only reads has `sends = false`, and needs the recording ID from you.

For something else that stands on the client, such as a plain subscription, add a field to `StreamLevels` and one line to
the loop that polls them. Make a level only for what must survive the failure of its neighbour. If nothing must, one level
for everything is simpler.

### No step waits

Four calls wait although they do not look like it. The example avoids each:

| Call | Waits for | Instead |
| --- | --- | --- |
| `Aeron::new` | The driver, up to the driver timeout | Call `Aeron::check_driver` first. One gap stays, see below |
| `async_connect` | One answer of the driver. That takes some 30 ms, and up to the driver timeout if the driver is frozen | If the Archive is on your host, set the response channel `aeron:ipc?control-mode=response` |
| `build` of a persistent subscription | Four answers of the driver | Add the four counters with `async_add_counter`, and pass them to the builder |
| A request, such as `extend_recording` | The Archive, up to the message timeout | `archive.proxy()` sends the same request and returns. `set_message_retry_attempts(1)` makes it try once. By default it pauses and tries again when the Archive is behind |

On our Mac, every other step then took less than 0.1 ms, also with a dead or frozen driver. These two take longer, and
come only while nothing can be sent:

- `Aeron::check_driver` maps a file, in 0.1 to 5 ms.
- Creating the client took under 1 ms, and 7 to 40 ms right after the driver had started. **If the driver removes its files
  between the look and this call, that one pass takes the whole driver timeout.** The gap is very short, and only a
  driver that restarts at that moment can hit it. No test covers it.

`archive.do_work()` takes a lock, so the example calls it ten times a second while it sends, not on each pass. So you
see a late error of the Archive some 0.1 seconds after it arrives, or later if your loop is slow.

Closing a client that is still open waits for its thread, up to 20 ms. The example closes one only after it has died, in 0.1 ms.

A request through `archive.proxy()` returns only whether it was sent:

- **Success:** `poll_for_recording` finds the recording.
- **Refusal:** `archive.do_work()` returns the error, also one that comes late.
- **Silence:** neither comes before your deadline. The request may have worked, so look at the recordings before you ask
  again.

Make no other call on that connection while a listing runs, because it would take the answers.

```rust,ignore
{{#include ../ergo-aeron/examples/failure_recovery/writer.rs:requests}}
```

If your loop may wait, the blocking calls are shorter. If the Archive has died, each can take the whole message timeout.

### The writer

These are the steps to a running recording. The rules for the messages are in [resume without losing
messages](client-guide.md#resume-without-losing-messages):

```rust,ignore
{{#include ../ergo-aeron/examples/failure_recovery/writer.rs:writer}}
```

What a refused `offer` means:

```rust,ignore
{{#include ../ergo-aeron/examples/failure_recovery/writer.rs:after_offer}}
```

### The reader

```rust,ignore
{{#include ../ergo-aeron/examples/failure_recovery/reader.rs:reader}}
```
