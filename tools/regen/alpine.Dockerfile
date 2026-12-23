# Pinned image for the *-unknown-linux-musl bindings (`just regen-linux`).
FROM alpine:3.25@sha256:deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e
RUN apk add --no-cache clang18 clang18-libclang gcc musl-dev curl bash \
    && ln -s "$(command -v clang-18 || echo /usr/lib/llvm18/bin/clang)" /usr/local/bin/clang
# bindgen loads libclang with dlopen, which a statically linked musl binary cannot do
ENV RUSTUP_HOME=/opt/rustup PATH=/opt/cargo/bin:$PATH LIBCLANG_PATH=/usr/lib/llvm18/lib \
    RUSTFLAGS="-C target-feature=-crt-static"
RUN curl -sSf https://sh.rustup.rs | CARGO_HOME=/opt/cargo sh -s -- -y --no-modify-path --profile minimal \
        --default-toolchain 1.98.1 -c rustfmt \
    && chmod -R a+rX /opt/rustup /opt/cargo
# rust-toolchain.toml also names clippy and rust-analyzer, which rustup would try to install as the container's user
ENV RUSTUP_TOOLCHAIN=1.98.1
