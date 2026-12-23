#!/usr/bin/env bash
# Prints a Markdown table of the 25 slowest test binaries (and doctest groups) in the output of
# `cargo test`, from the "finished in Ns" line libtest prints for each.
# Usage: test-timings.sh LOG
set -euo pipefail

log=${1:?usage: test-timings.sh LOG}

echo "| seconds | test binary |"
echo "| ---: | --- |"
awk '
  BEGIN { escape = sprintf("%c", 27) }
  { gsub(escape "\\[[0-9;]*m", "") }
  /^ *(Running|Doc-tests) / { name = $0; sub(/^ */, "", name) }
  name && /^test result:/ && match($0, /finished in [0-9.]+s/) {
    printf "%s\t%s\n", substr($0, RSTART + 12, RLENGTH - 13), name
    name = ""
    rows++
  }
  END { if (!rows) { print "no test timings found" > "/dev/stderr"; exit 1 } }
' "$log" | sort -t "$(printf '\t')" -k1,1 -rn | awk -F '\t' 'NR <= 25 { printf "| %s | `%s` |\n", $1, $2 }'
