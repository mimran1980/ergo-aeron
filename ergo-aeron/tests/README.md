# ergo-aeron integration tests

Tests that use `ergo-aeron` the way an application does, through its public API only. Unit tests live beside the code in `ergo-aeron/src/`, and the ownership and lifetime compile checks are doctests (see [CONTRIBUTING.md](../../CONTRIBUTING.md)). Run these with `cargo test -p ergo-aeron --tests`, or everything with `just test`.

The package on crates.io has these tests too. In the unpacked crate, run `cargo test --all-features`: the tests need every feature. The Archive tests need Java, and `ERGO_AERON_ARCHIVE_JAR` set to an `aeron-all` jar of the same Aeron version.

| Group | Files |
| --- | --- |
| Client behaviour | `additions`, `api_surface`, `edge_cases`, `failed_connect` (Linux only), `lifecycle`, `non_ascii_paths`, `readonly_metadata`, `recording_position`, `soundness_regression`, `uri_settings` |
| What arrives when a consumer stalls, a network path drops or a publisher stops | `delivery` |
| Closing handles after the driver has gone | `recovery` |
| A service against drivers and Archives that are killed, frozen and stopped (Unix, needs `java`) | `failure_recovery` (the example of that name) |
| Archive (each starts a Java Archive: they need `java`, and build Aeron's jars with Gradle on first use) | `archive_edge_cases`, `authentication`, `non_blocking_recording` (the example of that name) |
| Driver extensions, and packet loss that a test chooses | `driver_extensions`, `targeted_loss` |
| Memory that a reserved assembler allocates | `assembler_allocation` |
| Idle strategies, chosen and read back in a crate that forbids `unsafe` | `idle_strategies` |
| Value APIs and ownership of callbacks | `client_value_apis`, `media_driver_value_apis`, `callback_ownership` |
| Thread-safety checks, also run under ThreadSanitizer by `just test-tsan` | `client_thread_safety`, `archive_thread_safety`, `media_driver_thread_safety`, `tsan_detection` (deliberate races, ignored in normal runs; `scripts/test-tsan.sh` requires TSan to report them) |
| Raw bindings | `sys_bindings` |
| Known faults in Aeron (ignored; `just check-upstream-faults` runs them) | `upstream_faults` |
| Book code | `book_snippets` holds the fragments the book includes |

CI runs these files in the Test, AddressSanitizer, ThreadSanitizer and Valgrind jobs ([`.github/workflows`](../../.github/workflows/README.md)).
