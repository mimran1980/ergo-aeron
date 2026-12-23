#!/usr/bin/env bash
# Run after scripts/docker-examples.sh. Allow a cold JVM and both clients to start on a shared CI runner.
set -euo pipefail

driver=ticker-test-$$
# Only containers this run created, so a failed run never removes someone else's.
created=()
cleanup() {
    local status=$?
    (( ${#created[@]} )) || return 0
    if (( status != 0 )); then docker logs "${created[0]}" >&2 || true; fi
    docker rm -f "${created[@]}" >/dev/null
}
trap cleanup EXIT

shared=(-e AERON_DIR=/dev/shm/Aeron_Test -e 'AERON_ARCHIVE_CONTROL_CHANNEL=aeron:udp?endpoint=localhost:8010')
# A 64-byte frame leaves 32 bytes for data, so each price needs two fragments.
id=$(docker run -d --name "$driver" --ipc=shareable --shm-size=1g "${shared[@]}" \
    -e AERON_IPC_MTU_LENGTH=64 -e AERON_THREADING_MODE=SHARED -e AERON_ARCHIVE_THREADING_MODE=SHARED \
    -e AERON_ARCHIVE_DIR=/archive -e 'AERON_ARCHIVE_REPLICATION_CHANNEL=aeron:udp?endpoint=localhost:0' \
    aeron-media-driver)
created+=("$id")

for role in writer reader; do
    id=$(docker create --name "$driver-$role" --ipc="container:$driver" --network="container:$driver" \
        "${shared[@]}" -e 'AERON_ARCHIVE_CONTROL_RESPONSE_CHANNEL=aeron:udp?endpoint=localhost:0' \
        ticker-example "ticker_$role" --check)
    created+=("$id")
    timeout -k 10s 60s docker start -a "$id"
done

recorded=$(docker logs "$driver-writer" | grep -Ex 'recorded 1000 messages id=[0-9]+ position=[1-9][0-9]*')
docker logs "$driver-reader" | grep -Fx "replayed ${recorded#recorded }"

# A stream the Archive uses itself would deliver every price to the Archive too, one error each.
# ArchiveTool prints the Archive's error log and the driver's. Both must be empty.
errors=$(docker exec "$driver" java --add-opens java.base/jdk.internal.misc=ALL-UNNAMED -cp '/aeron/*' \
    io.aeron.archive.ArchiveTool /archive errors)
if (( $(grep -c '^0 distinct errors observed' <<<"$errors") != 2 )); then
    head -n 12 <<<"$errors" >&2
    exit 1
fi
echo 'no errors in the Archive or driver log'
