# ergo-aeron examples

Runnable programs for users, most of them ports of Aeron's own samples. Run one from the repository root with `cargo run -p ergo-aeron --example <name>`, after the [repository setup](../../BUILD.md#working-on-this-repository) (a checkout builds Aeron from source). The ones marked `*` need `--features examples`; the archive examples start a Java Archive themselves, so `java` must be on `PATH`. The book's code blocks are taken from these files ([CONTRIBUTING.md](../../CONTRIBUTING.md)).

| Group | Examples |
| --- | --- |
| Publish and subscribe | `ipc_hello`, `basic_pub_sub`, `basic_publisher`*, `basic_subscriber`*, `non_blocking_publisher`*, `zero_copy_claim`, `retained_images`, `file_transfer`, `request_response`, `streaming_rate`* |
| Client setup and callbacks | `client_invoker`, `multi_destination_subscription`, `dynamic_mdc` |
| Media driver | `standalone_driver`, `hugepages` (Linux), and [`extensions/`](extensions/README.md) (one driver extension per file) |
| Archive | `non_blocking_recording` (a state machine to start a recording from a service), `archive_connect`, `archive_error_handling`, `record_and_replay`, `continue_recording`, `replay_merge`, `recording_replication`, `recording_throughput`, `persistent_subscription`, `persistent_subscription_failover`, `failure_recovery` (one loop that survives every failure of the driver, the Archive and its partners) |
| Latency and throughput | `embedded_ping_pong`*, `aeron_ping_pong`*, `embedded_exclusive_ipc_throughput`*, `hugepages`, and `matrix_ipc` and `matrix_calls`, the programs of the [release benchmark](../../BENCHMARKS.md) |

`ipc_hello` and `client_invoker` expect a driver already running: start one with `cargo run -p ergo-aeron-driver --bin media_driver` (or the `standalone_driver` example). `archive_connect` expects an Archive listening on UDP port 8010: start one with `just run-aeron-archive-driver`, then run `just archive-connect` in another terminal.

If you set `AERON_DIR`, name a directory that holds nothing else. Each start of a driver deletes that directory with everything in it.

`benchmark_support/` is the helper module the ping-pong and hugepages examples share. `pf-macos-mdc-loss.conf` holds the macOS packet-loss rules that `just mdc-loss-run` loads.
