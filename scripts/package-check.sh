#!/usr/bin/env bash
# Packages every crate of publish-order.txt as `cargo publish` would, including cargo's
# verification build of each package, then prints the size of each .crate file: a warning above
# 8 MiB, a failure above 10 MiB (crates.io's upload limit). The crates are packaged together, so
# each resolves the others from this workspace and not from crates.io.
# PRs require all three Linux payloads. Dispatched CI and Release require all four.
set -euo pipefail
export ERGO_AERON_SYS_FROM_SOURCE=1

cd "$(dirname "${BASH_SOURCE[0]}")/.."
warn_bytes=$((8 * 1024 * 1024))
limit_bytes=$((10 * 1024 * 1024))
if [[ ${1:-} == --linux ]]; then
  scripts/check-prebuilt.sh ergo-aeron-sys-{x86_64-unknown-linux-gnu,x86_64-unknown-linux-musl,aarch64-unknown-linux-gnu}
  shift
else
  scripts/check-prebuilt.sh
fi

mapfile -t crates < <(awk '!/^#/ && NF { print $1 }' scripts/publish-order.txt)
(( ${#crates[@]} > 0 )) || { echo "empty package inventory" >&2; exit 1; }
names=$(printf '%s\n' "${crates[@]}" | jq -R . | jq -s -c .)
metadata=$(cargo metadata --no-deps --format-version 1)

# The list must be the workspace's publishable crates, each after the crates it depends on.
publishable=$(jq -r '[.packages[] | select(.publish == null) | .name] | sort | join(" ")' <<<"$metadata")
listed=$(printf '%s\n' "${crates[@]}" | sort | paste -sd' ' -)
if [[ "$publishable" != "$listed" ]]; then
  echo "scripts/publish-order.txt lists: $listed" >&2
  echo "the workspace publishes:        $publishable" >&2
  exit 1
fi
misordered=$(jq -r --argjson names "$names" '
  .packages[] | select(.name | IN($names[])) | .name as $package | ($names | index($package)) as $at
  | .dependencies[] | .name as $dep
  | select($dep != $package and ($names | index($dep)) != null and ($names | index($dep)) > $at)
  | "\($package) is listed before its dependency \($dep)"' <<<"$metadata")
if [[ -n "$misordered" ]]; then
  echo "$misordered" >&2
  exit 1
fi

packages=()
for crate in "${crates[@]}"; do
  packages+=(--package "$crate")
done

cargo package --allow-dirty "${packages[@]}" "$@"

package_dir=$(jq -r '.target_directory' <<<"$metadata")/package
sha=$(git rev-parse HEAD)
work=$(mktemp -d "$package_dir/verify.XXXXXX")
trap 'rm -rf "$work"' EXIT
too_big=0
for crate in "${crates[@]}"; do
  version=$(jq -r --arg n "$crate" '.packages[] | select(.name == $n) | .version' <<<"$metadata")
  bytes=$(wc -c <"$package_dir/$crate-$version.crate" | tr -d ' ')
  # Read the whole list: with pipefail, a grep that stops early would fail tar
  packed_files=$(tar -tzf "$package_dir/$crate-$version.crate")
  if ! grep -qx "$crate-$version/LICENSE-APACHE" <<<"$packed_files"; then
    echo "$crate: the package has no licence text" >&2
    exit 1
  fi
  if [[ $crate == ergo-aeron-sys-* && -d $crate/lib ]]; then
    tar -xzf "$package_dir/$crate-$version.crate" -C "$work"
    packed=$work/$crate-$version
    scripts/check-prebuilt.sh "$packed"
    for archive in "$crate"/lib/*.a; do
      cmp "$archive" "$packed/lib/${archive##*/}"
    done
    if [[ $(jq -r '.git.sha1' "$packed/.cargo_vcs_info.json") != "$sha" ]]; then
      echo "$crate: packaged commit does not match $sha" >&2
      exit 1
    fi
  fi
  printf '%-28s %9d bytes (%s MiB)\n' "$crate-$version" "$bytes" "$(awk -v b="$bytes" 'BEGIN { printf "%.2f", b / 1048576 }')"
  if [[ "$bytes" -gt "$limit_bytes" ]]; then
    echo "::error::$crate-$version.crate is over crates.io's 10 MiB limit" >&2
    too_big=1
  elif [[ "$bytes" -gt "$warn_bytes" ]]; then
    echo "::warning::$crate-$version.crate is over 8 MiB; crates.io refuses uploads over 10 MiB"
  fi
done
exit "$too_big"
