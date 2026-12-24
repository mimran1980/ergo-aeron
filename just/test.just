# Run the same default and all-feature suites as CI
[group('test')]
test: test-default test-generators test-doc test-sbe test-all-features

[group('test')]
test-default:
  cargo test --workspace --exclude ergo-aeron-code-gen --exclude ergo-aeron-regen --all-targets \
    --features ergo-aeron/internals -- --nocapture

[group('test')]
test-generators:
  cargo test -p ergo-aeron-code-gen -p ergo-aeron-regen --all-targets -- --nocapture

[group('test')]
test-doc:
  cargo test --workspace --doc -- --nocapture
  cargo test -p ergo-aeron --features internals --doc ownership_contracts -- --nocapture

# Its rust-toolchain.toml has the newer Rust that ergo-sbe needs. rustup installs it on first use.

# Test the SBE sample of the book
[group('test')]
test-sbe:
  cd samples/sbe && cargo fmt --check && cargo test --target-dir ../../target/samples

[group('test')]
test-all-features:
  cargo test --workspace --all-targets --all-features -- --nocapture

[group('test')]
test-strict:
  cargo test -p ergo-aeron --features strict-lifecycle,internals --lib -- --nocapture

[group('test')]
test-lto:
  #!/usr/bin/env bash
  set -euo pipefail
  llvm=$(rustc -vV | sed -n 's/^LLVM version: \([0-9]*\).*/\1/p')
  export CC=clang-$llvm
  # A named CPU, as docs/cross-language-lto.md says. With `native`, Clang and rustc can disagree about a new one
  case $(uname -m) in x86_64) cpu=x86-64-v3 ;; *) cpu=neoverse-n1 ;; esac
  lto="-Ctarget-cpu=$cpu -Clinker-plugin-lto -Clinker=clang-$llvm -Clink-arg=-fuse-ld=lld-$llvm"
  RUSTFLAGS="$lto" cargo test -p ergo-aeron --features internals --lib -- --nocapture
  # The C call should disappear only when the linker can inline it into Rust.
  build=(cargo build --release --manifest-path scripts/lto-probe/Cargo.toml)
  probe="${CARGO_TARGET_DIR:-scripts/lto-probe/target}/release/lto-probe"
  RUSTFLAGS=-Ctarget-cpu=$cpu "${build[@]}"
  nm "$probe" | grep ' aeron_buffer_claim_abort$'
  RUSTFLAGS="$lto" "${build[@]}"
  symbols=$(nm "$probe")
  grep abort_probe <<< "$symbols"
  if grep ' aeron_buffer_claim_abort$' <<< "$symbols"; then echo "abort was not inlined" >&2; exit 1; fi

# scripts/test-fast-skips.txt lists the tests that need Java. The missing jar directory
# makes any unlisted Java test fail.

# Run tests that need no Java Archive
[group('test')]
test-fast:
  #!/usr/bin/env bash
  set -euo pipefail
  export ERGO_AERON_TEST_JAR_DIR=/nonexistent
  skips=()
  while read -r name; do skips+=(--skip "$name"); done < <(grep -v '^#' scripts/test-fast-skips.txt)
  cargo test --workspace --exclude ergo-aeron --features ergo-aeron-sys/archive,ergo-aeron-sys/media-driver -- --nocapture
  cargo test -p ergo-aeron --features internals --tests -- --nocapture "${skips[@]}"
  cargo test -p ergo-aeron --features media-driver --example hugepages -- --nocapture
  cargo test -p ergo-aeron --doc -- "${skips[@]}"

# The ci profile in .config/nextest.toml runs Aeron tests one at a time.

# Run tests with nextest, run benches with Cargo and list the 25 slowest tests
[group('test')]
test-nextest:
  cargo nextest run --profile ci --workspace --features ergo-aeron/internals --lib --bins --tests --examples
  cargo test --workspace --benches -- --nocapture
  bash scripts/nextest-timings.sh target/nextest/ci/junit.xml

# Requires cargo-nextest and the Aeron build tools.

