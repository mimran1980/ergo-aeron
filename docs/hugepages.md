# Aeron on 2 MiB hugepages

> Read this page in the [book](https://mimran1980.github.io/ergo-aeron/docs/hugepages.html).

Aeron keeps its message logs in shared files in `AERON_DIR`. Linux normally maps them in pages of 4 KiB. With pages
of 2 MiB, the CPU has fewer page addresses to look up. Whether that helps depends on your CPU and your load, so do the
[baseline](tuning_x86_64_linux.md#baseline) first and then compare both with your own program.

## Work out how much memory you need

Count one log for each publication. Subscriptions over IPC share it. Over UDP, the receiving host has a log of
its own for each session, so count those too.

A log has three [terms](media_driver_configuration_and_backpressure_guide.md#choose-the-buffers) and takes
`3 × term_length + 4096` bytes, rounded up to the page size. Use terms of at least 2 MiB here.

These sizes come from that formula, not from a measurement. Each is for one log:

| Term length | Log on 2 MiB pages |
| --- | --- |
| 2 MiB | 8 MiB |
| 16 MiB (UDP default) | 50 MiB |
| 64 MiB (IPC default) | 194 MiB |

Each C driver also needs **50 MiB** with default buffers: 48 MiB for `cnc.dat`, which holds its counters and errors, and
2 MiB for `loss-report.dat`. Two logs with 16 MiB terms bring that to **150 MiB (75 pages)**. Add room for growth
and for logs awaiting deletion. If pages run out, `SIGBUS` can kill the process.

## Prepare a Linux host

Check that `grep Hugepagesize /proc/meminfo` prints 2048 kB. Save the current total, then add 512 MiB.

```bash
old=$(sysctl -n vm.nr_hugepages)
sudo sysctl -w vm.nr_hugepages="$((old + 256))"
grep -H . /sys/kernel/mm/hugepages/hugepages-2048kB/{nr,free,resv}_hugepages
```

`free_hugepages` minus `resv_hugepages` must cover what you need. If Linux cannot allocate that many,
[reserve pages at boot](https://docs.kernel.org/admin-guide/mm/hugetlbpage.html).
Then mount them at an unused path. `size=512M` caps what this mount can use.

```bash
sudo mkdir -p /mnt/huge
sudo mount -t hugetlbfs -o pagesize=2M,size=512M,uid="$(id -u)",gid="$(id -g)" none /mnt/huge
findmnt -T /mnt/huge -o TARGET,FSTYPE,OPTIONS
```

## Start the driver and clients

The mount supplies the pages. `AERON_FILE_PAGE_SIZE` must match them, because the driver aligns its files
to it and touches one address per page. These settings use 16 MiB terms and allocate each log up front.

```bash
export AERON_DIR=/mnt/huge/aeron
export AERON_FILE_PAGE_SIZE=2097152
export AERON_IPC_TERM_BUFFER_LENGTH=16777216 AERON_TERM_BUFFER_LENGTH=16777216
export AERON_TERM_BUFFER_SPARSE_FILE=false
```

Keep nothing else in `/mnt/huge/aeron`, because [each start of the driver deletes what is
there](media-driver.md#the-driver-directory). On each client, set the same `AERON_DIR` and
`AERON_CLIENT_PRE_TOUCH_MAPPED_MEMORY=true`.

## Compare both page sizes

The [example](../ergo-aeron/examples/hugepages.rs) runs a driver and measures round trips between two IPC
clients. Give every run a **subdirectory that does not exist yet**. The example deletes it on shutdown.
On Linux, check that both mounts have space, then run this from the repository root.

```bash
export ERGO_AERON_SYS_FROM_SOURCE=1
cargo build --release -p ergo-aeron --example hugepages --features media-driver
example=target/release/examples/hugepages
"$example" --dir /mnt/huge/run-1
"$example" --dir /dev/shm/run-2 --allow-tmpfs
```

Linux can also use huge pages in `/dev/shm`. For a true 4 KiB baseline, mount it with
[`huge=never`](https://docs.kernel.org/admin-guide/mm/transhuge.html). To check the pages of a running
test, find its logs in [`/proc/$pid/smaps`](https://docs.kernel.org/filesystems/proc.html).
Look at `KernelPageSize`, `ShmemPmdMapped` and the HugeTLB totals.

Both container examples expect this Linux binary at `/usr/local/bin/hugepages` in `my-aeron-image`.
Each run needs a new subdirectory there too.

## Kubernetes

Reserve the pages on the node before kubelet starts, and restart kubelet if you change the number.
Set `ctx` and `node` to your cluster context and node name. To see how many are free, run
`kubectl --context "$ctx" describe node "$node"` and subtract requested from Allocatable `hugepages-2Mi`.

Mount one volume in the driver and client containers. The **driver** creates every log and control
file, so request enough pages in its container. [Requests must equal
limits](https://kubernetes.io/docs/tasks/manage-hugepages/scheduling-hugepages/).
Set `AERON_PERFORM_STORAGE_CHECKS=false` on the driver only if this unsized mount reports zero free space.

```yaml
apiVersion: v1
kind: Pod
metadata: {name: aeron-hugepages}
spec:
  restartPolicy: Never
  containers:
    - name: ipc
      image: my-aeron-image
      command: ["/usr/local/bin/hugepages"]
      args: ["--dir", "/mnt/huge/run-3"]
      resources:
        requests: {cpu: "4", memory: 512Mi, hugepages-2Mi: 512Mi}
        limits: {cpu: "4", memory: 512Mi, hugepages-2Mi: 512Mi}
      volumeMounts: [{name: aeron, mountPath: /mnt/huge}]
  volumes:
    - name: aeron
      emptyDir: {medium: HugePages-2Mi}
```

## Docker

```bash
docker run --rm --user "$(id -u):$(id -g)" -v /mnt/huge:/mnt/huge \
  --entrypoint /usr/local/bin/hugepages my-aeron-image --dir /mnt/huge/run-4
```

## Release the test pages on the host

Stop everything that uses the mount, then run `sudo umount /mnt/huge`.
If nobody else changed the total, restore it with `sudo sysctl -w vm.nr_hugepages="$old"`.
