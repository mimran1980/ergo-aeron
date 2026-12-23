#!/usr/bin/env bash
# Generate Aeron's archive C codecs with Java and Gradle into an empty folder; `just regen` calls it.
# Usage: gen-codecs.sh <aeron-src> <out-dir>
# Gradle writes into its tree, so it runs on a scratch copy; <aeron-src> is never touched.
set -euo pipefail
# An inherited CDPATH makes `cd` print the directory, doubling every $(cd … && pwd) below.
unset CDPATH
src=$(cd "$1" && pwd)
mkdir -p "$2"
out=$(cd "$2" && pwd)
if [ -n "$(ls -A "$out")" ]; then echo "out-dir $out is not empty" >&2; exit 1; fi
work=$(mktemp -d "${TMPDIR:-/tmp}/aeron-gen.XXXXXX")
# Absolute, so the trap still finds it after the cd below.
work=$(cd "$work" && pwd)
trap 'rm -rf "$work"' EXIT
tar -C "$src" --exclude=.git -cf - . | tar -C "$work" -xf -
cd "$work"
./gradlew -Dcodec.target.dir="$out" :aeron-archive:generateCCodecs --no-daemon --console=plain --quiet
count=$(find "$out" -type f -name '*.h' | wc -l)
if [ "$count" -eq 0 ]; then echo "Gradle wrote no codecs to $out" >&2; exit 1; fi
echo "$count codec headers in $out"