# Run client tests with Aeron C assertions and bounds checks enabled
[group('test')]
test-debug-c:
  #!/usr/bin/env bash
  set -euo pipefail
  export ERGO_AERON_SYS_C_DEBUG=1
  export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target/debug-c}"
  cargo test -p ergo-aeron --features internals --lib --tests -- --nocapture
  for cache in "$CARGO_TARGET_DIR"/debug/build/ergo-aeron-sys-*/out/build/CMakeCache.txt; do
    grep -qx 'CMAKE_BUILD_TYPE:STRING=Debug' "$cache" || { echo "$cache is missing or not Debug" >&2; exit 1; }
  done

# Run client tests with AddressSanitizer and UndefinedBehaviorSanitizer
[group('test')]
test-asan:
  bash scripts/test-asan.sh

# Requires rust-src and Clang's sanitiser runtime.

# Check Rust and C code for data races with ThreadSanitizer
[group('test')]
test-tsan:
  bash scripts/test-tsan.sh

# Each test runs on its own, so that a crash in one does not hide the others, and for 5 minutes at most.
# Needs Java. Each log is in target/upstream-faults/.

# Run the ignored tests of known Aeron faults and list those that now pass
[group('test')]
check-upstream-faults:
  #!/usr/bin/env python3
  import os, pathlib, re, signal, subprocess, sys
  out = pathlib.Path("target/upstream-faults")
  out.mkdir(parents=True, exist_ok=True)
  cargo = ["cargo", "test", "-q", "-p", "ergo-aeron", "--test", "upstream_faults"]
  subprocess.run([*cargo, "--no-run"], check=True)
  listing = subprocess.run([*cargo, "--", "--ignored", "--list"], check=True, capture_output=True, text=True).stdout
  names = re.findall(r"^(.+): test$", listing, re.M)
  if not names:
      sys.exit("upstream_faults has no ignored tests")
  failing, passing = [], []
  for name in names:
      print("running", name, flush=True)
      log = out / f"{name}.log"
      with log.open("w") as file:
          # A group of its own, to end the Java and the driver that a crashed test leaves behind
          test = subprocess.Popen([*cargo, "--", "--ignored", "--exact", name],
                                  stdout=file, stderr=subprocess.STDOUT, start_new_session=True)
          try:
              test.wait(300)
          except subprocess.TimeoutExpired:
              file.write("\nstopped after 300 s\n")
          finally:
              try:
                  os.killpg(test.pid, signal.SIGKILL)
              except ProcessLookupError:
                  pass
              test.wait()
      passed = test.returncode == 0 and re.search(r"^test result: ok\. 1 passed", log.read_text(), re.M)
      (passing if passed else failing).append(name)
  print(f"\nStill failing (read each log in {out}: it must fail for the reason its test gives):")
  print("\n".join(f"  {name}" for name in failing) or "  none")
  print("Now passing (remove the #[ignore] and follow the TODO):")
  print("\n".join(f"  {name}" for name in passing) or "  none")

# Examples: `just mdc-loss-run 120 10 0.10`, `just mdc-loss-run 120 10 1.0 127.0.0.1`,
# `just mdc-loss-run 120 10 0.10 '' 0` (no loopback PF workaround).

