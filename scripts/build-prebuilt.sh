#!/usr/bin/env bash
# Build the same Aeron as a source build, with symbols and all three archives, and the driver
# programs linked against them. The archives go to the Binary crate, the programs to
# target/driver/<triple>/ (see package-driver.sh).
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
target=${1:?usage: scripts/build-prebuilt.sh <triple>}
case "$target" in
    aarch64-apple-darwin)
        [[ $(uname -sm) == "Darwin arm64" ]] || { echo "build $target on Apple silicon" >&2; exit 1; }
        ;;
    x86_64-pc-windows-msvc)
        [[ $(uname -sm) == MINGW64_NT*x86_64 ]] || { echo "build $target in Git Bash on x86-64 Windows" >&2; exit 1; }
        ;;
    # manylinux2014 2026.06.28-1 from cibuildwheel's pinned_docker_images.cfg.
    x86_64-unknown-linux-gnu)
        platform=linux/amd64
        image=quay.io/pypa/manylinux2014_x86_64@sha256:145e7cf607255ebf456c77ce6be401406c354e093438e47ba16cc5066d0e50ee ;;
    aarch64-unknown-linux-gnu)
        platform=linux/arm64
        image=quay.io/pypa/manylinux2014_aarch64@sha256:1981574293d5268f6384f466e33e90d8df498841ac5babc3d6f943d1ba81b7ed ;;
    x86_64-unknown-linux-musl)
        platform=linux/amd64
        image=$(awk '/^FROM / { print $2; exit }' tools/regen/alpine.Dockerfile)
        ;;
    *) echo "no Binary crate for $target" >&2; exit 1 ;;
esac

mkdir -p target
stage=$(mktemp -d "$PWD/target/prebuilt-$target.XXXXXX")
trap 'rm -rf "$stage"' EXIT
# Cargo and CMake need a path that Windows programs can read, such as D:/a/target.
if [[ $target == *-windows-msvc ]]; then stage=$(cygpath -m "$stage"); fi
mkdir "$stage/lib" "$stage/bin" "$stage/include"
if [[ $target == aarch64-apple-darwin ]]; then export MACOSX_DEPLOYMENT_TARGET=11.0; fi
if [[ -z ${image:-} ]]; then
    scripts/build-native.sh "$target" "$stage"
else
    docker buildx build --platform "$platform" -f scripts/prebuilt.Dockerfile \
        --build-arg "BASE=$image" --build-arg "TRIPLE=$target" \
        --output "type=local,dest=$stage" .
fi

# Preserve the source layout for DEP_AERON_ROOT and all three include paths.
(
    cd ergo-aeron-src/aeron
    cp version.txt LICENSE "$stage/include/"
    find aeron-{client,driver,archive}/src/main/c -name '*.h' -print |
        tar -cf - -T - | tar -xf - -C "$stage/include"
)
crate=ergo-aeron-sys-$target
scripts/check-prebuilt.sh "$stage"
rm -rf "${crate:?}/lib" "$crate/include" "target/driver/$target"
mkdir -p target/driver
mv "$stage/bin" "target/driver/$target"
mv "$stage/lib" "$stage/include" "$crate/"
