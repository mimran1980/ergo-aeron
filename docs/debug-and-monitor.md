# Debug and monitor

When messages do not arrive, ask the media driver. It counts everything that it does, in files that other programs can
read. [ergo-aeron-tools](https://crates.io/crates/ergo-aeron-tools) reads them and answers most questions with one command.

```sh
cargo install --locked ergo-aeron-tools
```

- It needs Rust 1.99 or later, on Apple silicon or Linux. There are also
  [programs to download](https://mimran1980.github.io/ergon/ergo-aeron-tools/overview.html#install).
- It does not run on Windows, because its source uses Unix file calls. Use [`aeron-stat`](#with-nothing-to-install) there.
- Run it on the driver's host, or in its container, as a user that can read the driver's files.
- It looks in `AERON_DIR`, or else in Aeron's default [directory](media-driver.md#the-driver-directory). For another one,
  add `--aeron-dir DIR`.

## Which command answers which question

| Question | Command |
| --- | --- |
| [Is the driver alive?](#is-the-driver-alive) | `ergo-aeron-tools health` |
| [Which streams exist, and who reads them?](#find-the-reader-that-holds-a-publisher-back) | `ergo-aeron-tools streams` |
| [Is a publisher held back, and by whom?](#find-the-reader-that-holds-a-publisher-back) | `ergo-aeron-tools streams` |
| [Does the network lose data?](#losses-and-errors) | `ergo-aeron-tools loss` |
| [What went wrong in the driver?](#losses-and-errors) | `ergo-aeron-tools errors` |
| [What is in the messages?](#read-the-messages) | `ergo-aeron-tools messages --stream 1001 --schema orders.xml` |
| [Does the Archive keep up?](#look-at-an-archive) | `ergo-aeron-tools recording-lag` |
| [What does the Archive hold?](#look-at-an-archive) | `ergo-aeron-tools --archive-dir DIR archive-dir` |
| What does this counter mean? | `ergo-aeron-tools counters --stream 1002 --explain` |
| What do I attach to a bug report? | `ergo-aeron-tools snapshot > driver.json` |

Each command prints a table on a terminal and JSON in a pipe. `--format table` or `--format json` chooses.
`snapshot` always prints JSON.

The output on this page comes from a driver with three clients, `gateway`, `strategy` and `logger`. The names come from
`context.set_client_name(c"gateway")?`, which you call before you create the client. Name yours, because otherwise you
see only numbers.

## Is the driver alive?

```text
$ ergo-aeron-tools health
WARN
  Errors: version=1.54.4 commit=+guilty: 1
  Conductor max cycle time doing its work in ns: SHARED: 4561835 ns
  Sender max cycle time doing its work in ns: SHARED: 4531378 ns
  Receiver max cycle time doing its work in ns: SHARED: 4556871 ns
  IPC stream 1002 session -1606826754: publisher at its limit, slowest subscriber 33792 bytes behind
```

The verdicts of `health`, and the exit status that a script can check:

| Verdict | Exit status | What it means |
| --- | --- | --- |
| `OK` | 0 | Nothing to report |
| `WARN` | 0 | The driver runs. Read the reasons |
| `ALARM` | 1 | The driver has gone or has shown no sign of life for its timeout, 10 seconds by default. Or a counter that should stand still, such as errors, rose just now |
| None | 2 | There is nothing to read: the wrong directory, no permission, or a driver that deleted its directory when it stopped |

After a crash, the driver still looks alive for up to 10 seconds, by default. [When something fails](failure-recovery.md)
says what your program does then.

## Find the reader that holds a publisher back

`offer` returns `BackPressured` when a reader is too far behind. For IPC, `streams` names that reader. This leaves out some
columns:

```text
$ ergo-aeron-tools streams
stream  pub pos  pub limit  subscribers (id@pos)  slowest  behind  headroom %  writer     readers
  1001    69376      99360  4@69376                     4       0       100.0  1 gateway  2 strategy
  1002    33792      32768  6@0 7@33792                 6   33792         0.0  1 gateway  3 logger, 2 strategy
  1003    55552      88320  9@55488                     9      64       100.0  1 gateway  2 strategy
```

- **`headroom %` is 0 on stream 1002,** so its publisher is held back. It has reached `pub limit`.
- **`slowest` is subscriber 6,** which is still at position 0. The readers are in the same order as the subscribers, so 6
  is `logger`. It never polls.
- **For UDP, the slow reader can be on another host.** If `snd pos` has reached `snd limit` on the publisher's host, a
  receiver holds it back. Run `streams` on the receivers' hosts, and look at `behind` there.
- **A stream that is not in the list** has no publisher and receives nothing here, unless the tool also printed
  `partial data`. Compare the channel and the stream ID on both sides.

What to do about a slow reader is in [Back pressure](media_driver_configuration_and_backpressure_guide.md#back-pressure).

## Losses and errors

`loss` has one row for each UDP stream that lost data on its way to this driver. Look here on the receiver's host. No row
means that no loss is recorded. This leaves out some columns:

```text
$ ergo-aeron-tools loss
gaps  bytes lost  first (UTC)              last (UTC)               stream  channel
   1         640  2026-12-24 09:19:45.571  2026-12-24 09:19:45.571    1003  aeron:udp?endpoint=127.0.0.1:40461|term-length=64k
```

By default Aeron sends lost data again, so a loss costs time, not messages. It can do so only while the data is less than
about half a [term](media_driver_configuration_and_backpressure_guide.md#choose-the-buffers) behind the sender. Larger
[socket buffers](tuning_x86_64_linux.md#udp) often help.

`errors` has one row for each different error, with how often and when it happened. For example, a channel with a host name
that does not exist gives `unknown host`.

## Read the messages

With the [SBE](sbe.md) schema, you see the fields:

```text
$ ergo-aeron-tools messages --stream 1001 --schema orders.xml --format compact
Exact NewOrder { orderId: 832, quantity: 5, symbol: "BTCUSDT" }
Exact NewOrder { orderId: 833, quantity: 5, symbol: "1000PEPEUSDT" }
```

- It prints what the log still holds, and ends. Add `--follow` to go on.
- If the stream has several publishers, the tool lists their session IDs. Choose one with `--session=ID`.
- It is not a subscriber, so nobody waits for it. The driver clears a log behind its readers, so you can miss messages. For
  all of them, [record the stream](archive.md).
- Without `--schema`, it shows the bytes. [Live messages](https://mimran1980.github.io/ergon/ergo-aeron-tools/messages.html)
  has the rest, such as how to show a price or a time.

`sbe-inspect` decodes bytes that you have in a file or a pipe. `cargo install --locked ergo-sbe-inspect` installs it:

```sh
ergo-aeron-tools messages --stream 1001 --format raw | sbe-inspect orders.xml --input bin --format compact
```

## Look at an Archive

`recording-lag` compares each running recording with its stream. If `lag` grows, the Archive is behind. For a
stream from another host, lost data can be the cause too. Look at `loss` and `health` before you blame the disk:

```text
$ ergo-aeron-tools recording-lag
             archive             recording       stream      session      counter              recorded            source pos  lag
                   3                     0         1001   1672058575           95                 37120                 37120  0
```

`ergo-aeron-tools --archive-dir DIR archive-dir` lists every recording, also the ones that have stopped. It reads the files
in the Archive's own directory, and works while the Archive runs and after it stopped. If you cannot reach the directory,
ask the Archive itself. This makes the tool a client of it:

```sh
ergo-aeron-tools --control 'aeron:udp?endpoint=localhost:8010' recordings
```

## The terminal view

Without a command, `ergo-aeron-tools` opens a view of all this that updates itself every second. In
[a checkout](../BUILD.md#working-on-this-repository) of this repository, these do the same with `--safe`:

```sh
just monitor                # the driver in AERON_DIR, or in Aeron's default directory
just monitor target/aeron   # the driver in this directory
```

If the tool is missing, `just monitor` says so and installs nothing. `just install-monitor` then installs it.

```text
ergo-aeron-tools  [SAFE] (? why)  [READ ONLY]  PASSIVE: files only, no Aeron client  dir=/dev/shm/aeron-me  driver pid 38705
▲ WARN  Errors: version=1.54.4 commit=+guilty: 1  (+4 more: `ergo-aeron-tools health`)
 Counters   Streams   Errors   Loss   Driver   Messages
w messages  Enter detail  q quit  ? keys  / filter  s sort  Space pause  o history
  stream   pub pos  pub limi subscribers slowest  behind   headroom writer    readers
▸ 1001     86976    116000   4@86976     4        0        100.0    1 gateway 2 strategy
■ 1002     33792    32768    6@0 7@33792 6        33792    0.0      1 gateway 3 logger, 2 strategy
▸ 1003     69568    102336   9@69504     9        64       100.0    1 gateway 2 strategy
```

The keys of the view:

| Key | What it does |
| --- | --- |
| `Tab` | Goes to the next tab |
| `Enter` | Shows the details of a row, such as each client of a stream and the last message |
| `w` | Shows the messages of the selected stream |
| `m` | Counts from now, in the column `since mark`. Use it before you repeat a problem |
| `?` | Lists all keys |
| `q` | Closes what is open, then quits |

## What is safe on a live system

The top line of the view always says which of these the tool is:

| Mode | What it does to the live system | When |
| --- | --- | --- |
| `PASSIVE` | Nothing. It reads files, and is neither a client nor a subscriber | Always, unless you ask for more |
| `CLIENT` | Adds a client to the driver and a session to the Archive | `--control`, or `c` in the view |
| `EMBEDDED` | Starts a driver of its own that receives a stream. The publisher waits for it if it is the only receiver, or if the publisher waits for every receiver (`fc=min`) | `--embedded` |

- **`--safe` refuses everything but `PASSIVE`,** and also the one command that writes, `driver terminate`. Set
  `ERGO_AERON_SAFE=1` in production, so that nobody forgets it.
- **`messages` shows production data.** So does the detail of a stream. Be careful where you paste it.
- **The tool remembers** directories, streams and schema paths in `~/.local/state/ergo-aeron`, or below
  `XDG_STATE_HOME` if you set it. `--no-history` turns that off.
- In a pod with CPUs of its own, run it on the shared CPUs, not on the driver's.
  [In Kubernetes](https://mimran1980.github.io/ergon/ergo-aeron-tools/kubernetes.html) has the ways to reach a driver there.

[Attached or embedded](https://mimran1980.github.io/ergon/ergo-aeron-tools/modes.html) has every detail.

## With nothing to install

[`aeron-stat`](media-driver.md#read-driver-statistics) comes with `aeronmd`, and runs on Windows too. It prints the
counters, errors and losses, and leaves it to you to compare the positions. It also only reads.

To read the same numbers from your own program, use the [driver diagnostics](client-guide.md#driver-diagnostics).
