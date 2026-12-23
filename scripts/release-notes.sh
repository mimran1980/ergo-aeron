#!/usr/bin/env bash
# Prints the CHANGELOG.md entries for VERSION, without their heading. Fails when the changelog has
# no such section or it is empty. The heading is "## 0.1.0" or "## 0.1.0 - 2026-12-21", with or
# without brackets around the version.
# Usage: release-notes.sh VERSION [CHANGELOG]
set -euo pipefail

version=${1:?usage: release-notes.sh VERSION [CHANGELOG]}
changelog=${2:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/CHANGELOG.md}

notes=$(awk -v v="$version" '
  /^## / {
    if (found) exit
    heading = $2
    gsub(/[][]/, "", heading)
    found = (heading == v)
    next
  }
  found { print }
' "$changelog" | sed '/./,$!d')

if [[ -z "$notes" ]]; then
  echo "$changelog has no entries under a \"## $version\" heading" >&2
  exit 1
fi
printf '%s\n' "$notes"
