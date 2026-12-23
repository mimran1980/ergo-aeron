#!/usr/bin/env bash
# Checks that the checked-out commit can be released and prints its version on stdout:
#   - the published crates (publish-order.txt) and code-gen share one version, <number>+aeron.<Aeron>,
#     with the Aeron version of ergo-aeron-src/aeron (a submodule, so it must be checked out),
#   - the published crates pin each other with =<number>: Cargo ignores what follows the +,
#   - CHANGELOG.md has a section for that version,
#   - the tag v<VERSION> does not exist on another commit,
#   - crates.io has no conflicting or yanked version.
# Needs cargo, jq, curl and git with an `origin` remote. Problems go to stderr, with a nonzero exit.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

mapfile -t crates < <(awk '!/^#/ && NF { print $1 }' scripts/publish-order.txt)
names=$(printf '%s\n' "${crates[@]}" | jq -R . | jq -s -c .)
metadata=$(cargo metadata --no-deps --format-version 1)

# The unpublished generator shares the release version.
release_versions=$(jq -c --argjson names "$names" '
  [.packages[] | select(.name == "ergo-aeron-code-gen" or (.name | IN($names[]))) | .version]' <<<"$metadata")
if [[ $(jq length <<<"$release_versions") -ne $((${#crates[@]} + 1)) ]]; then
  echo "the workspace must contain each crate in scripts/publish-order.txt and ergo-aeron-code-gen" >&2
  exit 1
fi

versions=$(jq -r 'unique | join(" ")' <<<"$release_versions")
if [[ "$versions" == *" "* ]]; then
  echo "the crates have different versions: $versions" >&2
  exit 1
fi
version=$versions

aeron=$(tr -d '[:space:]' <ergo-aeron-src/aeron/version.txt)
if [[ "$version" != *"+aeron.$aeron" ]]; then
  echo "version $version does not name the bundled Aeron: it must end in +aeron.$aeron" >&2
  exit 1
fi

# A crate's own dev-dependency on itself (for its features) has no version and is not published.
unpinned=$(jq -r --argjson names "$names" --arg v "=${version%%+*}" '
  .packages[] | select(.name | IN($names[])) | .name as $package
  | .dependencies[] | select(.name != $package and (.name | IN($names[])) and .req != $v)
  | "\($package) depends on \(.name) \(.req), not \($v)"' <<<"$metadata")
if [[ -n "$unpinned" ]]; then
  echo "internal dependencies must be pinned to the release version:" >&2
  echo "$unpinned" >&2
  exit 1
fi

scripts/release-notes.sh "$version" >/dev/null

sha=$(git rev-parse HEAD)
tag_sha=$(git ls-remote origin "refs/tags/v$version" "refs/tags/v$version^{}" | tail -1 | cut -f1)
if [[ -n "$tag_sha" && "$tag_sha" != "$sha" ]]; then
  echo "tag v$version already exists on $tag_sha, not on this commit ($sha)" >&2
  exit 1
fi

# An exact match can resume. The publish job checks the packaged commit.
for crate in "${crates[@]}"; do
  status=0
  scripts/crate-published.sh "$crate" "$version" || status=$?
  case $status in
    0|1) ;;
    3) echo "$crate $version is yanked on crates.io. Raise the crate number." >&2; exit 1 ;;
    *) exit 1 ;;
  esac
done

echo "$version"
