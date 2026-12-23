#!/usr/bin/env bash
# Builds the documentation of every published crate the way docs.rs does: nightly rustdoc, DOCS_RS=1, the
# features and targets of its [package.metadata.docs.rs], and cargo offline (the dependencies are fetched first,
# as docs.rs fetches them before its sandbox cuts the network). Needs nightly with those targets installed
# (`rustup +"$(cat scripts/nightly)" target add <target>`), cargo-docs-rs and jq.
# Fails if ergo-aeron-sys compiled Aeron instead of taking its docs.rs path, which needs no C toolchain.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
# docs.rs sets none of this crate's variables
unset ERGO_AERON_SYS_FROM_SOURCE
nightly=$(cat scripts/nightly)
target_dir=$(mktemp -d)
trap 'rm -rf "$target_dir"' EXIT

cargo fetch
mapfile -t crates < <(awk '!/^#/ && NF { print $1 }' scripts/publish-order.txt)
metadata=$(cargo metadata --offline --no-deps --format-version 1)
for crate in "${crates[@]}"; do
  echo "== $crate"
  has_lib=$(jq -r --arg crate "$crate" '.packages[] | select(.name == $crate) | [.targets[].kind[]] | any(. == "lib")' <<<"$metadata")
  # The targets docs.rs builds for the crate: the ones in its metadata, else cargo-docs-rs's default (an empty name)
  mapfile -t targets < <(jq -r --arg crate "$crate" '.packages[] | select(.name == $crate) | .metadata.docs.rs.targets // [] | .[]' <<<"$metadata")
  [[ ${#targets[@]} -gt 0 ]] || targets=("")
  for target in "${targets[@]}"; do
    echo "-- ${target:-default target}"
    if [[ "$has_lib" == true ]]; then
      cargo "+$nightly" docs-rs --offline --target-dir "$target_dir" -p "$crate" ${target:+--target "$target"}
    else
      # A binary crate: docs.rs documents its binaries
      DOCS_RS=1 RUSTDOCFLAGS="--cfg docsrs" CARGO_TARGET_DIR="$target_dir" cargo "+$nightly" doc --offline --no-deps -p "$crate" ${target:+--target "$target"}
    fi
  done
done

# Each build script run of ergo-aeron-sys (its directory name ends in a 16 digit hash) reports how it got Aeron.
mapfile -t outputs < <(find "$target_dir" -type f -path '*/debug/build/ergo-aeron-sys-????????????????/output')
[[ ${#outputs[@]} -gt 0 ]] || { echo "no ergo-aeron-sys build output under $target_dir" >&2; exit 1; }
for output in "${outputs[@]}"; do
  grep -Fq 'ERGO_AERON_SYS_BUILD=docs.rs' "$output" || {
    echo "ergo-aeron-sys built Aeron under DOCS_RS=1: $output does not report the docs.rs path" >&2
    exit 1
  }
done
echo "docs.rs builds passed for ${#crates[@]} crates"
