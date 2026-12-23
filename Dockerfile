ARG RUST_VERSION=1.98.1
FROM --platform=linux/amd64 rust:${RUST_VERSION}

# Use the installed toolchain. The caller cannot install extra components in the image.
ARG RUST_VERSION
ENV RUSTUP_TOOLCHAIN=${RUST_VERSION} RUST_TEST_THREADS=1
# Aeron and Java need the same user name even when the UID has no passwd entry.
ENV HOME=/work/target/valgrind USER=valgrind
ENV JAVA_TOOL_OPTIONS="-Duser.home=${HOME} -Duser.name=${USER}"

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        default-jdk-headless \
        curl \
        pkg-config \
        libssl-dev \
        uuid-dev \
        ca-certificates \
        make \
        cmake \
        gcc \
        g++ \
        clang \
        zlib1g-dev \
        libbsd-dev \
        gdb \
        valgrind \
        libclang-rt-19-dev \
        jq \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /work

CMD ["bash", "/work/scripts/valgrind-run.sh"]
