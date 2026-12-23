# syntax=docker/dockerfile:1
ARG BASE
FROM ${BASE} AS builder
ARG TRIPLE
RUN if [ -f /etc/alpine-release ]; then apk add --no-cache build-base linux-headers cmake curl bash; fi
COPY rust-toolchain.toml /tmp/rust-toolchain.toml
COPY docker-samples/compat/install-rust.sh /usr/local/bin/
RUN install-rust.sh /tmp/rust-toolchain.toml
WORKDIR /repo
COPY . .
ENV PATH=/root/.cargo/bin:$PATH CC=gcc CXX=g++
RUN RUSTUP_TOOLCHAIN="$(cat /etc/rust-channel)" scripts/build-native.sh "$TRIPLE" /stage

FROM scratch
COPY --from=builder /stage/lib/ /lib/
COPY --from=builder /stage/bin/ /bin/
