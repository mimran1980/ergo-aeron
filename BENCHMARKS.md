# How to benchmark

> Read this page in the [book](https://mimran1980.github.io/ergo-aeron/BENCHMARKS.html).

Use the [round-trip test](#round-trip-time) to measure how long a message takes
to reach another process and come back. Use the [per-call test](#cost-per-call)
to measure the cost of sending or receiving it. Both use shared memory for
inter-process communication (IPC) on a single Linux host.
For UDP and Archive workloads, see [Tuning on Linux](docs/tuning_x86_64_linux.md).

## Compare fairly

These rules hold for any benchmark of a messaging library, yours or ours:

- **Do the same work on both sides.** If only one side copies or allocates, you measure the copy, not the library.
- **Use the same settings on both sides:** Aeron version, compiler and release flags, driver settings, idle strategy,
  message size, poll limit and CPUs.
- **Measure one thing at a time:** sending, polling, or joining long messages. Change one setting between two runs.
- **Warm up both sides equally,** then set the counts and timers back to zero.
- **Send the same number of messages.** The maximum of 10 million is likely to be higher than that of 1 million, because
  a rare stall has more chances to hit.
- **Repeat, and swap the order.** Also run one program under two names. A difference no larger than theirs is noise.
- **Show the count, minimum, p50, p99, p99.9, p99.99 and maximum.** The average time of a batch is not the latency of a
  message.
- **Doubt a very good result.** Check that every message arrived.

Comparisons that are not fair:

- One side copies each message into a `Vec` or goes through a `RefCell`, and the other does not.
- One side joins fragments with an assembler or reads header fields, and the other does not.
- The two sides take the time with different clocks, or one before its retries and the other after them.
- The threads are pinned, but the CPUs are not [isolated](docs/tuning_x86_64_linux.md#isolate-the-busy-cpus). Other work
  still runs there, and on the other half of a hyper-threaded core.
- Each side ran once.

### Aeron's own results

- [Performance testing](https://github.com/aeron-io/aeron/wiki/Performance-Testing): how to prepare the host, and Aeron's
  sample programs for throughput and latency.
- [Aeron's benchmarks](https://github.com/aeron-io/benchmarks): programs that send at a fixed rate between hosts.
- [Aeron on AWS, 2025](https://aws.amazon.com/blogs/industries/aeron-on-aws-2025-performance-benchmark-results/): measured
  round trips over UDP, with the hosts and the load.

Compare like with like. IPC, UDP inside one host and UDP between hosts are different routes, and one message at a time
is a different load from a fixed rate. Some of the AWS results are for Aeron Premium, which bypasses the kernel. Compare
yours with the open-source C driver.

If your result is much slower, run Aeron's benchmark on your hosts. If that is slow too, look at the hosts and the
driver's settings. If it is fast, look for extra work in your program.

## Round-trip time

Ping sends a message and pong echoes it. Each pair has one stream for messages
and one for replies. Each message fits in one Aeron fragment.

The test runs with two loads. The [results](#results) call them profile A and profile B:

| Profile | Payload | Stream pairs | Open-loop rate across all pairs |
|---|---:|---:|---:|
| A | 32 bytes | 1 | 100,000 messages/s |
| B | 1,024 bytes | 4 | 500,000 messages/s |

- **Closed loop** measures 20 million round trips. Ping waits for each reply before sending again.
- **Open loop** schedules 10 seconds of messages. Ping measures from the scheduled send time
  to the reply, so a late send counts towards round-trip time (RTT).

## How the comparison works

The C baseline uses Aeron's C API directly. The Rust programs use ergo-aeron.
Link-time optimisation (LTO) lets the compiler optimise across files.

Each row is one way to build the two programs. The [results](#round-trip-time-ns) use the names in the first column:

| Build | Ping and pong | Aeron C library |
|---|---|---|
| `c` | C without LTO | Native machine code |
| `rust` | ergo-aeron with Rust fat LTO | Native machine code |
| `c-lto` | C with full LTO | LLVM bitcode |
| `cross` | ergo-aeron with cross-language LTO | LLVM bitcode |

Compare `rust` with `c`, or `cross` with `c-lto`. Each pair links the same Aeron library.
[Cross-language LTO](docs/cross-language-lto.md) can leave `poll` as a separate call.
The benchmark raises LLVM's inlining thresholds. It checks linker reports and
machine code to confirm that LLVM inlined the send and poll functions in
`cross` and `c-lto`.

For each build, compare `shm` (4 KiB pages on `/dev/shm`) with `huge`
([2 MiB hugepages](docs/hugepages.md) on hugetlbfs). Both split the message log
into 16 MiB sections called terms and use 2 MiB file alignment.
Clients touch the memory before timing.
The runner checks the page size of each mapped log.

- Each host runs the full test independently. Ping runs on CPU 2, pong on CPU 3
  and the shared media driver on CPU 4. The runner checks CPU isolation.
  Every build uses the same driver settings.
- Both implementations use exclusive publications, poll one fragment at a time
  and check each reply's length and sequence number.
- Each run excludes 50,000 warm-up echoes and another 1,000 after the page checks.
- Each of the eight combinations goes first once in eight repetitions.
  To measure noise, the runner repeats `rust-shm` under the label `control-shm`.
  The two runs stay together and swap order each time.

To reproduce CPU placement in a pod, check the CPUs assigned to each container.
With `AERON_THREAD_AFFINITY_USE_CPUSET_OFFSETS=true`, driver affinity 0 selects
the first allowed CPU.

## Cost per call

Each host tests `rust` and `cross` on `/dev/shm` six times, alternating which goes first.
Each run times 4,096 batches per operation. A batch contains 1,024 messages of 32 bytes each.

- `offer` copies the payload into the publication log.
- `try_claim+commit` reserves space, copies the same payload and commits it.
- `poll/fragment` divides the time spent polling by the number of fragments received.
- `header/read` estimates the cost of one field read. Subtract the plain poll time
  per fragment from the time with four reads, then divide by four.

## C code for any CPU, or for yours

The prebuilt libraries run on every CPU of their architecture. `ERGO_AERON_SYS_C_MARCH=native` compiles Aeron's C code
for the CPU of the build machine.

> **What this test is:** the time of one ergo-aeron call, with Aeron's C code compiled in two ways. Lower is better.
>
> **What each row is:** one call. "Exclusive" means on an `AeronExclusivePublication`, which one thread has for itself. The
> other send calls are on an `AeronPublication`, which threads can share. The `poll_fragments` rows are on an
> `AeronSubscription`. "No message" is a poll that finds nothing.
>
> **Columns:** "default" is C code for any CPU of that architecture, and "native" is C code for the CPU of the machine that
> built it. Each cell has the lowest, the median and the highest time. Compare default with native, not x86-64 with Arm.
> Do not compare these times with the [mean time per operation](#mean-time-per-operation-ns) either: the machines are different.

Nanoseconds for each call, lowest / median / highest, with messages of 32 bytes:

| Call | x86-64, default | x86-64, native | Arm, default | Arm, native |
| --- | ---: | ---: | ---: | ---: |
| `offer` | 39.3 / 45.7 / 469 | 38.5 / 44.7 / 553 | 59.5 / 64.5 / 96 | 58.9 / 63.7 / 962 |
| `try_claim` and `commit` | 40.2 / 46.7 / 239 | 41.2 / 47.1 / 446 | 55.7 / 59.9 / 100 | 53.0 / 57.9 / 512 |
| `offer`, exclusive | 37.4 / 43.7 / 152 | 37.4 / 43.4 / 315 | 47.4 / 52.6 / 171 | 48.6 / 52.2 / 512 |
| `try_claim` and `commit`, exclusive | 38.9 / 45.0 / 301 | 39.0 / 45.0 / 888 | 39.8 / 45.4 / 284 | 41.1 / 44.9 / 496 |
| `poll_fragments`, no message | 9.5 / 10.6 / 56 | 9.8 / 11.2 / 88 | 35.3 / 35.8 / 53 | 36.4 / 37.6 / 90 |
| `poll_fragments`, 1 message | 11.5 / 13.0 / 83 | 11.8 / 13.8 / 84 | 37.0 / 37.7 / 64 | 39.7 / 40.9 / 67 |

The CPUs were an AMD EPYC 7R13 and an AWS Graviton 3. Each figure comes from 600 loops of 256 or 512 calls, in five runs.
Other programs ran on these hosts and could interrupt a loop, so compare the medians.

## Run the benchmarks

From the repository root, run `just bench-matrix-dry` for the offline tests
and schedule. Use `just bench` for the [local Criterion benchmarks](ergo-aeron/benches/README.md).

**The release run costs money.** The launcher starts two `c7a.2xlarge` Spot
instances in one availability zone in `eu-south-2` by default. You need 16 free
Standard Spot vCPUs. On a Mac with Python 3 and an SSH key pair, sign in to
the AWS CLI with SSO. Then run these commands from the repository root.

```bash
git submodule update --init --recursive
just bench-matrix
```

Check for `teardown verified` on exit. If verification fails, retry in the same
region with `scripts/x86-lab/lab.sh teardown <stamp>`. Replace `<stamp>` with the
run ID the launcher printed.

## Read the tables

Open `target/x86lab/results/<stamp>/table.md`. Check that both hosts agree before
using the pooled results. Publish only complete runs. The report marks partial
results `INCOMPLETE`.

- Each `arm` names one configuration. For example, `B-open-cross-huge` uses
  profile B, open-loop sends, cross-language LTO and 2 MiB pages.
- RTT values are in nanoseconds. The table pools `n` echoes across `runs`.
  p50 is the median. At p99.99, 99.99% of echoes took that long or less.
- Compare the range of run medians and the paired control gaps. A difference
  as small as the control gaps gives no clear winner.
- Compare maxima at the same sample count. The report identifies the run,
  sample index and any overlapping event. Overlap alone cannot prove a cause.
  Mark the maximum `unexplained` unless the trace establishes why it happened.
- `seconds` sums the timed intervals. `closed mean` divides that elapsed time
  by the number of echoes and reports nanoseconds per echo.
- The per-call table shows the average of the run means in nanoseconds.
  Its last two columns give the lowest and highest run means.

## Results

Release run for 0.1.0 on 22 December 2026, on two AWS `c7a.2xlarge` hosts (AMD EPYC 9R14), called a and b, with Aeron
1.54.4 and Rust 1.98.1. Every run finished.

> **What this test is:** a round trip between two programs on one machine, through shared memory (IPC). Ping sends a
> message, and pong sends it straight back. Ping sends at a steady rate: 100,000 messages a second on one stream pair
> (profile A), or 500,000 a second across four stream pairs (profile B). Each time runs from the moment when the message was
> due until its reply arrives, so lower is better. Two machines each ran the whole test, and the table counts the round
> trips of both.
>
> **What each row is:** one build of ping and pong. Compare each ergo-aeron row with the C row above it.
>
> - C: programs that call Aeron's C API directly.
> - ergo-aeron: the same programs in Rust, with this library.
> - C, LTO: link-time optimisation (LTO) treats the C program and Aeron's C code as one.
> - ergo-aeron, cross-language LTO: the same for the Rust program and Aeron's C code.
>
> **Columns:** `n` is the number of round trips. `p50` is the median. At most one round trip in 100 took longer than `p99`, and
> at most one in 10,000 longer than `p99.99`.

<a id="round-trip-code"></a>

How ping sends a message, from [`ergo-aeron/examples/matrix_ipc.rs`](ergo-aeron/examples/matrix_ipc.rs). `interval` is the
time between two messages, and 0 in a closed loop:

```rust,ignore
            let now = Aeron::nano_clock();
            if interval == 0 {
                due = now;
            }
            if now >= due {
                payload[..8].copy_from_slice(&(run.sent as i64).to_ne_bytes());
                payload[8..16].copy_from_slice(&due.to_ne_bytes());
                if offer(&lanes[run.sent % lanes.len()].tx, &payload[..size]) {
                    run.sent += 1;
                    due += interval;
                }
            }
```

How ping takes the time of the reply, from the same file:

```rust,ignore
    fn receive(&mut self, data: &[u8]) {
        let end = Aeron::nano_clock();
        if data.len() != self.size {
            fail("fragmented echo");
        }
        let mut word = [0; 8];
        word.copy_from_slice(&data[..8]);
        let seq = i64::from_ne_bytes(word);
        word.copy_from_slice(&data[8..16]);
        let due = i64::from_ne_bytes(word);
        if seq != self.lane.next.get() || seq >= self.sent as i64 {
            fail("out-of-order echo");
        }
        self.samples[seq as usize] = [due, end - due];
        self.lane.next.set(seq + self.streams);
    }
```

This is today's program. The run used an earlier one, which measured the same span but did more work for each poll, as the
notes below the table say. The C program,
[`cping_pong.c`](https://github.com/mimran1980/ergo-aeron/blob/main/scripts/x86-lab/cping_pong.c), does the same steps.

**At a steady rate, ergo-aeron is level with Aeron's C API.** Round-trip time of the open-loop runs on 4 KiB pages, in
nanoseconds, both hosts together:

| Profile | Build | n | min | p50 | p99 | p99.99 | max |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| A, 32 bytes | C | 16,000,000 | 160 | 211 | 239 | 5,370 | 171,586 |
| A, 32 bytes | ergo-aeron | 16,000,000 | 151 | 211 | 244 | 5,309 | 249,273 |
| A, 32 bytes | C, LTO | 16,000,000 | 150 | 200 | 239 | 5,054 | 108,513 |
| A, 32 bytes | ergo-aeron, cross-language LTO | 16,000,000 | 152 | 203 | 239 | 5,690 | 62,849 |
| B, 1,024 bytes | C | 80,000,000 | 181 | 552 | 867 | 6,773 | 243,495 |
| B, 1,024 bytes | ergo-aeron | 80,000,000 | 181 | 551 | 866 | 6,877 | 158,903 |
| B, 1,024 bytes | C, LTO | 80,000,000 | 184 | 534 | 856 | 6,571 | 54,729 |
| B, 1,024 bytes | ergo-aeron, cross-language LTO | 80,000,000 | 181 | 535 | 844 | 6,552 | 76,937 |

- **On huge pages** the medians at a steady rate were between 3 ns shorter and 11 ns longer than those of C.
- **When each side waits for the other** (closed loop), small messages differ by at most 5 ns. With 1,024-byte messages on
  four stream pairs, ergo-aeron without cross-language LTO took 15 ns longer than C for a round trip on 4 KiB pages (572
  against 557) and 40 ns longer on huge pages (477 against 437). With cross-language LTO it was 2 ns longer and 12 ns
  shorter than C with LTO.
- **In this run our test program did more work for each poll than the C program.** We corrected it and ran profile B again,
  closed loop and without LTO, on one host on another day. ergo-aeron took 445 ns against 434 for C on huge pages, and
  560 against 550 on 4 KiB pages. Do not compare those figures with the ones above: the host and the day differ. All tables
  on this page are from before the correction.
- **Huge pages** took about 100 ns off the median round trip of profile B at a steady rate (85 to 113 ns), 50 to 130 ns
  in the closed loop, and nothing off profile A.
- **The maxima** come from hosts that AWS shares with other customers. `interrupt` means that an interrupt overlapped the
  slowest round trip, which does not prove the cause. `unexplained` means that nothing recorded did.
- **Noise:** two runs of the same program differed by up to 10 ns at the median.

### Round-trip time (ns)

> **What this test is:** the round trip between ping and pong [described above](#results), for every load, build and page
> size. Times are in nanoseconds, and lower is better. The [code above](#round-trip-code) is the same for all rows.
>
> **What each row is:** one combination. Read its name from left to right:
>
> - `A` or `B`: 32-byte messages on one stream pair, or 1,024-byte messages on four.
> - `closed` or `open`: ping waits for each reply before it sends again, or it sends at a steady rate.
> - `c`, `c-lto`, `rust` or `cross`: the [build](#how-the-comparison-works). Compare `rust` with `c`, and `cross` with
>   `c-lto`.
> - `control`: the `rust` program run a second time. Its distance from `rust` is chance.
> - `shm` or `huge`: memory pages of 4 KiB or of 2 MiB.
>
> **Columns:**
>
> - `runs`: eight on each of the two machines. `n` is the number of round trips in all of them.
> - `max run [index] and overlap`: the machine (a or b) and the run with the longest round trip, the number of that round
>   trip, and what happened at the same time.
> - `run p50 range`: the lowest and the highest median of a single run.
> - `seconds`: the time measured, all runs together.
> - `closed mean`: that time divided by `n`. It exists only for the closed loop.
>
> The clock of these machines moves in steps of about 10 ns, which is why the closed-loop times up to `p99.99` are
> multiples of 10.

|arm|runs|n|min|p50|p99|p99.9|p99.99|max (shared host)|max run [index] and overlap|run p50 range|seconds|closed mean|
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|---|---:|---:|
|A-closed-c-huge|16|320000000|110|180|220|230|420|52371|b/A-closed-c-huge-5 [2775992] interrupt|180–190|67.015|209.42|
|A-closed-c-lto-huge|16|320000000|110|180|220|230|410|159582|a/A-closed-c-lto-huge-3 [3918547] unexplained|180–190|66.721|208.50|
|A-closed-c-lto-shm|16|320000000|110|180|220|230|460|51991|a/A-closed-c-lto-shm-2 [904285] interrupt|180–180|66.349|207.34|
|A-closed-c-shm|16|320000000|100|180|220|230|470|61951|b/A-closed-c-shm-3 [16210754] interrupt|180–180|66.966|209.27|
|A-closed-control-shm|16|320000000|120|190|220|230|470|60750|a/A-closed-control-shm-3 [14167538] unexplained|180–190|68.309|213.47|
|A-closed-cross-huge|16|320000000|110|180|220|230|410|47700|b/A-closed-cross-huge-1 [1220291] interrupt|180–190|66.406|207.52|
|A-closed-cross-shm|16|320000000|110|180|220|230|470|48630|b/A-closed-cross-shm-5 [11980995] interrupt|180–180|66.899|209.06|
|A-closed-rust-huge|16|320000000|100|180|220|230|420|51181|b/A-closed-rust-huge-4 [7186369] interrupt|180–190|68.110|212.84|
|A-closed-rust-shm|16|320000000|110|190|220|230|470|120071|a/A-closed-rust-shm-2 [17094348] unexplained|180–190|68.325|213.52|
|A-open-c-huge|16|16000000|160|215|244|1590|5507|45993|b/A-open-c-huge-2 [737473] interrupt|197–218|160.000|-|
|A-open-c-lto-huge|16|16000000|150|206|242|1448|5187|235075|a/A-open-c-lto-huge-2 [618208] unexplained|192–211|160.000|-|
|A-open-c-lto-shm|16|16000000|150|200|239|478|5054|108513|a/A-open-c-lto-shm-1 [919488] unexplained|196–206|160.000|-|
|A-open-c-shm|16|16000000|160|211|239|482|5370|171586|a/A-open-c-shm-2 [829386] unexplained|208–214|160.000|-|
|A-open-control-shm|16|16000000|153|209|241|469|4591|176910|a/A-open-control-shm-1 [32183] unexplained|202–212|160.000|-|
|A-open-cross-huge|16|16000000|150|210|241|633|5374|238587|a/A-open-cross-huge-2 [877813] unexplained|197–216|160.000|-|
|A-open-cross-shm|16|16000000|152|203|239|1107|5690|62849|b/A-open-cross-shm-3 [731271] interrupt|201–209|160.000|-|
|A-open-rust-huge|16|16000000|160|212|249|434|4195|52202|b/A-open-rust-huge-8 [533873] interrupt|203–220|160.000|-|
|A-open-rust-shm|16|16000000|151|211|244|683|5309|249273|a/A-open-rust-shm-1 [84016] unexplained|205–214|160.000|-|
|B-closed-c-huge|16|320000000|160|370|600|660|3570|181133|a/B-closed-c-huge-1 [2109231] unexplained|370–380|139.736|436.68|
|B-closed-c-lto-huge|16|320000000|150|430|600|650|4340|51040|b/B-closed-c-lto-huge-7 [15294279] interrupt|420–460|152.231|475.72|
|B-closed-c-lto-shm|16|320000000|140|480|750|900|6920|73301|a/B-closed-c-lto-shm-6 [19142256] interrupt|480–490|171.474|535.86|
|B-closed-c-shm|16|320000000|150|500|790|960|6760|237294|a/B-closed-c-shm-1 [6254617] unexplained|490–510|178.376|557.43|
|B-closed-control-shm|16|320000000|150|500|790|970|6440|238594|a/B-closed-control-shm-2 [16939542] unexplained|500–510|183.116|572.24|
|B-closed-cross-huge|16|320000000|150|420|600|650|4250|71550|b/B-closed-cross-huge-7 [1889919] interrupt|410–420|148.338|463.56|
|B-closed-cross-shm|16|320000000|140|480|730|880|6600|71781|a/B-closed-cross-shm-3 [9508735] unexplained|480–490|172.048|537.65|
|B-closed-rust-huge|16|320000000|160|410|620|670|4160|51540|b/B-closed-rust-huge-4 [14514327] interrupt|400–410|152.546|476.71|
|B-closed-rust-shm|16|320000000|160|500|790|970|6480|181713|a/B-closed-rust-shm-2 [11541335] unexplained|500–510|183.057|572.05|
|B-open-c-huge|16|80000000|180|439|671|1777|5982|177485|a/B-open-c-huge-1 [3713896] unexplained|426–447|160.000|-|
|B-open-c-lto-huge|16|80000000|182|439|656|1731|6026|63741|b/B-open-c-lto-huge-4 [488808] interrupt|434–449|160.000|-|
|B-open-c-lto-shm|16|80000000|184|534|856|2291|6571|54729|b/B-open-c-lto-shm-4 [170332] interrupt|530–543|160.000|-|
|B-open-c-shm|16|80000000|181|552|867|2604|6773|243495|a/B-open-c-shm-1 [4094051] unexplained|544–575|160.000|-|
|B-open-control-shm|16|80000000|180|551|865|2476|6851|243253|a/B-open-control-shm-1 [4967561] unexplained|543–560|160.000|-|
|B-open-cross-huge|16|80000000|180|450|661|1887|6127|59792|b/B-open-cross-huge-1 [587354] interrupt|444–455|160.000|-|
|B-open-cross-shm|16|80000000|181|535|844|2334|6552|76937|a/B-open-cross-shm-4 [4163354] interrupt|529–548|160.000|-|
|B-open-rust-huge|16|80000000|180|443|675|1952|6139|176100|a/B-open-rust-huge-1 [4683915] unexplained|429–453|160.000|-|
|B-open-rust-shm|16|80000000|181|551|866|2613|6877|158903|a/B-open-rust-shm-2 [2354023] unexplained|546–563|160.000|-|

### Mean time per operation (ns)

> **What this test is:** the average time of one ergo-aeron operation. One thread sends 1,024 messages of 32 bytes over shared
> memory (IPC), then reads them back. Each batch is timed as a whole and divided by the number of messages (or, for `header/read`,
> of reads), so this is not the latency of a message. Lower is better. There is no row for C.
>
> **What each row is:** one operation in one build.
>
> - `rust`: the compiler optimises across the Rust code only. `cross`: across Rust and Aeron's C code together.
> - `offer`: copies a message into the log. `try_claim+commit`: reserves room in the log, writes the
>   message there and commits it.
> - `poll/fragment`: the time to receive, per message: a batch of polls divided by its 1,024 messages.
> - `header/read`: reads one field of a message's header. It is the difference between two timed polls, so a result just
>   below zero means that the read is too short to measure.
>
> **Columns:** `mean` is the average of 12 runs, six on each machine. The last two are the lowest and the highest average of
> a single run.

The two ways to send, from [`ergo-aeron/examples/matrix_calls.rs`](ergo-aeron/examples/matrix_calls.rs). `CLAIM` chooses
one, and the clock is read before and after 1,024 of them:

```rust,ignore
            let result = if CLAIM {
                tx.try_claim(32).map(|mut claim| {
                    claim.data().copy_from_slice(black_box(&data));
                    claim.commit()
                })
            } else {
                tx.offer(black_box(&data))
            };
```

The timed poll, from the same file. `READ` adds the four header reads:

```rust,ignore
    let start = Aeron::nano_clock();
    while n < BATCH {
        n += rx.poll_fragments(
            |data, header| {
                bytes += data.len();
                if READ {
                    black_box(header.session_id());
                    black_box(header.stream_id());
                    black_box(header.term_id());
                    black_box(header.reserved_value());
                }
            },
            BATCH - n,
        )? as usize;
    }
    let elapsed = Aeron::nano_clock() - start;
```

|arm|operation|runs|mean|min run mean|max run mean|
|---|---|---:|---:|---:|---:|
|micro-batch-cross-shm|header/read|12|-0.0021|-0.0061|0.0006|
|micro-batch-cross-shm|offer|12|12.7397|12.2614|13.1170|
|micro-batch-cross-shm|poll/fragment|12|2.8073|2.7999|2.8203|
|micro-batch-cross-shm|try_claim+commit|12|10.5359|10.2105|10.6857|
|micro-batch-rust-shm|header/read|12|0.2691|0.2661|0.2729|
|micro-batch-rust-shm|offer|12|16.1650|14.8648|16.9818|
|micro-batch-rust-shm|poll/fragment|12|2.9582|2.9479|2.9721|
|micro-batch-rust-shm|try_claim+commit|12|14.6757|14.4225|15.5088|
