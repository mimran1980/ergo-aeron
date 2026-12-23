#!/usr/bin/env bash
# Builds the Docker examples from the repository root, with the Aeron submodule checked out.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
docker build -t aeron-media-driver --build-arg "AERON_VERSION=$(tr -d '[:space:]' < ergo-aeron-src/aeron/version.txt)" \
    docker-samples/aeron-media-driver
docker build -t ticker-example -f docker-samples/ticker-example/Dockerfile .
