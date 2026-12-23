# syntax=docker/dockerfile:1
# Builds ergo-aeron's compat-smoke on one base image, in one build mode. Build from the repository
# root with the Aeron submodule checked out; run.sh passes the arguments:
#
#   docker build -f docker-samples/compat/Dockerfile \
#     --build-arg BASE=debian:12 --build-arg FAMILY=apt --build-arg MODE=vendored -t compat .
#   docker run --rm --shm-size=1g compat
#
# BASE    the image; FAMILY: apt (Debian, Ubuntu), dnf (Rocky) or apk (Alpine), for its packages
# MODE    vendored: ergo-aeron-sys compiles the bundled Aeron with CMake
#         libdir:   Aeron's static libraries are built in an earlier stage, and the smoke crate
#                   links them through ERGO_AERON_SYS_LIB_DIR in an image with no CMake
ARG BASE=ubuntu:24.04
ARG FAMILY=apt
ARG MODE=vendored

FROM ${BASE} AS deps-apt
RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates curl gcc g++ make libc6-dev \
    && rm -rf /var/lib/apt/lists/*

FROM ${BASE} AS deps-dnf
RUN dnf -y install gcc gcc-c++ make tar gzip ca-certificates \
    && dnf clean all

FROM ${BASE} AS deps-apk
RUN apk add --no-cache build-base curl linux-headers

FROM deps-${FAMILY} AS deps

# The Rust toolchain of rust-toolchain.toml
FROM deps AS rust
COPY rust-toolchain.toml /tmp/rust-toolchain.toml
COPY docker-samples/compat/install-rust.sh /usr/local/bin/
RUN install-rust.sh /tmp/rust-toolchain.toml
ENV PATH=/root/.cargo/bin:$PATH

# Aeron's static libraries, built by CMake from the same tree and with the same settings as the
# vendored build, for the libdir mode
FROM deps AS aeron-libs
COPY docker-samples/compat/install-cmake.sh docker-samples/compat/build-aeron-libs.sh /usr/local/bin/
RUN install-cmake.sh
COPY ergo-aeron-src/aeron /aeron-src
COPY ergo-aeron-sys/codecs /codecs
RUN build-aeron-libs.sh /aeron-src /codecs /aeron-libs

FROM rust AS build-vendored
ENV ERGO_AERON_SYS_FROM_SOURCE=1
COPY docker-samples/compat/install-cmake.sh docker-samples/compat/build-smoke.sh /usr/local/bin/
RUN install-cmake.sh
COPY . /work
RUN --mount=type=cache,id=compat-cargo-registry,target=/root/.cargo/registry build-smoke.sh

FROM rust AS build-libdir
COPY docker-samples/compat/build-smoke.sh /usr/local/bin/
# no CMake here, so the libraries below are the only way to get Aeron
RUN ! command -v cmake
COPY --from=aeron-libs /aeron-src /aeron-src
COPY --from=aeron-libs /aeron-libs/build/lib /aeron-libs
COPY . /work
ENV ERGO_AERON_SYS_SOURCE_DIR=/aeron-src
ENV ERGO_AERON_SYS_LIB_DIR=/aeron-libs
RUN --mount=type=cache,id=compat-cargo-registry,target=/root/.cargo/registry build-smoke.sh

FROM build-${MODE} AS built

# Only the binary: no sources, toolchain or build output
FROM ${BASE} AS final
COPY --from=built /usr/local/bin/compat-smoke /usr/local/bin/compat-smoke
CMD ["compat-smoke"]
