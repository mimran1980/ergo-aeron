#!/usr/bin/env bash
# Cargo exits successfully when a libtest filter matches nothing.
set -euo pipefail
log=$(mktemp)
trap 'rm -f "$log"' EXIT
"$@" | tee "$log"
if ! awk '
    BEGIN { escape = sprintf("%c", 27) }
    { gsub(escape "\\[[0-9;]*m", "") }
    /^test result: ok\. [1-9][0-9]* passed/ { passed = 1 }
    END { exit !passed }
' "$log"; then
    echo "No passing tests: $*" >&2
    exit 1
fi
