#!/usr/bin/env bash
set -eu

# Only the name changes. Paths and channel values can include spaces, capitals and underscores.
for name in "${!AERON_@}"; do
    property=$(printf '%s' "$name" | tr '[:upper:]_' '[:lower:].')
    set -- "$@" "-D$property=${!name}"
done
exec java -Xmx512m -cp '/aeron/*' --add-opens java.base/jdk.internal.misc=ALL-UNNAMED \
    "$@" io.aeron.archive.ArchivingMediaDriver
