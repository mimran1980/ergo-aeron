// Compiles a C file against the Aeron headers ergo-aeron-sys exports through its `links = "aeron"`
// key, as an out-of-tree UDP transport (e.g. kernel bypass) does.
fn main() {
    let dep = |key: &str| {
        std::env::var(format!("DEP_AERON_{key}"))
            .unwrap_or_else(|_| panic!("ergo-aeron-sys must export DEP_AERON_{key}"))
    };
    println!("cargo:rerun-if-changed=transport.c");
    let version = std::path::Path::new(&dep("ROOT")).join("version.txt");
    assert!(
        version.is_file(),
        "DEP_AERON_ROOT must be the Aeron tree: {} is missing",
        version.display()
    );
    let mut build = cc::Build::new();
    // ergo-aeron-sys exports this only for a ThreadSanitizer build, whichever variable spelling chose it.
    if let Ok(tsan_include) = std::env::var("DEP_AERON_TSAN_INCLUDE") {
        build
            .flag("-fsanitize=thread")
            .flag("-fno-omit-frame-pointer")
            .flag("-g")
            .flag("-iquote")
            .flag(tsan_include);
    }
    build
        .file("transport.c")
        .include(dep("DRIVER_INCLUDE"))
        .include(dep("INCLUDE"))
        // As in Aeron's own cmake build: its headers have unused hook parameters.
        .flag_if_supported("-Wno-unused-parameter")
        .compile("links_test_transport");
}
