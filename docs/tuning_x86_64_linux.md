# Tuning on Linux

> The code samples come from tested source files. GitHub shows them as include lines, so read this page in the [book](https://mimran1980.github.io/ergo-aeron/docs/tuning_x86_64_linux.html).

Do the [baseline](#baseline) first. Then change one setting at a time, and measure latency under load and after quiet
periods.

## Baseline

Give each busy thread its own CPU core, and keep all other work off those cores. With the driver's default threads,
the busy ones are `sender` and `receiver`, which move UDP packets. `conductor` manages streams and `aeron-md-nra`
manages files and names. Each client adds a conductor thread called `aeron-client`.

Find separate cores with `lscpu -e`. In this example, CPU 0 runs the background threads, CPU 2 runs your polling
loop, and CPUs 4 and 6 run the sender and the receiver. For `aeronmd` or `media_driver`:

```bash
export AERON_TERM_BUFFER_SPARSE_FILE=false
export AERON_CONDUCTOR_CPU_AFFINITY=0 AERON_DRIVER_NATIVE_RESOURCE_AGENT_CPU_AFFINITY=0
export AERON_SENDER_IDLE_STRATEGY=noop AERON_RECEIVER_IDLE_STRATEGY=noop
export AERON_SENDER_CPU_AFFINITY=4 AERON_RECEIVER_CPU_AFFINITY=6
```

- `noop` keeps a thread spinning. If you use only `aeron:ipc`, leave the sender and receiver as they are: no
  message passes through them.
- `AERON_TERM_BUFFER_SPARSE_FILE=false`, with `AERON_CLIENT_PRE_TOUCH_MAPPED_MEMORY=true` on each client, moves page
  faults to the start. [It has a
  cost](media_driver_configuration_and_backpressure_guide.md#touch-the-memory-before-you-need-it).
- For an embedded driver, [pin the threads in Rust](media-driver.md#pin-the-drivers-threads).
- `media_driver` does not start if a thread may not run on its CPU. `aeronmd` starts, logs the error and runs that thread
  unpinned. With `AERON_THREAD_AFFINITY_USE_CPUSET_OFFSETS=true` it does not start either if a number is too high for the
  container. Check with `taskset -pc "$tid"` for each thread ID.
- Use CPUs 0 to 255. Aeron reads a higher number in these variables as 255.

### Pin your own threads

Those settings pin only the driver. Aeron does not pin your threads, so do it yourself, here with the `core_affinity`
crate:

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:pin_threads}}
```

- Pin the starting thread to the background CPU **before** you create the client. The client's conductor thread
  [inherits that](https://man7.org/linux/man-pages/man3/pthread_create.3.html).
- The polling thread runs the [loop that never sleeps](client.md#a-loop-for-a-dedicated-core) until `running` turns false.
- On a host with hyper-threading, two CPUs can be halves of one core. Choose two that `lscpu -e` shows on different cores.
- A Mac with an Apple chip cannot pin threads, and this example ends with an error there.

Then try [hugepages](hugepages.md) and [cross-language LTO](cross-language-lto.md), each on its own.

## Isolate the busy CPUs

Pinning keeps your thread on its CPU. Isolation keeps other work off that CPU. On a host with CPUs 0 to 7, these kernel
options leave CPU 0 to everything else:

```text
isolcpus=nohz,domain,managed_irq,1-7 nohz_full=1-7 rcu_nocbs=1-7 irqaffinity=0
```

| Part | What it does for CPUs 1 to 7 |
| --- | --- |
| `domain` in `isolcpus` | The scheduler puts no thread there. Only threads that you pin run there |
| `managed_irq` in `isolcpus` | Keeps away, where it can, the device interrupts that only the kernel can place |
| `nohz_full` | Stops the timer tick while a single thread runs. `nohz` in `isolcpus` asks for the same |
| `rcu_nocbs` | Moves clean-up work of the kernel (RCU callbacks) to other CPUs. `nohz_full` includes it |
| `irqaffinity=0` | Sends the other interrupts to CPU 0, unless a program moves them |

1. On Debian and Ubuntu, add the line to `GRUB_CMDLINE_LINUX` in `/etc/default/grub`. Run `sudo update-grub` and restart.
2. Check it: `cat /sys/devices/system/cpu/isolated /sys/devices/system/cpu/nohz_full` prints `1-7` twice.
3. Pin every busy thread, because no thread moves to these CPUs by itself.

`/proc/interrupts` shows which CPUs still get interrupts.

In our tests (October 2026, rusteron with Aeron 1.52.2, Azure `D8s_v6`), isolation cut the p99.99 of IPC round trips to
less than half. It did not change their median, and alone it did not help UDP. The kernel's [CPU isolation
guide](https://docs.kernel.org/admin-guide/cpu-isolation.html) prefers cpusets to `isolcpus`, because you can change
them without a restart.

### Settings that did not help

In our tests, these gained little or nothing on top of isolation:

- **More kernel options:** `nosmt`, `idle=poll`, `nowatchdog`, `skew_tick=1` and `audit=0` together changed nothing for IPC
  and gave UDP a slightly shorter median. `nosmt` takes away half of the CPUs.
- **`mitigations=off`:** the same, and it turns off the kernel's protection against attacks through the CPU.
- **Larger socket buffers and windows:** they give more [throughput](#udp), not shorter round trips.
- **`busy_read` together with the network card's interrupts on the receiver's CPU:** each alone did as much.
- **`AERON_RCV_STATUS_MESSAGE_TIMEOUT=1ms`:** it did not bring back the throughput that packet loss takes.

These have nothing to act on:

- **`net.core.busy_poll`:** it is for programs that wait in `poll`. A driver with up to five sockets on a thread reads
  them directly.
- **GRO and LRO:** Linux joins UDP packets only for a program that [asks for
  it](https://man7.org/linux/man-pages/man7/udp.7.html), and Aeron does not ask.
- **`intel_idle.max_cstate` and `processor.max_cstate`** on a virtual machine that cannot choose its sleep states.
  `/sys/devices/system/cpu/cpuidle/current_driver` then says `none`.
- **`tsc=reliable`** when `/sys/devices/system/clocksource/clocksource0/current_clocksource` already says `tsc`.
- **`mlockall`** on a host without swap, once the memory is touched.

Do not give a busy-spinning thread the real-time policy `SCHED_FIFO`. It never sleeps, so it can keep [all other
threads](https://man7.org/linux/man-pages/man7/sched.7.html) off its CPU, the kernel's own included.

## Packet loss

Over UDP, one lost packet holds up every later message of its session until it has been sent again. If nothing
follows it, the receiver learns about it only from a heartbeat, which the sender sends after 100 ms without traffic.

**Remove packet loss before you tune anything else.** We dropped packets on purpose between two close hosts (October
2026, rusteron with Aeron 1.52.2, Azure `D8ds_v6`). Losing 1 packet in 1,000 cost a third of the throughput, and 1 in 100
cost nine tenths. A lost request or reply took 100 ms longer, the time until the heartbeat.

**On a long route, let both sides wait for the repair.** By default the receiver asks for a lost packet again about every
millisecond, and the sender sends it again every 10 ms. On a route of 53 ms, each lost packet caused about 50 requests and
6 repeats. For a round trip of 50 ms:

- On the receiver, add `nak-delay=600us` to the subscription's channel. It asks after 0.6 ms, and then every 60 ms: 100
  times the delay, unless you change `AERON_NAK_UNICAST_RETRY_DELAY_RATIO`. The default delay is 1 µs.
- On the sender's driver, set `AERON_RETRANSMIT_UNICAST_LINGER=55ms`. For that long after a repeat, it ignores new
  requests for the same packet, on every stream of that driver.

Keep both a little above your round-trip time, and the receiver's the longer of the two. If the repeat is lost too, the
stream waits that much longer.

[`aeron-stat`](media-driver.md#read-driver-statistics) shows requests for lost packets (NAKs) in its counters, and a
loss report. For packets that the host dropped, put your network interface in place of `eth0`:

```bash
nic=eth0
nstat -az UdpRcvbufErrors UdpInErrors
ethtool -S "$nic"
```

To find stalls inside the driver, lower `AERON_DRIVER_CONDUCTOR_CYCLE_THRESHOLD`, `AERON_DRIVER_SENDER_CYCLE_THRESHOLD`
and `AERON_DRIVER_RECEIVER_CYCLE_THRESHOLD` from 100 ms to `1ms`. Then watch the "work cycle exceeded threshold"
counters. They also count idle waits.

## UDP

**Keep a message in one packet** if you can. It then has at most `publication.max_payload_length()?` bytes. If
every hop of the route allows packets of 9,000 bytes, `AERON_MTU_LENGTH=8192` makes room for longer messages.

**Raise the receive window**, even between two close hosts. The window is how much data a sender may send ahead of the
receiver. The default, 128 KiB, limits a stream of small messages. The receiving driver's conductor opens the window
again, and by default that thread sleeps for up to 1 ms when it has nothing to do. One window each millisecond is
2 million messages of 32 bytes a second, because each takes 64 bytes with its header.

We measured 1.9 million, and 6.7 times as many with 2 MiB (October 2026, rusteron with Aeron 1.52.2, two Azure
`D8s_v6`). A larger window does not make the round trip of a single message shorter. To use 2 MiB:

1. On both hosts, let programs ask for larger socket buffers. The file keeps the setting after a restart:

   ```bash
   printf 'net.core.%s_max = 16777216\n' rmem wmem | sudo tee /etc/sysctl.d/90-aeron.conf
   sudo sysctl --system
   sysctl net.core.rmem_max net.core.wmem_max
   ```

2. On the receiver's driver, set `AERON_RCV_INITIAL_WINDOW_LENGTH=2m` and `AERON_SOCKET_SO_RCVBUF=2m`. The driver does
   not start if the window is larger than the socket buffer that Linux gave it.
3. On the sender's driver, set `AERON_SOCKET_SO_SNDBUF=2m`.

To change one stream only, put `rcv-wnd=2m|so-rcvbuf=2m` in the subscription's channel and `so-sndbuf=2m` in the
publication's.

**On a long route, make the window larger still.** The most that a stream can carry each second is the window divided by
the round-trip time: with 16 MiB and 50 ms, 336 MB. Expect less, because our tests reached under half of that. Set the
three buffers above to `16m`, and `AERON_TERM_BUFFER_LENGTH=32m` on the sender. The window is never more than half a term.

**Let the receiver poll the network card**, if the card's driver supports it:

- [`net.core.busy_read=50`](https://docs.kernel.org/admin-guide/sysctl/net.html) lets each read poll for up to 50 µs.
  Set it before the driver starts.
- [`napi_defer_hard_irqs=2`](https://docs.kernel.org/networking/napi.html) and `gro_flush_timeout=200000`, in
  nanoseconds, on the interface delay its interrupts while it is polled.

In our tests this lowered UDP latency on [isolated CPUs](#isolate-the-busy-cpus). Without isolation the gain was not clear.

## Kubernetes

[Running in Kubernetes](kubernetes.md) has a complete pod, with how many CPUs and how much memory it needs. Socket
limits, interrupts and hugepages belong to the node, so set those there.

## AWS

Start both hosts in one [cluster placement
group](https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/placement-strategies.html). AWS then puts them close together
in one availability zone.

Leave [ENA Express](https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/ena-express.html) off if you want the shortest
usual latency: AWS says that it can add tens of microseconds to the median when the network is quiet. It makes the slowest
packets faster when the network is busy, so measure both under your load.

See what the network driver supports with `ethtool -c "$nic"`. To try without
[interrupt moderation](https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/ena-improve-network-latency-linux.html), run
`sudo ethtool -C "$nic" adaptive-rx off rx-usecs 0 tx-usecs 0`.

`irqbalance` moves interrupts between CPUs. `IRQBALANCE_BANNED_CPUS` is a hexadecimal mask of the CPUs that it must avoid:
`fc` is CPUs 2 to 7.

## Azure

Make network settings on the interface of the virtual function, not on `eth0`. Use [jumbo
packets](https://learn.microsoft.com/en-us/azure/virtual-network/how-to-virtual-machine-mtu) only on routes that
support them. After host maintenance, [check the placement
group](https://learn.microsoft.com/en-us/azure/virtual-machines/co-location) with `az ppg show -g "$rg" -n "$ppg"
--include-colocation-status true`.

## Archive disks

By default the Archive does not wait for the disk (sync level 0). Linux writes the data out later, and a power failure
can lose it. At level 1 each write waits for the disk. Level 2 also waits for the file's metadata.

Level 0 absorbs a burst until unwritten data reaches the kernel's limit, `vm.dirty_ratio`. Then recording slows to the
speed of the disk. Measure recording for long enough to pass that point, with a replay running beside it.

**Choose the disk by its throughput**, in MB/s. It must keep up with all that you record on average, plus what you replay.
The Archive writes in order, so the limit on operations per second (IOPS) rarely matters.

- **A cloud disk** has one throughput limit for reads and writes together, and the virtual machine has another for all its
  disks. You can often buy more throughput without a larger disk, as with AWS
  [gp3](https://docs.aws.amazon.com/ebs/latest/userguide/general-purpose.html).
- **Test a new cloud disk before you rely on it**, for an hour or more. In our tests (October 2026, Azure Premium SSD v2),
  three of four new disks ran at 15 to 60% of the speed that we paid for during the first 25 minutes.
- **A local NVMe disk** is the fastest. You lose its data when the virtual machine stops or its host fails, so
  [replicate](../ergo-aeron/examples/recording_replication.rs) the recordings to another host.
- **Leave room for replays.** They slow down a lot while recording uses all that the disk can do.
- **Measure level 1 on a cloud disk** before you choose it, because each write then waits for the network too.

**To absorb longer bursts**, let Linux hold more unwritten data. This allows 16 GiB, so choose a number that fits your
memory:

```bash
sudo sysctl -w vm.dirty_bytes=17179869184 vm.dirty_background_bytes=536870912
```

The second number makes Linux start to write early, at 512 MiB. A power failure can lose all that is unwritten, and a clean
stop must write it first: 16 GiB takes over two minutes at 125 MB/s.

**Give the `archive-recorder` thread a CPU core of its own.** In our tests (October 2026, Java Archive with Aeron 1.52.2),
an Archive with all its threads on one CPU recorded a quarter less. A recorder that never sleeps gained nothing more.

## Read more

- Erik Rigtorp's [low latency tuning guide](https://rigtorp.se/low-latency-guide/): the host, the kernel and your threads.
- The kernel's [CPU isolation guide](https://docs.kernel.org/admin-guide/cpu-isolation.html) and [list of kernel
  options](https://docs.kernel.org/admin-guide/kernel-parameters.html).
- AWS on [network latency](https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/ena-improve-network-latency-linux.html)
  and the [best practices for its ENA network
  driver](https://github.com/amzn/amzn-drivers/blob/master/kernel/linux/ena/ENA_Linux_Best_Practices.rst).
- Aeron's [best practices](https://github.com/aeron-io/aeron/wiki/Best-Practices-Guide).
