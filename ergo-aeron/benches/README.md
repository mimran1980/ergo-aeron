# Local Criterion benchmarks

> Read this page in the [book](https://mimran1980.github.io/ergo-aeron/ergo-aeron/benches/README.html).

From the repository root, run all benchmarks with `just bench`.
To run one, use its name from the table, for example `cargo bench -p ergo-aeron --bench hot_path`.
On Linux, `just bench-lto` runs `hot_path` with cross-language LTO.

| Benchmark | What it measures |
|---|---|
| `hot_path` | Publishing, claiming and committing, polling per fragment, header reads and getters over shared memory (IPC). |
| `offer_claim_poll` | Publishing and claiming with 32, 256 and 1,024 bytes. Compare claims with and without copying the payload. |
| `offer_poll_ipc` | One thread sends and receives a message over IPC. |
| `callback_overhead` | Calling a stored callback without a driver or transport. Shared handlers run without contention. |
| `extension_trampolines` | Calling Rust flow control and interceptor callbacks through the driver's C interfaces. |
| `ping_pong` | UDP round trip between two threads on the same host. |
| `ping_pong_ipc` | IPC round trip between two processes sharing one embedded driver. |

Compare runs on a quiet host in the same session. A batch average tells you
the cost per operation. For message latency percentiles, use the
[release benchmark](../../BENCHMARKS.md#run-the-benchmarks).
