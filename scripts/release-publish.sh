#!/usr/bin/env bash
# Publishes the crates of publish-order.txt at VERSION to crates.io, each verified by cargo
# before upload and each after the crates it depends on. A crate whose exact version is already
# in the index is skipped only when its packaged commit is SHA, so a run that stopped part-way is
# finished by running this again, and a version published from another commit or yanked stops it.
# Needs CARGO_REGISTRY_TOKEN, cargo, jq, curl and tar.
# Usage: release-publish.sh VERSION SHA
set -euo pipefail
export ERGO_AERON_SYS_FROM_SOURCE=1

version=${1:?usage: release-publish.sh VERSION SHA}
sha=${2:?usage: release-publish.sh VERSION SHA}
publish_log=$(mktemp)
trap 'rm -f "$publish_log"' EXIT
cd "$(dirname "${BASH_SOURCE[0]}")/.."

scripts/check-prebuilt.sh

# The commit cargo recorded in the published .crate (.cargo_vcs_info.json), empty if none.
published_sha() {
  local name=$1
  curl --silent --show-error --fail --location --retry 3 \
    "https://static.crates.io/crates/$name/$name-$version.crate" |
    tar -xzO "$name-$version/.cargo_vcs_info.json" | jq -r '.git.sha1 // empty'
}

# Cargo returns once its upload is accepted; the next crate resolves this one through the index.
wait_until_visible() {
  local name=$1 attempt
  for attempt in $(seq 1 60); do
    if scripts/crate-published.sh "$name" "$version"; then
      return 0
    elif [[ $? -ne 1 ]]; then
      return 1
    fi
    echo "waiting for $name $version to appear in the index ($attempt/60)"
    sleep 10
  done
  echo "$name $version is not in the index after 10 minutes" >&2
  return 1
}

while read -r crate; do
  status=0
  scripts/crate-published.sh "$crate" "$version" || status=$?
  case $status in
    0)
      packaged=$(published_sha "$crate") || packaged=""
      if [[ "$packaged" != "$sha" ]]; then
        echo "$crate $version is on crates.io from commit '${packaged:-unknown}', not $sha" >&2
        exit 1
      fi
      echo "$crate $version is already published from $sha, skipping"
      continue
      ;;
    1) ;;
    3)
      echo "$crate $version is yanked on crates.io; release a new version" >&2
      exit 1
      ;;
    *) exit 1 ;;
  esac
  args=(--package "$crate")
  # Cargo records the checkout SHA alongside the dirty flag for staged libraries.
  if [[ $crate == ergo-aeron-sys-* ]]; then args+=(--allow-dirty); fi
  echo "publishing $crate $version"
  # crates.io takes 5 new crates at once, then 1 every 10 minutes (HTTP 429), and the first release has 8.
  for attempt in 1 2 3 4; do
    if cargo publish "${args[@]}" </dev/null 2>&1 | tee "$publish_log"; then break; fi
    if (( attempt == 4 )) || ! grep -q "status 429" "$publish_log"; then exit 1; fi
    echo "crates.io rate limit; retrying $crate in 11 minutes"
    sleep 660
    # The 429 may have come from cargo's index poll after a successful upload.
    if scripts/crate-published.sh "$crate" "$version"; then
      [[ $(published_sha "$crate") == "$sha" ]] || { echo "$crate $version is on crates.io from another commit" >&2; exit 1; }
      break
    fi
  done
  wait_until_visible "$crate"
done < <(awk '!/^#/ && NF' scripts/publish-order.txt)
