set shell := ["bash", "-cu"]
export ERGO_AERON_SYS_FROM_SOURCE := "1"

aeron_version := `cat ergo-aeron-src/aeron/version.txt 2>/dev/null || echo "unknown"`

# List recipes by group
[group('help')]
default:
    @just --list --unsorted

import 'just/build.just'
import 'just/check.just'
import 'just/test.just'
import 'just/docs.just'
import 'just/bench.just'
import 'just/docker.just'
import 'just/aeron.just'
import 'just/regen.just'
