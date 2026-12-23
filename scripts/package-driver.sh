#!/usr/bin/env bash
# Packs the driver programs that build-prebuilt.sh left in target/driver/<triple>/ into the archive
# `cargo binstall ergo-aeron-driver` downloads from the GitHub release, and prints its path.
# Usage: package-driver.sh TRIPLE [VERSION]
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
target=${1:?usage: package-driver.sh TRIPLE [VERSION]}
version=${2:-$(sed -n 's/^version = "\(.*\)"/\1/p' ergo-aeron-driver/Cargo.toml)}
test -n "$version"
dir=target/driver/$target
archive=target/driver/ergo-aeron-driver-$version-$target.tar.gz
for program in aeronmd media_driver aeron-stat; do
    [[ -x $dir/$program ]] || { echo "missing $dir/$program: run scripts/build-prebuilt.sh $target" >&2; exit 1; }
done
tar -czf "$archive" -C "$dir" aeronmd media_driver aeron-stat -C "$PWD" LICENSE-MIT LICENSE-APACHE
# Test the programs that a user unpacks from the release.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
tar -xzf "$archive" -C "$work"
expected=$(cat ergo-aeron-src/aeron/version.txt)
test -n "$expected"
for program in aeronmd media_driver; do
    "$work/$program" -v 2>&1 | grep -F "aeron version=$expected " >&2
done
"$work/aeron-stat" --help | grep -F 'Usage: aeron-stat' >&2
echo "$archive"
