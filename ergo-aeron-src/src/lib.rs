//! Aeron's C sources, for `ergo-aeron-sys`'s `vendored` build. Building needs CMake and a C
//! compiler only: no Java, Gradle or network.

use std::path::PathBuf;

/// The root of the bundled Aeron tree.
pub fn source_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("aeron")
}
