# Running in Kubernetes

> GitHub shows the pod as an include line, so read this page in the [book](https://mimran1980.github.io/ergo-aeron/docs/kubernetes.html).

Run the driver as a sidecar of your application, in the same pod. You need Kubernetes 1.29 or later.

## The image

One image can hold both programs:

```dockerfile
FROM rust:1-trixie AS build
RUN cargo install --locked --version 0.1.2 ergo-aeron-driver
COPY . /src
RUN cargo install --path /src

FROM debian:trixie-slim
COPY --from=build /usr/local/cargo/bin/aeronmd /usr/local/cargo/bin/aeron-stat /usr/local/cargo/bin/my-app /usr/local/bin/
USER 10001:10001
```

A rollout then replaces the driver and the client library together. With two images, keep the same Aeron release in
both. A client refuses a driver only if the major version of its `cnc.dat` differs, so it does not catch every mismatch.

## The pod

This is
[`docker-samples/aeronmd-pod.yml`](https://github.com/mimran1980/ergo-aeron/blob/main/docker-samples/aeronmd-pod.yml).
It runs without root and meets the `restricted` Pod Security Standard. Put your image and program in place of
`my-app`:

```yaml
{{#include ../docker-samples/aeronmd-pod.yml}}
```

- **Start.** The sidecar starts first. Your application starts when the driver has made `cnc.dat`.
- **Stop.** Your application gets SIGTERM first. The driver gets it as soon as your application has ended, and does not
  wait to deliver what you sent. So on SIGTERM, stop sending, wait until the receiver or the recording has everything,
  and exit within 30 seconds. After that Kubernetes kills both. Linux ignores SIGTERM for the first process of a
  container unless the program handles it.
- **Crash.** Kubernetes starts the driver again. The first start can fail with `Active media driver detected`, and a
  later one works. In our tests that took 15 to 35 seconds. After each further crash Kubernetes waits longer, up to 5
  minutes (`CrashLoopBackOff`). Your application must [connect
  again](failure-recovery.md), or end with an error so that Kubernetes restarts it.
- **Access.** A process that can open the `shm` volume can read and send on every stream. Mount it only in containers
  that you trust.
- **Statistics.** `kubectl exec my-app -c aeronmd -- aeron-stat` prints the driver's counters, errors and losses.

This makes the flag that SIGTERM clears:

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:stop_on_sigterm}}
```

Check it in your message loop, also while the program [connects again](failure-recovery.md). If
the driver is down, creating a client blocks for the driver timeout, 10 seconds by default, and delays the stop. So first
look with `Aeron::check_driver`, as the `failure_recovery` example does. Its error says why no driver runs yet.

If you use only `aeron:ipc`, the sender and receiver have nothing to do. Set `AERON_THREADING_MODE=SHARED`, leave out the
`AFFINITY` and `IDLE_STRATEGY` settings, and give the driver `cpu: "1"`.

## How many CPUs

Ask for one CPU for each thread that never sleeps, and one for all the others. The driver above needs three, and your
application two.

**A container gets CPUs of its own only if the node uses the [static CPU
policy](https://kubernetes.io/docs/tasks/administer-cluster/cpu-management-policies/).** Without it, every container sees
all CPUs, and affinity 0 is the node's CPU 0 in every pod. The busy threads of all these pods then share the same three
CPUs. So without the policy, leave out the `AFFINITY` settings and do not pin your own threads.

To turn the policy on:

1. Drain the node. Stop the kubelet. Remove its old checkpoint, by default `/var/lib/kubelet/cpu_manager_state`.
2. Add the lines below to the kubelet's configuration file. `reservedSystemCPUs` keeps whole cores for the system.
   `lscpu -e` shows which CPUs share a core, here 0 and 8.
3. Start the kubelet. Check the node before you let work return to it.

```yaml
cpuManagerPolicy: static
cpuManagerPolicyOptions: {full-pcpus-only: "true"} # only with hyper-threading
reservedSystemCPUs: "0,8"
```

**With hyper-threading, a CPU is half a core, so ask for twice as many**: `cpu: "6"` for the driver and `cpu: "4"` for the
application. With `full-pcpus-only` the node gives whole cores, and refuses an odd number with `SMTAlignmentError`.
Without that option you can get both halves of one core, and then your two threads slow each other down. `aeronmd` logs
`cpuset is missing sibling CPU(s)` when it got half a core.

With whole cores, the first half of the container's CPUs are usually on different cores, for example 1, 2, 3 and then
9, 10, 11. The affinities 0, 1 and 2 are then right, and so are the first two CPUs in your program. If `lscpu -e` on
the node shows neighbours on one core, use 0, 2 and 4. `AERON_THREAD_AFFINITY_USE_CPUSET_OFFSETS` needs cgroup v2.
Without it, the driver does not start with this setting. It also does not start if an affinity is too high for the
container: with `cpu: "2"`, use only 0 and 1.

**On a node with more than 256 CPUs, use `media_driver` instead of `aeronmd`.** Copy it into the image too, and start it
in the pod. Aeron can pin a thread only to CPUs 0 to 255, and your container can get a higher one:

- `media_driver` does not start, and its error names the thread and the CPU.
- `aeronmd` starts. It keeps the last 8 bits of the number, so 260 becomes 4. The thread runs on CPU 4, or unpinned if
  the container does not have that CPU.

`grep Cpus_allowed_list /proc/<pid>/task/*/status` shows where the threads of a running driver may run.

If a container uses up its CPU limit, Linux pauses all of it. The file `cpu.stat` in its cgroup counts that.

## How much memory

The `shm` volume holds the driver's files and all logs. Set its `sizeLimit` to at least the sum of this table.

Each row is the memory for one driver, one publication or one publisher. Count a row as often as you have it. The last
column is for channels that set a shorter term length:

| For | Default settings | With `term-length=4m` in the channel |
| --- | --- | --- |
| The driver | 50 MB | 50 MB |
| Each IPC publication | 192 MiB | 12 MiB |
| Each UDP publication | 48 MiB | 12 MiB |
| Each UDP publisher that a subscription receives | 48 MiB | 12 MiB |

- Leave room for one or two more logs, because the driver keeps a closed one for some seconds. When the volume is too
  small, adding a stream fails with `insufficient usable storage`.
- **The volume counts as memory of the container that uses each page first.** Here that is the driver, because
  `AERON_TERM_BUFFER_SPARSE_FILE=false` makes it fill each log. Give it at least the size of the volume and 64 MiB
  more. Your application needs only its own memory.
- Without that setting, a page counts for whoever writes it first. Then give each container the size of the volume on top.

The pod above, with one IPC stream, used 240 MB of its volume.

## More

- For UDP between nodes, try `hostNetwork: true` in the pod's `spec` and measure it: the pod then uses the node's network
  directly, without the cluster's network plugin. The `baseline` and `restricted` Pod Security Standards forbid it.
- Socket limits, interrupts and hugepages belong to the node, not the pod. See [UDP](tuning_x86_64_linux.md#udp) and
  [hugepages](hugepages.md#kubernetes).
- [Pin your own threads](tuning_x86_64_linux.md#pin-your-own-threads) to the CPUs that the container got.
- The [Kubernetes sample](../docker-samples/README.md) runs an Archive with a writer and a reader. Its driver is
  Aeron's Java one.
