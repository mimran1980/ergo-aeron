#!/usr/bin/env bash
# Publish just the jar and the revision marker the Rust test helper checks.
set -euo pipefail
java -version
javac -version
tree=ergo-aeron-src/aeron
revision=$(git rev-parse "HEAD:$tree")
test "$(git -C "$tree" rev-parse HEAD)" = "$revision"
version=$(cat "$tree/version.txt")
jar=libs/aeron-all-$version.jar
marker=ergo-aeron-ready-$version
if [[ ! -s archive-jar/$jar || ! -f archive-jar/$marker ]] ||
    ! cmp -s <(printf %s "$revision") "archive-jar/$marker"; then
    (cd "$tree" && ./gradlew --no-daemon --max-workers=2 :aeron-samples:jar :aeron-archive:jar :aeron-all:build)
    mkdir -p archive-jar/libs
    cp "$tree/aeron-all/build/$jar" "archive-jar/$jar"
    printf %s "$revision" > "archive-jar/$marker"
fi
jar tf "archive-jar/$jar" | grep -Fx 'io/aeron/archive/ArchivingMediaDriver.class'
