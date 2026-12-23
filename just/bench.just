# Run all Criterion benchmarks
[group('bench')]
bench:
  cargo bench

# Preview every Linux IPC and per-call run without contacting AWS
[group('bench')]
bench-matrix-dry:
  /bin/bash scripts/x86-lab/test_lab.sh
  python3 -B scripts/x86-lab/test_matrix.py
  /bin/bash scripts/x86-lab/lab.sh --dry-run

# Run the matrix on two billable Spot instances and verify teardown
[group('bench')]
bench-matrix:
  /bin/bash scripts/x86-lab/lab.sh matrix

# Use clang, lld and llvm-ar with the same LLVM major version as rustc.

# Run the hot path benchmark with cross-language LTO on Linux
[group('bench')]
bench-lto:
  #!/usr/bin/env bash
  set -euo pipefail
  llvm=$(rustc -vV | sed -n 's/^LLVM version: \([0-9]*\).*/\1/p')
  export CC=clang-$llvm
  export RUSTFLAGS="-Ctarget-cpu=native -Clinker-plugin-lto -Clinker=clang-$llvm -Clink-arg=-fuse-ld=lld-$llvm"
  cargo bench -p ergo-aeron --bench hot_path

# Measure IPC throughput with the Java sample
[group('bench')]
benchmark-ipc-throughput-java:
  cd ./ergo-aeron-src/aeron; ./gradlew :aeron-all:build; cd -
  cd ./ergo-aeron-src/aeron; ./gradlew :aeron-samples:jar; cd -
  java -cp ./ergo-aeron-src/aeron/aeron-all/build/libs/aeron-all-{{aeron_version}}.jar:./ergo-aeron-src/aeron/aeron-samples/build/libs/aeron-samples-{{aeron_version}}.jar \
    --add-opens java.base/jdk.internal.misc=ALL-UNNAMED \
    -Daeron.dir=target/aeron \
    -Daeron.term.buffer.sparse.file=false \
    -Daeron.pre.touch.mapped.memory=true \
    -Daeron.threading.mode=DEDICATED \
    -Daeron.sender.idle.strategy=noop \
    -Daeron.receiver.idle.strategy=noop \
    -Daeron.conductor.idle.strategy=spin \
    -Dagrona.disable.bounds.checks=true \
    -Daeron.dir.delete.on.start=true \
    -Daeron.dir.delete.on.shutdown=true \
    -Daeron.print.configuration=true \
    -Daeron.sample.messageLength=32 \
    -Daeron.sample.idleStrategy=org.agrona.concurrent.NoOpIdleStrategy \
    io.aeron.samples.EmbeddedExclusiveIpcThroughput

# AERON_*_IDLE_STRATEGY takes Aeron's names: noop is NativeIdleStrategy::NoOp in Rust, spin is BusySpin.

# Measure IPC throughput with the Rust example
[group('bench')]
benchmark-ipc-throughput-rust:
  AERON_DIR_DELETE_ON_START=true \
  AERON_DIR_DELETE_ON_SHUTDOWN=true \
  AERON_PRINT_CONFIGURATION=true \
  AERON_THREADING_MODE=SHARED \
  AERON_CONDUCTOR_IDLE_STRATEGY=spin \
  AERON_SENDER_IDLE_STRATEGY=noop \
  AERON_RECEIVER_IDLE_STRATEGY=noop \
  AERON_TERM_BUFFER_SPARSE_FILE=false \
  cargo run --release --package ergo-aeron --features examples --example embedded_exclusive_ipc_throughput

