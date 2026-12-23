# When something fails

> The code samples come from tested source files. GitHub shows them as include lines, so read this page in the [book](https://mimran1980.github.io/ergo-aeron/docs/failure-recovery.html).

Nothing repairs an Aeron handle. After a failure you drop it, and make a new one. This page says how much to drop, and what
to keep. The [`failure_recovery` example](https://github.com/mimran1980/ergo-aeron/tree/main/ergo-aeron/examples/failure_recovery)
does all of it in one loop, and no step of it waits for an answer.

**What the tests cover.** They kill, freeze and stop a real media driver and a real Archive, Aeron's Java ones, on one host.
The streams use IPC, and the timeouts are 2 seconds. A stream or an Archive on another host is not tested: a lost network
shows as a partner that has gone, but the times can differ. A power loss is not tested either.

## What is gone, and what do I make again?

**Look from the top down.** The first thing that has gone goes with everything made from it:

```text
client                                    gone when its media driver has gone
 |-- Archive connection                   gone when the Archive has gone
 |    `-- publication and its recording   gone when either of the two has ended
 `-- persistent subscription              gone when it fails, or loses the live stream
```

**For up to 10 seconds, nobody can tell.** A slow subscriber, a dead Archive and a dead driver look the same: `offer`
returns `BackPressured`. Try later, and one of the rows below appears. The early sign is a `position()` that stands
still although you have messages to send.

Whatever fails, keep the messages that are not recorded yet, the reader's stored position, and the recording ID. The times
are Aeron's defaults.

### The client

Look with `client.check_open()` on each pass. A poll does not tell you: on a dead client it returns 0 for ever.

| You see | Make again | Keep | It means | You see it after |
| --- | --- | --- | --- | --- |
| `ClientErrorDriverTimeout` | The client and everything made from it | – | The driver was killed, or frozen for too long | 10 seconds |
| The same, with `MediaDriver has been shutdown` | The same | – | The driver stopped cleanly | 0.5 seconds |
| `ClientErrorConductorServiceTimeout` or `ClientErrorClientTimeout` | The same | – | **The driver is fine.** Your own process was frozen for more than 10 seconds, for example with its virtual machine | At once when it goes on |
| Nothing, after only your loop stood still | Nothing | All | The client has a thread of its own. In [invoker mode](thread-safety.md#client-agent-invoker) it has none, and closes | – |
| `Aeron::is_driver_active` returns `false` | Nothing. Look again before you create a client | – | No driver runs yet | – |

**A dead driver or your own pause?** The log tells you. `MediaDriver keepalive: age=10124ms` is a silent driver, so look
there. `service interval exceeded` and `client timeout from driver` are pauses of your own process. Look for a frozen
container, a debugger, or a machine without a free CPU. If the whole machine stood still, you can see either.

When the driver goes, or is frozen for that long, an Archive on the same host ends too. Something must start both again,
such as systemd or Kubernetes. After a crash, a new one refuses to start for about 10 seconds.

### Recording

Look with `archive.check_open()` on each pass. It never waits, and takes no answers off the connection.

| You see | Make again | Keep | It means | You see it after |
| --- | --- | --- | --- | --- |
| `archive.check_open()` fails, and goes on failing | The Archive connection, the publication and the recording | The client | The Archive has gone. `do_work()` returns `NotConnected`, and later `IllegalState` | 10 seconds over IPC, 12 over UDP. After a clean stop, 1 second |
| `check()` returns `Stopped`, and `archive.check_open()` works | The publication. [Extend the recording](archive-guide.md#after-a-crash-of-the-archive-or-its-driver) with it | The client, the Archive connection | Only this recording has stopped. Or the Archive has gone, and the row above follows up to 2 seconds later | At once |
| `poll` of `async_connect` fails with a timeout | The Archive connection | The client | No Archive runs yet, or it has another stream ID | Your message timeout |
| `do_work()` returns an error of the Archive, such as `MaxRecordings` | The publication, a moment later | The client, the Archive connection | The Archive refuses to record | At once |
| No answer to a request before your deadline | The publication, and ask again. First look at the recordings, because the request may have worked | The client, the Archive connection | The Archive is slow, or dead | Your deadline |

### Sending

| You see | Make again | Keep | It means | You see it after |
| --- | --- | --- | --- | --- |
| `offer` returns `NotConnected` | Nothing | All | Nobody listens now | At once |
| `offer` returns `BackPressured` or `AdminAction` | Nothing | All | A subscriber is slow, or the start of something worse | At once |
| `offer` returns `Closed` | See [the client](#the-client) | – | The client has gone, and closed the publication | – |
| Adding the publication fails with `clashing sessionId` | The publication, a moment later | The client, the Archive connection | The driver still has the old one. This ends by itself | Some seconds after a crash |
| `offer` returns `MessageTooLong` | Nothing. Stop | – | It never fits. Split the message | At once |
| `offer` returns `MaxPositionExceeded` | Nothing. Stop | – | The stream is used up. With the shortest term, 64 KiB, that takes 128 TiB | At once |

After `MaxPositionExceeded`, go on by hand: let the readers finish the old recording, then start the publisher and the
readers with a new stream ID. A longer term makes a longer stream.

### Reading

| You see | Make again | Keep | It means | You see it after |
| --- | --- | --- | --- | --- |
| A plain subscription receives nothing | Nothing. A new publisher joins by itself | All | The publisher has gone | – |
| `on_live_left` runs | The persistent subscription, at your stored position | The client | The publisher has gone, or has made a new publication | At once if it closed. 10 seconds if it was killed |
| `has_failed()` is true | The same | The client | See `get_failure_reason_owned()` | At once |
| A persistent subscription receives nothing | Nothing. It connects to the Archive again by itself | All | The Archive or the publisher is away | – |
| A sequence number is missing | Nothing. Stop | – | The message is lost | At once |

### When to stop

**No answer means try again. A refusal means stop, unless it can end by itself.** You cannot always see which: a clashing
session ID ends by itself, a wrong channel does not, and both have the same error code. So try again after each, with a
pause and a limit.

- Only work ends a row of failures: a message that arrived, or a recording that grew. A service can connect and fail again
  for ever.
- When the limit is over, return the error from `main`. The process ends with exit code 1, and systemd or Kubernetes starts
  it again. That is the next bigger restart.
- Do not end the process inside a callback. It would skip everything that your program does at its end.

## The example

One loop calls `service.poll`, and goes on with its other work:

```rust,ignore
{{#include ../ergo-aeron/examples/failure_recovery/main.rs:run}}
```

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

**For a second stream, add its ID:** `Service::new(settings, &[5001, 5002])`. Each stream has its own levels below the client,
so a failure of one does not touch the others. For something else that stands on the client, such as a plain
subscription, add a field to `StreamLevels` and one line to the loop that polls them. Make a level only for what must
survive the failure of its neighbour. If nothing must, one level for everything is simpler.

### No step waits

Four calls wait although they do not look like it. The example avoids each:

| Call | Waits for | Instead |
| --- | --- | --- |
| `Aeron::new` | The driver, up to the driver timeout | Call `Aeron::is_driver_active` first |
| `async_connect` | One answer of the driver. That takes some 30 ms, and up to the driver timeout if the driver is frozen | If the Archive is on your host, set the response channel `aeron:ipc?control-mode=response` |
| `build` of a persistent subscription | Four answers of the driver | Add the four counters with `async_add_counter`, and pass them to the builder |
| A request, such as `extend_recording` | The Archive, up to the message timeout | `archive.proxy()` sends the same request and returns |

Then every step takes less than 0.1 ms, also when the driver is dead or frozen, except two. Both come only while nothing can
be sent:

- `Aeron::is_driver_active` maps a file, in 0.1 to 5 ms.
- Creating the client takes under 1 ms. Right after the driver has started, it took 7 to 40 ms on our Mac.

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
