# Build from the repository root, since the sample depends on ergo-aeron by path:
#   docker build -t ticker-example -f docker-samples/ticker-example/Dockerfile .
FROM ubuntu:24.04 AS builder

WORKDIR /usr/src/app
# clang, lld and llvm-ar of the LLVM major version rustc uses (`rustc -vV`), for cross-language LTO
ARG LLVM_VERSION=22
# The installers are shared with the compat images: CMake 3.30 or later, which Aeron needs and the
# distribution lacks, from a release tarball checked against its pinned sha256; and the toolchain
# of rust-toolchain.toml
COPY docker-samples/compat/install-cmake.sh docker-samples/compat/install-rust.sh /usr/local/bin/
COPY rust-toolchain.toml /tmp/rust-toolchain.toml

RUN apt-get update && apt-get install -y curl pkg-config libssl-dev ca-certificates make gcc g++ lsb-release wget gnupg software-properties-common \
    && curl -fsSL https://apt.llvm.org/llvm.sh -o /tmp/llvm.sh && bash /tmp/llvm.sh ${LLVM_VERSION} \
    && apt-get install -y lld-${LLVM_VERSION} \
    && clang-${LLVM_VERSION} --version && ld.lld-${LLVM_VERSION} --version \
    && apt-get clean  \
    && rm -rf /var/lib/apt/lists/* /tmp/llvm.sh
RUN install-cmake.sh && install-rust.sh /tmp/rust-toolchain.toml

# The sample builds ergo-aeron from this tree, with Aeron's C sources from ergo-aeron-src/aeron
# (initialise the submodule first); Dockerfile.dockerignore leaves out what the build does not read
COPY . .

# build profile dev or release
ARG BUILD_TYPE=release

# -C linker-plugin-lto makes ergo-aeron-sys compile Aeron C to LLVM bitcode with $CC, so the linker
# can inline it into the Rust that calls it
ENV CC=clang-${LLVM_VERSION}
ENV ERGO_AERON_SYS_FROM_SOURCE=1
# Leave both Rust and Clang on the target architecture's baseline CPU.
ENV RUSTFLAGS="-C linker-plugin-lto -C linker=clang-${LLVM_VERSION} -C link-arg=-fuse-ld=lld-${LLVM_VERSION}"
WORKDIR /usr/src/app/docker-samples/ticker-example
RUN . "$HOME/.cargo/env" && RUSTUP_TOOLCHAIN="$(cat /etc/rust-channel)" cargo build --profile ${BUILD_TYPE}

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y libssl-dev libatomic1 ca-certificates  \
    && apt-get clean  \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /usr/local/bin

# build directory debug or release
ARG BUILD_DIR_NAME=release

COPY --from=builder /usr/src/app/docker-samples/ticker-example/target/${BUILD_DIR_NAME}/ticker_reader /usr/local/bin/ticker_reader
COPY --from=builder /usr/src/app/docker-samples/ticker-example/target/${BUILD_DIR_NAME}/ticker_writer /usr/local/bin/ticker_writer

# The driver image's user, so the clients can open its files.
USER 10001:10001