# Simulate packet loss on port 32930 for MDC diagnostics on macOS
[group('test')]
mdc-loss-run duration='180' report_interval='30' loss='0.10' host='' force_lo0='1':
  #!/usr/bin/env bash
  set -euo pipefail
  if [[ "$(uname)" != "Darwin" ]]; then
    echo "mdc-loss-run is macOS-only"
    exit 1
  fi

  HOST="{{host}}"
  if [[ -z "$HOST" ]]; then
    HOST="$(ipconfig getifaddr en0 2>/dev/null || true)"
  fi
  if [[ -z "$HOST" ]]; then
    HOST="$(ipconfig getifaddr en1 2>/dev/null || true)"
  fi
  if [[ -z "$HOST" ]]; then
    HOST="127.0.0.1"
  fi
  echo "Using MDC host: $HOST"
  ROUTE_IF="$(route -n get "$HOST" 2>/dev/null | awk '/interface:/{print $2; exit}')"
  echo "Route interface for $HOST: ${ROUTE_IF:-unknown}"

  PF_MAIN_TMP=""
  LOADED_MAIN_PF=0

  cleanup() {
    sudo pfctl -a com.apple/ergo-aeron-mdc-loss -F all || true
    sudo dnctl -q flush || true
    if [[ "$LOADED_MAIN_PF" == "1" ]]; then
      sudo pfctl -f /etc/pf.conf || true
    fi
    if [[ -n "$PF_MAIN_TMP" ]] && [[ -f "$PF_MAIN_TMP" ]]; then
      rm -f "$PF_MAIN_TMP" || true
    fi
  }
  trap cleanup EXIT INT TERM

  if [[ "${ROUTE_IF:-}" == "lo0" ]] && [[ "{{force_lo0}}" == "0" ]]; then
    echo "Route to $HOST uses lo0 and force_lo0=0."
    echo "PF on default macOS rules typically skips lo0, so no loss will be observed."
    echo "Re-run with force_lo0=1 or choose a non-local destination host."
    exit 2
  fi

  sudo pfctl -E
  if [[ "${ROUTE_IF:-}" == "lo0" ]]; then

    PF_MAIN_TMP="$(mktemp /tmp/ergo-aeron-pf-main.XXXXXX.conf)"
    cat > "$PF_MAIN_TMP" <<EOF
  # Temporary PF ruleset for ergo-aeron mdc-loss-run.
  # Intentionally omits "set skip on lo0" so dummynet can affect local traffic.
  scrub-anchor "com.apple/*" all fragment reassemble
  nat-anchor "com.apple/*"
  rdr-anchor "com.apple/*"
  dummynet-anchor "com.apple/*"
  anchor "com.apple/*"
  load anchor "com.apple/ergo-aeron-mdc-loss" from "$PWD/ergo-aeron/examples/pf-macos-mdc-loss.conf"
  pass quick all flags S/SA keep state
  EOF
    echo "Route uses lo0; loading temporary PF main ruleset without lo0 skip."
    sudo pfctl -f "$PF_MAIN_TMP"
    LOADED_MAIN_PF=1
  fi

  sudo dnctl -q flush
  sudo dnctl pipe 1 config plr {{loss}} delay 0ms bw 100Mbit/s
  echo "=== Dummynet pipe config ==="
  sudo dnctl pipe show 1
  sudo pfctl -a com.apple/ergo-aeron-mdc-loss -F all
  sudo pfctl -a com.apple/ergo-aeron-mdc-loss -f "$PWD/ergo-aeron/examples/pf-macos-mdc-loss.conf"
  echo "=== PF active rules (anchor) ==="
  sudo pfctl -a com.apple/ergo-aeron-mdc-loss -sr
  echo "=== PF skip-on-lo0 check (main ruleset) ==="
  sudo pfctl -sr | rg -n "skip on lo0" || true
  echo "=== Dummynet counters before test ==="
  sudo dnctl -s pipe show 1 || true
  echo "=== UDP probe to $HOST:32930 ==="
  python3 - "$HOST" <<'PY'
  import socket
  import sys

  host = sys.argv[1]
  port = 32930
  sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
  for _ in range(250):
      sock.sendto(b"probe", (host, port))
  sock.close()
  PY
  sleep 1
  echo "=== Dummynet counters after probe ==="
  sudo dnctl -s pipe show 1 || true
  echo "=== Running test with ERGO_AERON_MDC_HOST=$HOST ==="
  ERGO_AERON_MDC_HOST=$HOST \
  ERGO_AERON_MDC_TEST_DURATION_SECS={{duration}} \
  ERGO_AERON_MDC_REPORT_INTERVAL_SECS={{report_interval}} \
    cargo test -p ergo-aeron --lib mdc_unreliable_gap_latency_histogram_report -- --ignored --nocapture
  echo "=== Dummynet counters after test ==="
  sudo dnctl -s pipe show 1 || true
