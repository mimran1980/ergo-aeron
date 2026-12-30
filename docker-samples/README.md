# Record and replay prices with Aeron

The writer sends one local price every 100 ms. The price starts at 10,000 cents,
rises by one cent and repeats after 100 prices. Each message has a sequence number.
The Java media driver moves the messages through shared memory (Aeron IPC).
The Archive records stream 1001 to disk. The reader replays it on stream 1002 and
keeps reading as the Archive adds new prices. Do not use streams 10, 20 or 30 on a
driver that runs an Archive: the Archive uses them itself.

<a id="key-features-demonstrated"></a>

## Try it on Linux with Docker

From the repository root, build the same two images as the **Docker examples** CI job.
The test needs Docker and GNU `timeout`. It runs without Kubernetes or a market feed.

```bash
git submodule update --init --recursive
scripts/docker-examples.sh
docker-samples/test-ticker.sh
```

The test sends 1,000 prices without pausing, waits for the Archive to catch up and stops
the recording. It splits each price across two frames. The reader rejoins the fragments,
checks every price in order and fails if it misses the stop position. It also fails if
the Archive or the driver logged an error. Look for `recorded 1000 messages` and
`replayed 1000 messages` with the same ID and position. The script removes its
containers on exit.

## Run on Kubernetes

For a driver and one application without an Archive, start from
[Running in Kubernetes](../docs/kubernetes.md) instead.

You need Kubernetes 1.29 or later (for native sidecars) with room for 4 CPUs and 3 GiB.
The pod runs as a non-root user and meets the `restricted` Pod Security Standard.
Load the images into the cluster first. For a local kind cluster named `kind`, run

```bash
kind load docker-image aeron-media-driver:latest ticker-example:latest
kubectl --context kind-kind apply -f docker-samples/pod.yml
kubectl --context kind-kind wait --for=condition=Ready pod/dummy-example --timeout=90s
kubectl --context kind-kind logs -f dummy-example -c ticker-reader
```

The count should rise each second. For a live BTC/USDT feed, change the writer's
arguments to `["ticker_writer", "--live"]` before creating the pod. This connects to
Binance over the internet. A feed outage can leave gaps in market data.

When the driver dies:

- Kubernetes restarts it. The first restart fails with `Active media driver detected`,
  because the old files still look alive for 10 seconds. A later restart works.
- The writer connects again in its loop. It tries for 60 seconds, then exits with the error.
- The reader exits with an error, also when a recording ends. Kubernetes starts it again: at once the first time,
  then after 10 seconds, and later after up to 5 minutes. To connect again without that pause, use the
  [loop of the guide](../docs/failure-recovery.md#the-example).
- The writer sends a waiting price again on the new connection. If the writer's own process
  restarts, that price is lost.
- Each connection of the writer makes a new recording. The reader always starts at the beginning
  of the newest one, once the writer records it. A real service saves the recording ID and position,
  [resumes there](../docs/client-guide.md#driver-failure-and-reconnecting) and then reads the later recordings.
- Prices the driver accepted but the Archive had not yet written are lost.

When only the Archive or its recording ends, the writer keeps its client and starts a new recording. It looks for
that ten times a second, also while no price comes: another subscriber would keep `offer` successful.

Delete the pod to stop the clients and then the driver. The writer prints how many
prices it recorded. Deleting the pod also deletes the recordings in `/archive`.
Mount a persistent volume there to keep them. On shutdown the writer can lose its last
price and the reader can miss it; a real service finishes the pending offer and reads to
the end of the recording before it exits.

```bash
kubectl --context kind-kind delete pod dummy-example
```

## Prepare the node

- Leave memory for the OS and kubelet.
- The sample uses about 450 MB of the 1 GiB memory volume: 47 MB for the driver's
  control file and 193 MB for each of the two IPC publications. Each extra reader adds
  193 MB. These files count against the containers' memory limits.
- With too little, the writer or reader exits with `insufficient usable storage`.
- For exclusive CPUs, set the kubelet's CPU Manager policy to `static` and reserve
  CPUs for the OS and kubelet. The pod asks for whole CPUs, with requests equal to
  limits, so each container gets its own. Pin threads only to those CPUs.
- With the `full-pcpus-only` option on a hyper-threaded node, give each client 2 CPUs,
  or the kubelet rejects the pod.

The sample uses ordinary pages. To use 2 MiB hugepages instead:

1. Reserve at least 768 hugepages on the node, then restart the kubelet.
2. Give the driver `hugepages-2Mi: 1Gi` and each client `hugepages-2Mi: 256Mi`,
   in both requests and limits.
3. Set the `shm` volume to `emptyDir: {medium: HugePages-2Mi, sizeLimit: 1Gi}`.
4. Add `AERON_FILE_PAGE_SIZE=2097152` and `AERON_PERFORM_STORAGE_CHECKS=false` to the
   driver. Kubernetes mounts hugepages without a size, so the check sees no free space.

<a id="compat-images"></a>

## Compat images

`compat/` has Docker images that check `ergo-aeron` builds and runs on musl and on several
glibc versions, in both build modes below. Each image builds `compat/compat-smoke`
(`ergo-aeron` with the `archive` and `media-driver` features) and runs it. The smoke test starts
an embedded media driver, connects a client, sends 1000 messages over `aeron:ipc`, checks that
all arrive intact and in order, and exits 0. The Rust toolchain is the one in
`rust-toolchain.toml`.

Each row is one Linux distribution. Its two cases run the same smoke test, one for each build mode below:

| Distro | libc | Case names |
| --- | --- | --- |
| Rocky Linux 8 | glibc 2.28 | `rocky8-vendored`, `rocky8-libdir` |
| Ubuntu 22.04 | glibc 2.35 | `ubuntu22-vendored`, `ubuntu22-libdir` |
| Debian 12 | glibc 2.36 | `debian12-vendored`, `debian12-libdir` |
| Ubuntu 24.04 | glibc 2.39 | `ubuntu24-vendored`, `ubuntu24-libdir` |
| Alpine 3.25 (x86_64 only, the only musl bindings checked in) | musl | `alpine-vendored`, `alpine-libdir` |

Build modes:

- `vendored`: `ergo-aeron-sys` compiles Aeron from `ergo-aeron-src` with CMake, C and C++ compilers and Make.
- `libdir`: one stage builds Aeron's static libraries with CMake, and the smoke crate links them through
  `ERGO_AERON_SYS_LIB_DIR` and `ERGO_AERON_SYS_SOURCE_DIR` in an image that has no CMake (see `BUILD.md`).

The prebuilt libraries are checked elsewhere: CI's `package` job (`just check-packages`, which calls `scripts/test-prebuilt.sh`)
runs the same `compat-smoke` against the prebuilt x86-64 glibc and musl libraries, with no C compiler on `PATH`.

Run the cases from the repository root, with the Aeron submodule checked out:

```bash
just docker-compat                    # every case
just docker-compat alpine-vendored    # chosen cases
docker-samples/compat/run.sh --list   # the case names
```

The runner prints a table of case, libc version, build mode, result and seconds, and exits
non-zero if any case failed. It also checks that the binary reports the build mode the case
asked for. Logs go to a new directory under `/tmp` (`COMPAT_LOG_DIR` sets it), and each image is
removed after its run (`COMPAT_KEEP_IMAGES=1` keeps them). A full run builds Rust and Aeron ten
times and takes tens of minutes.

<a id="license--acknowledgments"></a>

## License

Dual-licensed under MIT or Apache-2.0.
