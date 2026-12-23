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
