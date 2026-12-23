#!/usr/bin/env bash
# Download the Archive's jar for the bundled Aeron version, and write the revision marker the Rust test helper checks.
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
    mkdir -p archive-jar/libs
    curl -fsSL --retry 5 --retry-all-errors -o "archive-jar/$jar" \
        "https://repo1.maven.org/maven2/io/aeron/aeron-all/$version/aeron-all-$version.jar"
    printf %s "$revision" > "archive-jar/$marker"
fi
# The file names the version too, so an Aeron upgrade fails here until its checksum is in there.
(cd archive-jar/libs && shasum -a 256 -c "$OLDPWD/docker-samples/aeron-media-driver/aeron-all.sha256")
jar tf "archive-jar/$jar" | grep -Fx 'io/aeron/archive/ArchivingMediaDriver.class'
