# Pinned image for the *-unknown-linux-gnu bindings (`just regen-linux`).
FROM ubuntu:24.04@sha256:b70dd3c4c01054b2d52f59986b17a9b070612a0a8eee1bc8a8dde885bd120e18
RUN apt-get update \
    && apt-get install -y --no-install-recommends clang-18 libclang-18-dev gcc libc6-dev curl ca-certificates \
    && ln -s /usr/bin/clang-18 /usr/local/bin/clang \
    && rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/opt/rustup PATH=/opt/cargo/bin:$PATH LIBCLANG_PATH=/usr/lib/llvm-18/lib
RUN curl -sSf https://sh.rustup.rs | CARGO_HOME=/opt/cargo sh -s -- -y --no-modify-path --profile minimal \
        --default-toolchain 1.98.1 -c rustfmt \
    && chmod -R a+rX /opt/rustup /opt/cargo
# rust-toolchain.toml also names clippy and rust-analyzer, which rustup would try to install as the container's user
ENV RUSTUP_TOOLCHAIN=1.98.1
