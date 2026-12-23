#!/usr/bin/env bash
# Create or resume the GitHub release from the archives downloaded by the release job.
set -euo pipefail

# A tag made since verification (or on a re-run) must still be this commit: GitHub
# ignores --target when the tag already exists.
if tagged=$(gh api "repos/$GH_REPO/commits/v$VERSION" --jq .sha 2>/dev/null); then
  if [[ "$tagged" != "$SHA" ]]; then
    echo "::error::tag v$VERSION points at $tagged, not the verified $SHA"
    exit 1
  fi
fi
# The archives are named for the tag `cargo binstall` looks for: v<version>.
archives=(driver-archives/ergo-aeron-driver-"$VERSION"-*.tar.gz)
if [[ ${#archives[@]} -ne 4 ]]; then
  echo "::error::expected 4 driver archives for $VERSION, found ${#archives[@]}"
  exit 1
fi

if release=$(gh release view "v$VERSION" --json isDraft,targetCommitish 2>/dev/null); then
  draft=$(jq -r '.isDraft' <<<"$release")
  target=$(jq -r '.targetCommitish' <<<"$release")
  if [[ "$draft" == true && "$target" != "$SHA" ]]; then
    echo "::error::draft v$VERSION targets $target, expected $SHA"
    exit 1
  fi
  gh release upload "v$VERSION" "${archives[@]}" --clobber
  if [[ "$draft" == true ]]; then
    gh release edit "v$VERSION" --draft=false
  fi
  exit 0
fi

scripts/release-notes.sh "$VERSION" > "$RUNNER_TEMP/notes.md"
flags=(--target "$SHA" --title "v$VERSION" --notes-file "$RUNNER_TEMP/notes.md")
if [[ "$VERSION" == *-* ]]; then flags+=(--prerelease); fi
gh release create "v$VERSION" "${flags[@]}" "${archives[@]}"
