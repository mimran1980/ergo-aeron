# Requires Java 17 or later. Use `just regen no` to leave the wrappers unchanged.

# Regenerate C codecs, host bindings, the header manifest and Rust wrappers
[group('regen')]
regen wrappers="yes":
    #!/usr/bin/env bash
    set -euo pipefail
    # Staged beside the target so both renames stay on one filesystem; the old codecs go only after the swap.
    tmp=$(mktemp -d ergo-aeron-sys/.codecs.XXXXXX)
    # A backup that could not be restored is kept, never cleaned up.
    trap 'if [ -e "$tmp/old" ]; then echo "previous codecs kept in $tmp/old" >&2; else rm -rf "$tmp"; fi' EXIT
    tools/gen-codecs.sh ergo-aeron-src/aeron "$tmp/codecs"
    if [ -e ergo-aeron-sys/codecs ]; then mv ergo-aeron-sys/codecs "$tmp/old"; fi
    if ! mv "$tmp/codecs" ergo-aeron-sys/codecs; then
        if [ -e "$tmp/old" ]; then mv "$tmp/old" ergo-aeron-sys/codecs; fi
        exit 1
    fi
    rm -rf "$tmp"
    cargo run -p ergo-aeron-regen
    if [ "{{wrappers}}" = yes ]; then cargo run -p ergo-aeron-regen -- --wrappers; fi

# Regenerate Linux bindings in Ubuntu (GNU) or Alpine (musl) on the chosen platform
[group('regen')]
regen-linux image="ubuntu" platform="":
    tools/regen/regen-linux.sh {{image}} {{platform}}

# Only macOS can regenerate the Mac bindings and then the wrappers for all targets.

# Regenerate codecs and bindings for all supported Linux targets and finish on macOS
[group('regen')]
regen-all:
    #!/usr/bin/env bash
    set -euo pipefail
    just regen no
    just regen-linux ubuntu linux/amd64
    just regen-linux ubuntu linux/arm64
    just regen-linux alpine linux/amd64
    if [ "$(uname -s)" != Darwin ]; then
        echo "aarch64-apple-darwin bindings and the wrappers are not regenerated here: run 'just regen' on a Mac" >&2
        exit 0
    fi
    cargo run -p ergo-aeron-regen -- --wrappers
    echo "x86_64-pc-windows-msvc bindings are not regenerated here: take the 'bindings' artifact of the Windows workflow" >&2

# Show the Aeron submodule version, commit and branch
[group('regen')]
show-aeron-version:
    set -euo pipefail
    for DIR in ergo-aeron-src/aeron; do \
      ( cd $DIR; \
        BR=$(git branch --show-current || echo detached); \
        CM=$(git rev-parse --short HEAD); \
        DESC=$(git describe --tags --always --dirty 2>/dev/null || echo "$CM"); \
        echo "$DIR => $DESC ($CM) branch=$BR"; \
      ); \
    done

# Switch Aeron to a tag, branch or commit and run regen-all
[group('regen')]
update-aeron-version version:
    #!/usr/bin/env bash
    set -euo pipefail
    RAW="{{version}}"
    TARGET=${RAW#refs/}
    TARGET=${TARGET#tags/}
    echo "Updating Aeron submodules to tag/branch/commit input='${RAW}' normalised='${TARGET}'"
    for DIR in ergo-aeron-src/aeron; do
      echo "-- $DIR"
      (
        cd "$DIR"
        git fetch --tags --prune origin >/dev/null 2>&1 || true
        MODE=""; REF=""
        if git show-ref --verify --quiet "refs/tags/$TARGET"; then
          MODE=tag; REF="tags/$TARGET"
        elif git show-ref --verify --quiet "refs/heads/$TARGET"; then
          MODE=branch; REF="$TARGET"
        elif git rev-parse --verify --quiet "$TARGET^{commit}" >/dev/null 2>&1; then
          MODE=commit; REF="$TARGET"
        else
          echo "ERROR: Cannot resolve '$TARGET' as tag, branch, or commit in $DIR" >&2; exit 1
        fi
        case "$MODE" in
          tag)
            COMMIT=$(git rev-list -n1 "$REF"); LOCAL_BRANCH="aeron-$TARGET"; git checkout -B "$LOCAL_BRANCH" "$COMMIT" >/dev/null ;;
          branch)
            git checkout "$REF" >/dev/null; git pull --ff-only || true; COMMIT=$(git rev-parse HEAD) ;;
          commit)
            COMMIT=$(git rev-parse "$REF"); LOCAL_BRANCH="aeron-${COMMIT:0:8}"; git checkout -B "$LOCAL_BRANCH" "$COMMIT" >/dev/null ;;
        esac
        SHORT=$(git rev-parse --short "$COMMIT")
        DESC=$(git describe --tags --exact-match "$COMMIT" 2>/dev/null || git describe --tags --always "$COMMIT" 2>/dev/null || echo "$SHORT")
        echo "   Mode=$MODE Commit=$SHORT Describe=$DESC Branch=$(git branch --show-current || echo detached)"
      ) || exit 1
    done
    just regen-all

# Update Aeron to the latest release tag on GitHub and run regen-all
[group('regen')]
update-to-latest-aeron-version:
    just update-aeron-version `curl -s https://api.github.com/repos/real-logic/aeron/releases | grep '"tag_name"' | head -1 | cut -d '"' -f4`