# Run the Java embedded ping-pong benchmark
[group('bench')]
benchmark-embedded-ping-pong-java:
  cd ./ergo-aeron-src/aeron; ./gradlew :aeron-samples:jar; cd -
  java -cp ./ergo-aeron-src/aeron/aeron-all/build/libs/aeron-all-{{aeron_version}}.jar:./ergo-aeron-src/aeron/aeron-samples/build/libs/aeron-samples-{{aeron_version}}.jar \
    --add-opens java.base/jdk.internal.misc=ALL-UNNAMED \
    -Daeron.dir=target/aeron \
    -Daeron.term.buffer.sparse.file=false \
    -Daeron.pre.touch.mapped.memory=true \
    -Daeron.threading.mode=DEDICATED \
    -Daeron.sender.idle.strategy=noop \
    -Daeron.receiver.idle.strategy=noop \
    -Daeron.conductor.idle.strategy=spin \
    -Dagrona.disable.bounds.checks=true \
    -Daeron.dir.delete.on.start=true \
    -Daeron.dir.delete.on.shutdown=true \
    -Daeron.print.configuration=true \
    -Daeron.sample.messageLength=32 \
    -Daeron.sample.idleStrategy=org.agrona.concurrent.NoOpIdleStrategy \
    -Daeron.sample.exclusive.publications=false \
    -Daeron.sample.ping.channel=aeron:udp?endpoint=localhost:20123 \
    -Daeron.sample.pong.channel=aeron:udp?endpoint=localhost:20124 \
    io.aeron.samples.EmbeddedPingPong

# Run the Rust embedded ping-pong benchmark
[group('bench')]
benchmark-embedded-ping-pong-rust:
  AERON_DIR_DELETE_ON_START=true \
  AERON_DIR_DELETE_ON_SHUTDOWN=true \
  AERON_PRINT_CONFIGURATION=true \
  AERON_THREADING_MODE=DEDICATED \
  AERON_CONDUCTOR_IDLE_STRATEGY=spin \
  AERON_SENDER_IDLE_STRATEGY=noop \
  AERON_RECEIVER_IDLE_STRATEGY=noop \
  AERON_TERM_BUFFER_SPARSE_FILE=false \
  cargo run --release --package ergo-aeron --features examples --example embedded_ping_pong

# While it runs, attach the Time Profiler of Instruments to embedded_ping_pong. The entitlement allows that.
# To run longer, add for example `--messages 20000000`.

# Run the Rust embedded ping-pong benchmark signed and with symbols, for Instruments on macOS
[group('bench')]
[macos]
benchmark-embedded-ping-pong-rust-profiler *args:
  CARGO_PROFILE_RELEASE_DEBUG=line-tables-only \
  cargo build --release --package ergo-aeron --features examples --example embedded_ping_pong
  codesign --force --sign - --entitlements scripts/instruments.plist target/release/examples/embedded_ping_pong
  AERON_THREADING_MODE=DEDICATED \
  AERON_CONDUCTOR_IDLE_STRATEGY=spin \
  AERON_SENDER_IDLE_STRATEGY=noop \
  AERON_RECEIVER_IDLE_STRATEGY=noop \
  AERON_TERM_BUFFER_SPARSE_FILE=false \
  target/release/examples/embedded_ping_pong {{args}}

# Needs perf, and kernel.perf_event_paranoid at 2 or lower.

# Profile the Rust IPC throughput example for 10 seconds on Linux
[group('bench')]
[linux]
benchmark-ipc-throughput-rust-profiler:
  CARGO_PROFILE_RELEASE_DEBUG=line-tables-only \
  RUSTFLAGS="-Ctarget-cpu=native -Cforce-frame-pointers=yes" \
  cargo build --release --package ergo-aeron --features examples --example embedded_exclusive_ipc_throughput
  AERON_THREADING_MODE=SHARED \
  AERON_CONDUCTOR_IDLE_STRATEGY=spin \
  AERON_TERM_BUFFER_SPARSE_FILE=false \
  perf record --call-graph fp --output target/ipc-throughput.perf \
    timeout --preserve-status --signal=INT 10 target/release/examples/embedded_exclusive_ipc_throughput
  perf report --input target/ipc-throughput.perf
