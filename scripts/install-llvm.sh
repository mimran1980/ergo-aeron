#!/usr/bin/env bash
# Ubuntu CI only. Limit trust in the LLVM archive to its own apt source.
set -euo pipefail
llvm=$(rustc -vV | sed -n 's/^LLVM version: \([0-9]*\).*/\1/p')
test -n "$llvm"
release=$(lsb_release -cs)
suite="llvm-toolchain-$release-$llvm"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl -fsSL https://apt.llvm.org/llvm-snapshot.gpg.key -o "$work/llvm.asc"
fingerprint=6084F3CF814B57C1CF12EFD515CF4D18AF4F7421
gpg --batch --show-keys --with-colons "$work/llvm.asc" | grep -F "fpr:::::::::$fingerprint:"
sudo install -m 644 "$work/llvm.asc" /usr/share/keyrings/llvm.asc
echo "deb [signed-by=/usr/share/keyrings/llvm.asc,$fingerprint] https://apt.llvm.org/$release/ $suite main" |
    sudo tee /etc/apt/sources.list.d/llvm.list
sudo apt-get update
sudo apt-get install -y -t "$suite" "clang-$llvm" "lld-$llvm" "llvm-$llvm"
"clang-$llvm" --version | grep -F "clang version $llvm."
