# Run one case with `just docker-compat alpine-vendored`.

# Test musl and glibc builds in Docker for all cases or the named cases
[group('docker')]
docker-compat *cases:
    docker-samples/compat/run.sh {{cases}}

# Run each test binary under Valgrind in Docker
[group('docker')]
test-valgrind: (_valgrind "0")

# Print a suppression entry for each Valgrind error
[group('docker')]
valgrind-gen-suppressions: (_valgrind "1")

# Keep Gradle locks private and leave the checkout writable by the caller.
_valgrind generate:
    mkdir -p target/valgrind/{gradle,cargo}
    docker build --platform=linux/amd64 -t ergo-aeron-valgrind .
    docker run --rm --platform=linux/amd64 --shm-size=2g \
      --user "$(id -u):$(id -g)" -v "{{justfile_directory()}}:/work" \
      -e CI -e VALGRIND_GEN_SUPPRESSIONS={{generate}} \
      -e GRADLE_USER_HOME=/work/target/valgrind/gradle \
      -e CARGO_HOME=/work/target/valgrind/cargo \
      -e CARGO_TARGET_DIR=/tmp/valgrind/target \
      ergo-aeron-valgrind
