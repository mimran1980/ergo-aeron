# Media driver

> The code samples come from tested source files. GitHub shows them as include lines, so read this page in the [book](https://mimran1980.github.io/ergo-aeron/docs/media-driver.html).

The media driver moves messages between Aeron clients: through shared memory on one host, and over UDP between
hosts. Every host that runs a client needs one. **When the driver stops, all its clients close.** After a crash
they notice about 10 seconds later, by default.

| You need | Use |
| --- | --- |
| A driver for production | [`aeronmd`](#the-aeronmd-and-media_driver-programs), a program of its own |
| The same, with your own Rust code inside the driver | [`media_driver`](#add-rust-extensions-to-the-program) |
| A driver inside your program | [An embedded driver](#embed-the-driver) |
| A driver for a test | `testing::EmbeddedDriver::launch()` |
| To see what a driver is doing | [`aeron-stat`](#read-driver-statistics), or [Debug and monitor](debug-and-monitor.md) |

## The aeronmd and media_driver programs

```sh
cargo install ergo-aeron-driver
aeronmd
```

This installs three programs: `aeronmd`, `media_driver` and `aeron-stat`. `aeronmd` is Aeron's own C driver.
`media_driver` is the same driver started from Rust. It takes the same arguments and first prints its settings, and
on Linux the CPUs and memory of the host. There are two other ways to install them:

```sh
cargo binstall ergo-aeron-driver                                       # download, do not compile
ERGO_AERON_SYS_C_MARCH=native cargo install --force ergo-aeron-driver  # compile Aeron's C code for this CPU
```

The last one is for Linux and macOS, and needs the tools for a [source build](../BUILD.md#building-from-source). To
compile for another host, name
its CPU, such as `x86-64-v3`.

- `-Dname=value` sets a property, such as `-Daeron.dir=/dev/shm/orders`. Each property also has an environment
  variable, here `AERON_DIR`. Give it [a directory that holds nothing else](#the-driver-directory). A property wins
  over the variable. Aeron's wiki [lists the
  properties](https://github.com/aeron-io/aeron/wiki/Configuration-Options) and what each one does. Do not end the
  value with a backslash, as in `-Daeron.dir=C:\aeron\`: Aeron then ignores the option.
- `aeronmd aeron.properties` reads properties from a file. The file wins over `-D`. Aeron ignores a file that does not
  exist. On Windows it reads the file in the code page of the computer, not in UTF-8, so keep the paths in it to ASCII
  or set them with `AERON_DIR`.
- To stop the driver, send SIGTERM or SIGINT, as Kubernetes and systemd do. On Windows, press Ctrl+C. A client can stop it too, if you start it with
  `-Daeron.driver.termination.validator=allow`.

Each row is one way in which the driver ends. The cells are the exit status that each program then returns:

| Exit status after | `aeronmd` | `media_driver` |
| --- | --- | --- |
| A client's request | 0 | 0 |
| SIGTERM or SIGINT, or Ctrl+C | 15 or 2 | 0 |
| SIGHUP | Killed by the signal | 0 |
| A failed start | 1 | 1 |

### Add Rust extensions to the program

Copy [media_driver.rs](https://github.com/mimran1980/ergo-aeron/blob/main/ergo-aeron-driver/src/bin/media_driver.rs)
and fill in these two functions, which run before the driver is created. See [driver extensions](driver-extensions.md).

```rust,ignore
{{#include ../ergo-aeron-driver/src/bin/media_driver.rs:install_extensions}}
```

## The driver directory

The driver and its clients share files in one directory. By default it is `/dev/shm/aeron-<user name>` on Linux, which
is shared memory. It is `aeron-<user name>` in `$TMPDIR` on macOS and in `%TEMP%` on Windows.

- **Both sides must use the same directory.** If the client runs as another user or in another container, set
  `AERON_DIR` for both. A client that looks in the wrong place fails after 10 seconds with `CnC file not created:
  <directory>/cnc.dat`.
- **Run both as the same user**, in containers with the same user ID. A client must be able to write to the driver's
  files, and by default only the driver's own user can. Any other user gets the same `CnC file not created`. If you need
  two users, start the driver with `umask 002` and add the client's user to the driver's group.
- **Give each driver a directory of its own**, and always the same one. Keep nothing else in it. **Each start of the
  driver deletes the directory with everything in it**, unless another driver is running there.
- A driver leaves its files behind when it stops, about 47 MB with default settings. With a new name for each run,
  every run leaves 47 MB.
- After a crash, `aeronmd` refuses the directory for about 10 seconds, by default, with `Active media driver
  detected`. Let your supervisor keep restarting it. Then [the clients connect
  again](failure-recovery.md).
- When `/dev/shm` is full, a driver or client fails with `No space left on device`, or dies with SIGBUS (exit status
  135). Delete the directories of drivers that no longer run.
- A Docker container has 64 MB of `/dev/shm` by default, which is too small. Start it with
  `docker run --shm-size=512m`.
- If the old driver logged errors, the new one saves them beside the directory, as `<directory>-<time>-error.log`.
  Nothing deletes these files.

Two settings delete the directory in more cases:

- `aeron.dir.delete.on.start` does not check for a running driver. Use it only if no other driver can use the directory.
- `aeron.dir.delete.on.shutdown` deletes it after a clean stop. `media_driver` applies the setting after it creates
  the context. It deletes only a directory that its driver made. `aeronmd` also deletes it when it fails to start,
  even if another driver is running there, so with `aeronmd` the same warning applies.

In your own program, leave `AERON_DIR_DELETE_ON_SHUTDOWN` off and call `context.set_dir_delete_on_shutdown(true)?`
after creating the context. The constructor refuses the environment setting because C can delete the directory
before it returns an error. The setter limits deletion to a directory that your driver made.

## Embed the driver

Enable the `media-driver` feature. The [threading
mode](media_driver_configuration_and_backpressure_guide.md#choose-the-threads) gives the driver's four tasks their
threads. `Dedicated`, the default, starts one for each. `Shared`, as here, does everything on one:

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:embedded_driver}}
```

- `launch_embedded` returns once the driver runs, or with the reason why it does not. If another driver used the
  directory a moment ago, it first waits for up to 20 seconds.
- Connect clients with `Aeron::connect_dir(dir)`. Keep the returned driver until they have all closed, because dropping
  it stops the driver.
- `stop_and_join()` stops the driver and returns its error, if it had one. `wait()` lets it run until it fails or
  until another thread sets its `stop_flag()`. No signal handler is installed for you.
- Choose [threads and buffers](media_driver_configuration_and_backpressure_guide.md) on the context first.

In a test, let the client drop before the driver. With `let (driver, client) = embedded_client()?;` it does:

```rust,ignore
{{#include ../ergo-aeron/examples/basic_pub_sub.rs:embedded_client}}
```

### Run the driver on your own thread

`AeronDriver::new(&context)?` creates a driver. Then choose who runs its main loop:

- `start()` runs everything on threads of the driver's own. It returns a `RunningAeronDriver`.
- `start_manual()` leaves the main loop to you. It returns a `ManualAeronDriver`. The threading mode `Invoker`, which
  starts no thread at all, needs this one.

```rust,ignore
{{#include ../ergo-aeron/examples/standalone_driver.rs:standalone_driver}}
```

The main loop runs the conductor, and in `Shared` and `Invoker` mode everything else too. Call `do_work` all the
time, because clients close when the driver is silent for 10 seconds. Dropping either value stops the driver.

## Pin the driver's threads

On Linux, set the threading mode and the CPUs, then call `set_thread_affinity_on_start()?`, then create the driver:

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:pin_driver_threads}}
```

Each cell names the thread that the setter pins, in each threading mode:

| Setter | `Dedicated` | `SharedNetwork` | `Shared`, `Invoker` |
| --- | --- | --- | --- |
| `set_conductor_cpu_affinity` | Conductor | Conductor | The only thread |
| `set_sender_cpu_affinity` | Sender | Sender and receiver | Not used |
| `set_receiver_cpu_affinity` | Receiver | Not used | Not used |
| `set_native_resource_agent_cpu_affinity` | Native resource agent | Native resource agent | Not used |

- **A driver with a CPU that it may not use does not start.** `set_thread_affinity_on_start` returns the error, and
  `media_driver` exits. `aeronmd` only logs it and runs the thread unpinned.
- In a pod, call `set_thread_affinity_use_cpuset_offsets(true)`, or set `AERON_THREAD_AFFINITY_USE_CPUSET_OFFSETS=true`
  for `aeronmd`. 0 is then the first CPU that the container has. With this setting `aeronmd` does not start either if a
  number is too high for the container.
- Aeron can pin to CPUs 0 to 255. `set_thread_affinity_on_start` returns an error for a higher one. The environment
  variables turn a higher number into 255. For a cpuset with higher CPUs, see [Kubernetes](kubernetes.md#how-many-cpus).

## Idle strategies

Each driver thread waits in its own way when it has no work. Choose it for each role when you create the context.
It cannot change later. This one spins on the threads that carry UDP messages:

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:driver_idle_strategies}}
```

The threading mode decides which roles there are:

| Threading mode | Roles |
| --- | --- |
| `Dedicated` | `Conductor`, `Sender`, `Receiver`, `NativeResourceAgent` |
| `SharedNetwork` | `Conductor`, `SharedNetwork`, `NativeResourceAgent` |
| `Shared`, `Invoker` | `Shared` |

- `NativeIdleStrategy` lists [Aeron's strategies](client-guide.md#the-conductor-thread). You can also pass
  [your own](driver-extensions.md#idle-strategies).
- `NoOp` and `BusySpin` use a whole core for each role. Pin each of those threads to its own core.
- `context.busy_spins(role)` is true for `NoOp`, `BusySpin` and a strategy of yours that sets `BUSY_SPIN`. Check it to
  refuse a driver that would sleep.
- A role that you leave out follows its environment variable. Without one, it uses `NativeIdleStrategy::DEFAULT_BACKOFF`,
  or a 1 ms sleep for `NativeResourceAgent`.

For `aeronmd` and `media_driver`, set the variables: `AERON_CONDUCTOR_IDLE_STRATEGY`, `AERON_SENDER_IDLE_STRATEGY`,
`AERON_RECEIVER_IDLE_STRATEGY`, `AERON_SHAREDNETWORK_IDLE_STRATEGY`, `AERON_SHARED_IDLE_STRATEGY` and
`AERON_DRIVER_NATIVE_RESOURCE_AGENT_IDLE_STRATEGY`.

| Value | Same as | Settings, in the same variable with `_INIT_ARGS` added |
| --- | --- | --- |
| `noop` | `NoOp` | None |
| `spin` | `BusySpin` | None |
| `yield` | `Yielding` | None |
| `sleep-ns` | `Sleeping` | The period, such as `1ms`. Always set it: without it, Aeron sleeps for 1 ns |
| `backoff` | `Backoff` | Spins, yields, shortest and longest sleep, such as `10-20-1us-1ms` |

## Read driver statistics

`aeron-stat DIR` prints one snapshot of a running driver: its process ID, start time and heartbeat, then its
counters, errors and losses. Without `DIR` it reads `AERON_DIR`, or else Aeron's default
[directory](#the-driver-directory), the one that `aeronmd` uses. Add `--interval-ms 1000` to print one every second.

It only reads files, so it is safe beside a live driver and works on a read-only mount.
[Driver diagnostics](client-guide.md#driver-diagnostics) reads the same data from Rust. To see which reader holds a
publisher back, or what is in the messages, see [Debug and monitor](debug-and-monitor.md).

## Test packet loss

Enable the `test-loss` feature in your test dependencies. It needs a C compiler. Create one of these and call
`install` on it with the driver context, before you start the driver:

- `testing::DataInRangeLoss` drops the messages in a range of bytes of one term on one stream.
- `testing::SetupAtPositionLoss` drops the frames that announce a session at one position.

Loss starts at `enable` and stops at `disable`. To spare some receivers, pass text from their endpoint. Check
`frames_dropped` or `setups_dropped` at the end, to be sure that the test dropped something.

## UDP polling and send batches

Keep these defaults unless a measurement tells you otherwise. Set them before you create the driver.

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:udp_batches}}
```

What the driver does by default, and the setting that changes it:

| Setting | Default |
| --- | --- |
| `udp_channel_transport_poller_iteration_threshold` | Reads up to five sockets directly. With more, it first asks which are ready |
| `udp_channel_transport_poller_socket_poll_limit` | Up to four reads for each socket. Stops after a short batch |
| `network_publication_max_messages_per_send` | Up to four packets in a send batch |
| `sender_io_vector_capacity` | Up to four control packets in a receive batch. Never set it below the send batch, or the driver does not start |

## Custom UDP transports in C

To replace Aeron's socket code, implement the callbacks in `aeron_udp_channel_transport_bindings_t`.
[transport.c](../ergo-aeron-sys/links-test/transport.c) shows the header to include. Add `ergo-aeron-sys` with the
`media-driver` feature as a direct dependency, and `cc` as a build dependency. Cargo then gives your `build.rs` both
header paths:

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:transport_build}}
```

Prebuilt libraries come with the headers only. If your transport also compiles some of Aeron's own `.c` files,
[build from source](../BUILD.md#building-from-source). `DEP_AERON_ROOT` then holds them.

Pass the table to `NativeTransportBindings::from_callbacks(table, keepalive)`, which is `unsafe`. Read the
[rules for native transports](driver-extensions.md#native-transports) first.
