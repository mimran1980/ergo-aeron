# Check compilation, formatting and Clippy warnings
[group('check')]
check:
  cargo check --workspace --all-targets
  cargo fmt --all -- --check
  cargo clippy --all-targets --all-features --all -- --deny warnings
  cargo clippy --workspace -- --deny warnings
  cargo clippy -p ergo-aeron --features archive -- --deny warnings
  cargo clippy -p ergo-aeron --features media-driver -- --deny warnings
  just check-samples

# The samples are outside the workspace, so that they build as a user's own program does.

# Compile the Docker samples against this checkout
[group('check')]
check-samples:
  cargo check --manifest-path docker-samples/ticker-example/Cargo.toml --target-dir target/samples
  cargo check --manifest-path docker-samples/compat/compat-smoke/Cargo.toml --target-dir target/samples

# Dev dependencies enable archive and media-driver for tests. Run cargo-hack without them.
# The client crate requires client. Check archive and media-driver separately as well
# to ensure each enables client on its own. `just check` cannot find a warning that only one
# feature set has, because the other crates of the workspace switch more features on.

# Check each feature of ergo-aeron-sys and ergo-aeron in isolation, and fail on a warning
[group('check')]
check-features:
  #!/usr/bin/env bash
  set -euxo pipefail
  export RUSTFLAGS="-D warnings"
  cargo hack check --each-feature --no-dev-deps -p ergo-aeron-sys
  cargo hack check --each-feature --no-dev-deps --features client --exclude-no-default-features -p ergo-aeron
  cargo hack check --no-dev-deps --no-default-features --features archive -p ergo-aeron
  cargo hack check --no-dev-deps --no-default-features --features media-driver -p ergo-aeron

# Requires cargo-hack and cargo-minimal-versions.

# Check published crates with the oldest allowed direct dependencies
[group('check')]
check-minimal-versions:
  cargo minimal-versions check --direct --workspace --ignore-private --all-features

# Find duplicate and unused dependencies with nightly Cargo
[group('check')]
deps:
  cargo +"$(cat scripts/nightly)" tree --duplicate
  cargo +"$(cat scripts/nightly)" udeps

# Format the code and apply Clippy fixes, including the ticker example
[group('check')]
fix:
  cargo fmt --all
  cargo clippy --allow-dirty --allow-staged --fix --all-targets --all-features -- -W unused_imports -W clippy::all
  cargo clippy --allow-dirty --allow-staged --fix -- -W unused_imports -W clippy::all
  cargo fmt --all
  cd docker-samples/ticker-example && just fix

# Needs origin/main. A dropped fact is a README section, a setting or an outside link that no page names any more.

# Fail when a change drops a fact from the README, the book or the guides
[group('check')]
check-docs-kept base="origin/main":
  python3 -I scripts/check-rules.py docs {{base}}

[group('check')]
check-scripts:
  #!/usr/bin/env bash
  set -euo pipefail
  test -n "$(git ls-files '*.sh')"
  test -n "$(git ls-files '*.py')"
  git ls-files -z '*.sh' | xargs -0 shellcheck
  git ls-files -z '*.py' | xargs -0 python3 -I -c 'import pathlib,sys; [compile(pathlib.Path(p).read_bytes(), p, "exec") for p in sys.argv[1:]]'
  rustfmt --edition 2024 --check scripts/lto-probe/src/main.rs scripts/instructions/src/main.rs
  python3 -I scripts/check-rules.py guards
  python3 -I scripts/check-rules.py names
  python3 -I scripts/check-rules.py ci
  python3 -I scripts/check-rules.py blocking
  python3 -I scripts/check-rules.py changelog
  python3 -I scripts/test-ci.py
  bash scripts/test-valgrind-run.sh
  bash scripts/test-release-scripts.sh
  bash scripts/test-crash-logs.sh
  bash scripts/x86-lab/test_lab.sh
  python3 -B scripts/x86-lab/test_matrix.py

# Requires Linux and valgrind, which does not know every instruction of a `native` build.

# Fail when a call in a hot loop runs more instructions than Aeron's C API, or uses the heap
[group('check')]
check-instructions:
  RUSTFLAGS=-Ctarget-cpu=generic cargo run --release --manifest-path scripts/instructions/Cargo.toml

# Regenerate in a clean checkout so Git shows any stale files.
[group('check')]
check-generated target:
  #!/usr/bin/env bash
  set -euo pipefail
  target={{quote(target)}}
  git diff --quiet HEAD -- ergo-aeron-sys/src/bindings tools/regen/bindings ergo-aeron-sys/build/headers.manifest
  stamp=$(mktemp)
  trap 'rm -f "$stamp"' EXIT
  case "$target" in
    x86_64-unknown-linux-gnu) just regen-linux ubuntu linux/amd64 ;;
    aarch64-unknown-linux-gnu) just regen-linux ubuntu linux/arm64 ;;
    x86_64-unknown-linux-musl) just regen-linux alpine linux/amd64 ;;
    aarch64-apple-darwin | x86_64-pc-windows-msvc) cargo run -p ergo-aeron-regen ;;
    *) echo "unsupported target: $target" >&2; exit 1 ;;
  esac
  # A no-op or the wrong host would also leave Git clean.
  test "ergo-aeron-sys/src/bindings/$target/aeron.rs" -nt "$stamp"
  changes=$(git status --porcelain)
  if [[ -n $changes ]]; then echo "$changes" >&2; exit 1; fi

[group('check')]
check-codecs:
  #!/usr/bin/env bash
  set -euo pipefail
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  tools/gen-codecs.sh ergo-aeron-src/aeron "$work/codecs"
  diff -ru ergo-aeron-sys/codecs "$work/codecs"
