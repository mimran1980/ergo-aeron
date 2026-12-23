#!/usr/bin/env bash
# Exit status 0 when crates.io's sparse index lists NAME at VERSION, 1 when it does not (the crate
# may not exist yet), 2 when the index cannot be read, 3 when VERSION is listed but yanked,
# 4 when the crate number is taken with different build metadata.
# Usage: crate-published.sh NAME VERSION
set -euo pipefail

name=${1:?usage: crate-published.sh NAME VERSION}
version=${2:?usage: crate-published.sh NAME VERSION}

# https://doc.rust-lang.org/cargo/reference/registry-index.html#index-files
case ${#name} in
  1) path=1/$name ;;
  2) path=2/$name ;;
  3) path=3/${name:0:1}/$name ;;
  *) path=${name:0:2}/${name:2:2}/$name ;;
esac

body=$(mktemp)
trap 'rm -f "$body"' EXIT
code=$(curl --silent --show-error --retry 3 --output "$body" --write-out '%{http_code}' \
  "https://index.crates.io/$path") || exit 2
case $code in
  200)
    # crates.io reserves the number even if the version was yanked.
    entry=$(jq -r --arg number "${version%%+*}" '
      select((.vers | split("+")[0]) == $number) | [.vers, .yanked] | @tsv' "$body") || exit 2
    [[ -n "$entry" ]] || exit 1
    read -r listed yanked <<<"$entry"
    if [[ "$listed" != "$version" ]]; then
      echo "$name $listed already uses this crate number on crates.io. Raise the crate number." >&2
      exit 4
    fi
    [[ "$yanked" != true ]] || exit 3
    exit 0 ;;
  404) exit 1 ;;
  *)
    echo "crates.io index returned HTTP $code for $name" >&2
    exit 2
    ;;
esac
