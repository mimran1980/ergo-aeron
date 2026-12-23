# Linux IPC benchmark

Run `just bench-matrix-dry` from the repository root for the offline tests and schedule.
With the Aeron submodule checked out and AWS SSO signed in, `just bench-matrix` starts
two billable c7a.2xlarge Spot instances in one zone of `eu-south-2`.
Set `LAB_ZONE` to select a zone and `LAB_RESULTS_ROOT` to choose the output directory.

Each host runs the whole experiment independently. CPUs 0 and 1 handle interrupts
and client threads. Ping, pong and the shared driver use CPUs 2, 3 and 4.
CPU 5 runs osnoise to detect host gaps. The lab checks kernel isolation before
installing LLVM. It checks device interrupts on CPUs 2 to 4, timer counts,
page mappings, release settings and named inlines before accepting results.

| Build | Peer | Aeron archive |
| --- | --- | --- |
| c | Clang | native |
| c-lto | Clang with full LTO | LLVM bitcode |
| rust | Rust with fat LTO | native |
| cross | Rust with cross-language LTO | LLVM bitcode |

Each build uses both 4 KiB tmpfs and 2 MiB hugetlbfs pages. Eight repetitions rotate
the starting arm. The control repeats the same rust-ipc executable on tmpfs in
alternating order. The flags, clock cost and per-run spread appear with the results.
Treat each shared-host maximum as an observation. A coincident kernel event alone
cannot prove the cause.

Read `table.md` under `target/x86lab/results/<stamp>/` or the chosen results root.
The Mac acknowledges each run before the next starts. Rebuild the report with
`python3 scripts/x86-lab/matrix.py --pool <stamp-dir>/node-*/after-matrix/results`.
The lab retries an invalid run once and stops the host after three failed
attempts. The table lists both attempts and counts only valid runs.
An incomplete sitting returns an error and keeps its partial tables. Each valid run
has a trace, counters, a Spot notice check and a histogram. IPC runs also record
the 16 worst samples in `run.json`.

The launcher starts teardown after 82 minutes at the latest. Each instance has
a separate two-hour shutdown timer. If verification fails, retry
`scripts/x86-lab/lab.sh teardown <stamp>` in the same region.
