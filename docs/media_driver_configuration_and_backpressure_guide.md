# Threads, buffers and back pressure

> Read this page in the [book](https://mimran1980.github.io/ergo-aeron/docs/media_driver_configuration_and_backpressure_guide.html).

Set these options on the `AeronDriverContext` of a driver in your own program. For `aeronmd`, use the
[environment variable or property](media-driver.md#the-aeronmd-and-media_driver-programs) of the same name. Aeron's [best
practices](https://github.com/aeron-io/aeron/wiki/Best-Practices-Guide) say more about windows and socket buffers.

## Choose the threads

The driver has four tasks. The conductor manages streams, the sender and the receiver move UDP packets, and the
native resource agent resolves names and creates files. `set_threading_mode` gives them threads:

| `AeronThreadingMode` | Who does the work |
| --- | --- |
| `Dedicated` (default) | Each task has a thread. Best when the sender and receiver have cores of their own |
| `SharedNetwork` | The sender and receiver share one thread. The other two have their own |
| `Shared` | One thread does everything. Good for tests and for hosts with few cores |
| `Invoker` | No thread. You run the driver's loop [on your own thread](media-driver.md#run-the-driver-on-your-own-thread) |

IPC messages do not pass through any of these threads. Publisher and subscriber share the log directly.

## Choose the buffers

Each [session](client.md) has a log in shared memory. A log has three equal parts, called terms. A longer term lets a publisher
go further ahead of a slow reader, and uses more memory.

| Setting | For | Default term | Memory for each log |
| --- | --- | --- | --- |
| `set_term_buffer_length` | UDP | 16 MiB | 48 MiB |
| `set_ipc_term_buffer_length` | IPC | 64 MiB | 192 MiB |

- To change one stream only, put `term-length=4m` in its channel. The length is a power of two from 64 KiB to 1 GiB.
- By default, a page of the log uses memory only once it has been used. The driver still refuses a stream when the disk or
  shared memory has no room for the whole log.
- A log has 4 KiB more for its own data, rounded up to the [page size](hugepages.md).

### Touch the memory before you need it

The first use of each page of a log costs a page fault, so the first messages on a new stream take longer. To pay
that cost at the start instead:

- On the driver, call `set_term_buffer_sparse_file(false)`, or set `AERON_TERM_BUFFER_SPARSE_FILE=false`.
- On each client, call `set_pre_touch_mapped_memory(true)`, or set `AERON_CLIENT_PRE_TOUCH_MAPPED_MEMORY=true`.

**All the memory is then used at once.** Adding an IPC stream took 83 ms and 192 MiB with the default terms, and
5 ms and 12 MiB with `term-length=4m`. Without pre-touch it took 1 ms (x86-64, AWS `c6i.4xlarge`).

## Back pressure

`offer` returns `BackPressured` when the publisher is too far ahead of its readers. The limit is half a term, or
less if you set a smaller window.

- **IPC.** The slowest subscriber sets the limit. One that stops polling stops the publisher too.
- **UDP.** The windows that the receivers report set the limit, and so does a local reader of the log, such as an Archive.
  The default window is small for a busy stream, so [raise it](tuning_x86_64_linux.md#udp).

[Retry until your deadline](client.md#send). If back pressure stays, find the slow reader with
[`aeron-stat`](media-driver.md#read-driver-statistics): compare the publisher's position with each subscriber's.
[`ergo-aeron-tools streams`](debug-and-monitor.md#find-the-reader-that-holds-a-publisher-back) names it for you. A
longer term helps with short pauses, not with a reader that is always slower.

To let Aeron drop a slow subscriber instead, add `tether=false` to that subscriber's channel. It then loses messages. The
driver drops it only after 10 to 12 seconds, and the back pressure stays until then. You can [shorten that time, and keep
the subscriber out](failure-recovery.md#a-subscriber-that-never-reads-again).
