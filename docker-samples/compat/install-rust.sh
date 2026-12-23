#!/bin/sh
# Installs the toolchain the repository's rust-toolchain.toml names (argument 1), with rustup's
# minimal profile, and records its channel in /etc/rust-channel for `RUSTUP_TOOLCHAIN`.
set -eu
channel=$(sed -n 's/^channel *= *"\(.*\)"/\1/p' "$1")
[ -n "$channel" ] || { echo "no channel in $1" >&2; exit 1; }
# rust-lang/docker-rust, stable/bookworm and stable/alpine3.24.
libc=gnu
if [ -f /etc/alpine-release ]; then libc=musl; fi
host="$(uname -m)-unknown-linux-$libc"
case "$host" in
    x86_64-unknown-linux-gnu) version=1.29.3; sha=b1c8cb14e30889e7e2999e6b69e62d9e9b9ffc0f4df8180564d306d9680e6c55 ;;
    aarch64-unknown-linux-gnu) version=1.29.3; sha=9f608c142e0e38a78957d0661ba1dfaf0b6fb37184cfaa4b9a0aa57af6184282 ;;
    x86_64-unknown-linux-musl) version=1.29.0; sha=9cd3fda5fd293890e36ab271af6a786ee22084b5f6c2b83fd8323cec6f0992c1 ;;
    aarch64-unknown-linux-musl) version=1.29.0; sha=88761caacddb92cd79b0b1f939f3990ba1997d701a38b3e8dd6746a562f2a759 ;;
    *) echo "unsupported rustup host $host" >&2; exit 1 ;;
esac
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
installer=$work/rustup-init
curl --proto '=https' --tlsv1.2 -fsSL "https://static.rust-lang.org/rustup/archive/$version/$host/rustup-init" -o "$installer"
echo "$sha  $installer" | sha256sum -c -
chmod +x "$installer"
"$installer" -y --no-modify-path --profile minimal --default-host "$host" --default-toolchain "$channel"
echo "$channel" > /etc/rust-channel
"$HOME/.cargo/bin/cargo" --version
