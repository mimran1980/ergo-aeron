# Build all workspace targets in debug mode
[group('build')]
build:
  cargo build --workspace --all-targets

# Build all workspace targets in release mode
[group('build')]
release:
  cargo build --workspace --all-targets --release

# Remove build output for the workspace and ticker example
[group('build')]
clean:
  rm -rf docker-samples/ticker-example/target
  cargo clean

[group('build')]
release-libs:
  cargo build --release --workspace

# Check offline IPC while Cargo verifies the packages in a separate target directory.
[group('build')]
check-packages scope="all":
  #!/usr/bin/env bash
  set -euo pipefail
  scope={{quote(scope)}}
  case "$scope" in
    linux) set -- --linux ;;
    all) set -- ;;
    *) echo "expected linux or all" >&2; exit 2 ;;
  esac
  # The first use installs what rust-toolchain.toml lists. Two at once would collide
  rustc --version
  (
    scripts/test-prebuilt.sh x86_64-unknown-linux-gnu
    scripts/test-prebuilt.sh x86_64-unknown-linux-musl
  ) &
  smoke=$!
  result=0
  scripts/package-check.sh "$@" || result=1
  wait "$smoke" || result=1
  exit "$result"
