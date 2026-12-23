#!/usr/bin/env bash
# Regenerates ergo-aeron-sys's bindings for a Linux target inside a pinned image, the only place
# Linux bindings may come from. Usage: tools/regen/regen-linux.sh ubuntu|alpine [linux/amd64|linux/arm64]
# ubuntu gives <arch>-unknown-linux-gnu, alpine <arch>-unknown-linux-musl; the platform defaults to the host's.
set -euo pipefail

image="${1:?usage: regen-linux.sh ubuntu|alpine [platform]}"
case "$image" in ubuntu | alpine) ;; *) echo "image must be ubuntu or alpine" >&2; exit 2 ;; esac
arch="$(uname -m)"
arch="${arch/x86_64/amd64}"
arch="${arch/aarch64/arm64}"
platform="${2:-linux/$arch}"

repo="$(cd "$(dirname "$0")/../.." && pwd)"
tag="ergo-aeron-regen-$image:${platform#linux/}"
docker build --platform "$platform" -t "$tag" -f "$repo/tools/regen/$image.Dockerfile" "$repo/tools/regen"
# The repo's own target/ keeps the container's build apart from the host's.
docker run --rm --platform "$platform" --user "$(id -u):$(id -g)" \
    -e ERGO_AERON_SYS_FROM_SOURCE=1 \
    -v "$repo:/repo" -w /repo -e HOME=/tmp -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" \
    -e CARGO_HOME=/repo/target/regen-cargo-home -e CARGO_TARGET_DIR="/repo/target/regen-$image-${platform#linux/}" \
    "$tag" cargo run -p ergo-aeron-regen
