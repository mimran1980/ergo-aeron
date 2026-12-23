#!/usr/bin/env bash
# Builds and runs a throwaway crate (scripts/consumer) against the packaged crates, as a crates.io
# user gets them, with the default, archive, media-driver and both features. Each crate of
# publish-order.txt is packaged, unpacked and patched in under its crates.io name, so no path of
# this checkout reaches the build.
#
# ERGO_AERON_SYS_FROM_SOURCE is left as found. Unset or empty, the consumer links the packaged
# prebuilt libraries, so the Binary crate of the host must hold lib/ (CI clears the variable for
# this step). Set to anything but 0, Aeron compiles from the packaged source.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
repo=$PWD

# Outside the repository rust-toolchain.toml no longer applies, so name the toolchain it picks.
if [[ -z ${RUSTUP_TOOLCHAIN:-} ]] && command -v rustup >/dev/null; then
  RUSTUP_TOOLCHAIN=$(rustup show active-toolchain | cut -d' ' -f1)
  export RUSTUP_TOOLCHAIN
fi

mapfile -t crates < <(awk '!/^#/ && NF { print $1 }' scripts/publish-order.txt)
packages=()
for crate in "${crates[@]}"; do
  packages+=(--package "$crate")
done
# No verification build: package-check.sh does that, and the consumer builds what matters here.
# --allow-dirty because the staged prebuilt libraries are ignored by git.
cargo package --allow-dirty --no-verify "${packages[@]}"

metadata=$(cargo metadata --no-deps --format-version 1)
package_dir=$(jq -r '.target_directory' <<<"$metadata")/package

work=$(mktemp -d "${TMPDIR:-/tmp}/ergo-aeron-consumer.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/crates" "$work/consumer"
cp -R scripts/consumer/. "$work/consumer/"
# The exact packaged version, so a newer release on crates.io cannot stand in for the patch.
# Without the +aeron.x part: Cargo ignores it in a requirement, and warns.
version=$(jq -r '.packages[] | select(.name == "ergo-aeron") | .version | split("+")[0]' <<<"$metadata")
sed -i.bak "s/^ergo-aeron = \"\\*\"$/ergo-aeron = \"=$version\"/" "$work/consumer/Cargo.toml"
grep -Fqx "ergo-aeron = \"=$version\"" "$work/consumer/Cargo.toml" || { echo "could not pin ergo-aeron" >&2; exit 1; }
mkdir "$work/consumer/.cargo"
printf '[patch.crates-io]\n' >"$work/consumer/.cargo/config.toml"
for crate in "${crates[@]}"; do
  version=$(jq -r --arg n "$crate" '.packages[] | select(.name == $n) | .version' <<<"$metadata")
  tar -xzf "$package_dir/$crate-$version.crate" -C "$work/crates"
  printf '%s = { path = "%s" }\n' "$crate" "$work/crates/$crate-$version" >>"$work/consumer/.cargo/config.toml"
done

# A stand-in jar: the program only checks that the helper resolves it, with no Aeron tree to read.
: >"$work/aeron-all-0.jar"
if [[ -n ${ERGO_AERON_SYS_FROM_SOURCE:-} && $ERGO_AERON_SYS_FROM_SOURCE != 0 ]]; then
  want='build=source'
else
  want='build=prebuilt'
fi

cd "$work/consumer"
export CARGO_TARGET_DIR="$work/target"
for features in "" archive media-driver archive,media-driver; do
  echo "== consumer with features: ${features:-default}"
  ERGO_AERON_ARCHIVE_JAR="$work/aeron-all-0.jar" cargo run --quiet --features "$features" | tee "$work/output"
  grep -Fq "$want" "$work/output" || { echo "the consumer did not report $want" >&2; exit 1; }
done

# A distributor runs the tests of the unpacked crate. They may need nothing from this checkout, and
# these ones need no Java.
echo "== tests of the packaged ergo-aeron"
cd "$work/crates/ergo-aeron-$(jq -r '.packages[] | select(.name == "ergo-aeron") | .version' <<<"$metadata")"
cargo --config "$work/consumer/.cargo/config.toml" test --quiet --all-features --no-run
bash "$repo/scripts/require-tests.sh" cargo --config "$work/consumer/.cargo/config.toml" test --all-features --lib -- \
  client::custom_tests:: version_check archive_error_codes_match_the_c_source
echo "consumer check passed from $repo"
