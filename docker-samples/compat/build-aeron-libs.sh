#!/bin/sh
# Builds Aeron's three static libraries from an Aeron tree with CMake, the way `ergo-aeron-sys`'s
# source build does (same CMake settings, no Java), for `ERGO_AERON_SYS_LIB_DIR`.
#
#   build-aeron-libs.sh <aeron tree> <archive codecs dir> <output dir>
#
# The libraries land in <output dir>/build/lib; point `ERGO_AERON_SYS_LIB_DIR` at that.
set -eu
src=$1
codecs=$2
out=$3
build=$out/build

mkdir -p "$out/stubs" "$build/generated/c"
# Aeron's archive CMake runs Gradle to generate the C codecs; the checked-in ones replace that
cp -R "$codecs"/. "$build/generated/c/"
printf '#!/bin/sh\nexit 0\n' > "$out/stubs/gradle-noop"
cat > "$out/stubs/java" <<'STUB'
#!/bin/sh
if [ "$1" = "-version" ]; then echo 'openjdk version "17.0.0" 2021-09-14' >&2; exit 0; fi
exit 1
STUB
chmod +x "$out/stubs/gradle-noop" "$out/stubs/java"

case $(uname -m) in
x86_64) march="-march=x86-64 -mtune=generic" ;;
aarch64) march="-march=armv8-a" ;;
*) march="" ;;
esac

# a tree with no .git of its own must not report the commit of an enclosing repository
GIT_CEILING_DIRECTORIES=$(dirname "$src")
export GIT_CEILING_DIRECTORIES

cmake -S "$src" -B "$build" -DCMAKE_BUILD_TYPE=Release \
    "-DCMAKE_C_FLAGS=-fexceptions -fno-omit-frame-pointer -Werror=implicit-function-declaration" \
    "-DCMAKE_C_FLAGS_RELEASE=-O3 -DNDEBUG -funroll-loops -fno-semantic-interposition $march" \
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
    -DAERON_TESTS=OFF -DAERON_UNIT_TESTS=OFF -DAERON_SYSTEM_TESTS=OFF -DAERON_BUILD_SAMPLES=OFF \
    -DAERON_BUILD_DOCUMENTATION=OFF -DAERON_INSTALL_TARGETS=OFF -DSANITISE_BUILD=OFF \
    -DBUILD_AERON_DRIVER=ON -DBUILD_AERON_ARCHIVE_API=ON \
    "-DGRADLE_WRAPPER=$out/stubs/gradle-noop" "-DJava_JAVA_EXECUTABLE=$out/stubs/java" \
    "-DJava_JAR_EXECUTABLE=$out/stubs/gradle-noop" "-DJava_JAVAC_EXECUTABLE=$out/stubs/gradle-noop" \
    "-DJava_JAVADOC_EXECUTABLE=$out/stubs/gradle-noop" \
    -DLIBUUID_EXISTS= -DLIBBSD_EXISTS= -DUUID_H_EXISTS= -DBSDSTDLIB_H_EXISTS= \
    -DUUID_GENERATE_PROTOTYPE_EXISTS= -DARC4RANDOM_PROTOTYPE_EXISTS=
cmake --build "$build" --target aeron_static aeron_driver_static aeron_archive_c_client_static -j "$(nproc)"
ls -l "$build/lib"
