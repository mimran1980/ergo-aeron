#!/usr/bin/env bash
# Prints a Markdown table of the 25 slowest tests in the JUnit report of `cargo nextest run --profile ci`
# (.config/nextest.toml writes it to target/nextest/ci/junit.xml), under the whole run's time.
# Usage: nextest-timings.sh JUNIT_XML
set -euo pipefail

junit=${1:?usage: nextest-timings.sh JUNIT_XML}

awk '/<testsuites / {
  match($0, / tests="[0-9]+"/); tests = substr($0, RSTART + 8, RLENGTH - 9)
  match($0, / time="[0-9.]+"/); seconds = substr($0, RSTART + 7, RLENGTH - 8)
  printf "%s tests in %s s\n\n", tests, seconds
}' "$junit"
echo "| seconds | test |"
echo "| ---: | --- |"
awk '
  /<testcase / {
    match($0, / name="[^"]*"/); name = substr($0, RSTART + 7, RLENGTH - 8)
    match($0, / classname="[^"]*"/); package = substr($0, RSTART + 12, RLENGTH - 13)
    match($0, / time="[0-9.]+"/); seconds = substr($0, RSTART + 7, RLENGTH - 8)
    printf "%s\t%s %s\n", seconds, package, name
  }
' "$junit" | sort -t "$(printf '\t')" -k1,1 -rn | awk -F '\t' 'NR <= 25 { printf "| %s | `%s` |\n", $1, $2 }'
