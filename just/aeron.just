# Start the Java media driver with an Archive
[group('aeron')]
run-aeron-archive-driver:
    cd ./ergo-aeron-src/aeron && ./gradlew :aeron-all:shadowJar
    java \
      --add-opens java.base/jdk.internal.misc=ALL-UNNAMED \
      -cp ./ergo-aeron-src/aeron/aeron-all/build/libs/aeron-all-{{aeron_version}}.jar \
      -Daeron.dir=target/aeron \
      -Daeron.archive.dir=target/aeron/archive \
      -Daeron.event.log=all \
      -Daeron.event.archive.log=all \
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
      -Daeron.archive.control.channel=aeron:udp?endpoint=localhost:8010 \
      -Daeron.archive.replication.channel=aeron:udp?endpoint=localhost:0 \
      -Daeron.archive.control.response.channel=aeron:udp?endpoint=localhost:0 \
      io.aeron.archive.ArchivingMediaDriver

# Connect from a second terminal while run-aeron-archive-driver is running
[group('aeron')]
archive-connect:
    AERON_DIR="$PWD/target/aeron" cargo run -p ergo-aeron --features archive --example archive_connect

# AERON_*_IDLE_STRATEGY takes Aeron's names: noop is NativeIdleStrategy::NoOp in Rust, spin is BusySpin.

# Start the Rust media driver
[group('aeron')]
run-aeron-media-driver-rust:
    AERON_DIR_DELETE_ON_START=true \
    AERON_DIR_DELETE_ON_SHUTDOWN=true \
    AERON_PRINT_CONFIGURATION=true \
    AERON_THREADING_MODE=DEDICATED \
    AERON_CONDUCTOR_IDLE_STRATEGY=spin \
    AERON_SENDER_IDLE_STRATEGY=noop \
    AERON_RECEIVER_IDLE_STRATEGY=noop \
    AERON_DIR=target/aeron \
    AERON_TERM_BUFFER_SPARSE_FILE=false \
    cargo run --release --package ergo-aeron-driver --bin media_driver

# Run an ArchiveTool action on an archive directory
[group('aeron')]
aeron-archive-tool dir action:
  java --add-opens java.base/jdk.internal.misc=ALL-UNNAMED -cp ./ergo-aeron-src/aeron/aeron-all/build/libs/aeron-all-*.jar io.aeron.archive.ArchiveTool {{dir}} {{action}}

# Read driver identity, counters, errors and loss
[group('aeron')]
aeron-stat dir=env('AERON_DIR', 'target/aeron'):
  cargo run -p ergo-aeron-driver --bin aeron-stat -- {{quote(dir)}}

# It only reads, and `--safe` refuses the rest. Without DIR it looks where a client does: AERON_DIR, or else Aeron's default.

# Open the terminal view of ergo-aeron-tools on the media driver in DIR
[group('aeron')]
monitor dir='':
  #!/usr/bin/env bash
  set -euo pipefail
  dir={{quote(dir)}}
  if ! command -v ergo-aeron-tools >/dev/null; then
    echo "ergo-aeron-tools is not installed. To compile it and put it in Cargo's bin directory, run" >&2
    echo "    just install-monitor" >&2
    echo "It runs this, which needs Rust 1.99 or later:" >&2
    echo "    cargo install --locked ergo-aeron-tools" >&2
    echo "To download it instead: https://github.com/mimran1980/ergon/releases" >&2
    exit 1
  fi
  exec ergo-aeron-tools --safe ${dir:+--aeron-dir "$dir"}

# Outside this checkout, whose rust-toolchain.toml pins an older Rust. Unset, so that it links the prebuilt Aeron.

# Install ergo-aeron-tools with your default Rust, for `just monitor`
[group('aeron')]
install-monitor:
  cd "$HOME" && env -u ERGO_AERON_SYS_FROM_SOURCE cargo install --locked ergo-aeron-tools
