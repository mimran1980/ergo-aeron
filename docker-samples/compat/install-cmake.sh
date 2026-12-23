#!/bin/sh
# Installs CMake 3.30 or later, Aeron's minimum: from apk on Alpine, else Kitware's binary release
# (newer than any of the distributions' packages here, and built for glibc 2.17 and later).
# The tarball's sha256 is pinned, from the release's cmake-3.31.8-SHA-256.txt.
set -eu
version=3.31.8
if [ -f /etc/alpine-release ]; then
    apk add --no-cache cmake
else
    arch=$(uname -m)
    case $arch in
    x86_64) sha256=630615d8e98ac33eba7fbe472626dff5c899c85af3c024585ae109166a6909d0 ;;
    aarch64) sha256=609735983e3bdf24b6ab379d918458d64196fe72b98226f62dd5e9fe7b2997cc ;;
    *) echo "no pinned CMake $version for $arch" >&2; exit 1 ;;
    esac
    tarball=$(mktemp)
    trap 'rm -f "$tarball"' EXIT
    curl -fsSL "https://github.com/Kitware/CMake/releases/download/v${version}/cmake-${version}-linux-${arch}.tar.gz" -o "$tarball"
    echo "$sha256  $tarball" | sha256sum -c -
    tar -xzf "$tarball" --strip-components=1 -C /usr/local
fi
cmake --version | head -n 1
