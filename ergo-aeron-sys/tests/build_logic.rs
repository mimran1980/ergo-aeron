//! Unit tests for the build script's decision and manifest logic.

#[path = "../build/cflags.rs"]
#[allow(dead_code)]
mod cflags;
#[path = "../build/decide.rs"]
#[allow(dead_code)]
mod decide;
#[path = "../build/manifest.rs"]
#[allow(dead_code)]
mod manifest;

use cflags::{c_lto_flags, llvm_major, lto_release_c_flags, release_c_flags, staged_c_flags};
use decide::{
    Components, Inputs, Source, decide, env_names, library_file, link_libs, rustc_target_cpu, system_libs,
    wants_linker_plugin_lto,
};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

// Absolute paths, which need a drive on Windows
const LIB: &str = if cfg!(windows) { "C:/lib" } else { "/lib" };
const SRC: &str = if cfg!(windows) { "C:/src" } else { "/src" };

struct Case {
    env: HashMap<&'static str, &'static str>,
    docs_rs: bool,
    vendored: bool,
    rustflags: &'static str,
    binary_crate_dirs: Vec<(PathBuf, PathBuf)>,
    target_os: &'static str,
    static_crt: bool,
    release: bool,
}

impl Case {
    fn new() -> Self {
        Case {
            env: HashMap::new(),
            docs_rs: false,
            vendored: false,
            rustflags: "",
            binary_crate_dirs: vec![],
            target_os: "linux",
            static_crt: false,
            release: false,
        }
    }
    fn env(mut self, name: &'static str, value: &'static str) -> Self {
        self.env.insert(name, value);
        self
    }
    fn vendored(mut self) -> Self {
        self.vendored = true;
        self
    }
    fn run(&self) -> Result<Source, String> {
        let var = |name: &str| self.env.get(name).map(|v| v.to_string());
        decide(&Inputs {
            var: &var,
            docs_rs: self.docs_rs,
            vendored: self.vendored,
            encoded_rustflags: self.rustflags,
            binary_crate_dirs: &self.binary_crate_dirs,
            target: "x86_64-unknown-linux-gnu",
            target_os: self.target_os,
            static_crt: self.static_crt,
            release: self.release,
        })
    }
}

fn err(case: Case) -> String {
    case.run().expect_err("expected the build to be refused")
}

#[test]
fn docs_rs_needs_no_native_build_whatever_else_is_set() {
    let mut case = Case::new().env("SANITIZE", "bogus").env("LIB_DIR", LIB);
    case.docs_rs = true;
    assert_eq!(case.run(), Ok(Source::DocsRs));
}

#[test]
fn unknown_sanitiser_is_refused() {
    assert!(err(Case::new().vendored().env("SANITIZE", "memory")).contains("`address` or `thread`"));
}

#[test]
fn lib_dir_needs_source_dir() {
    assert!(err(Case::new().env("LIB_DIR", LIB)).contains("also needs ERGO_AERON_SYS_SOURCE_DIR"));
}

#[test]
fn lib_dir_with_source_dir_links_the_given_libraries() {
    let case = Case::new().vendored().env("LIB_DIR", LIB).env("SOURCE_DIR", SRC);
    assert_eq!(
        case.run(),
        Ok(Source::LibDir {
            lib: LIB.into(),
            src: SRC.into()
        })
    );
}

#[test]
fn lib_dir_cannot_sanitise_or_use_lto() {
    let sanitize = Case::new()
        .env("LIB_DIR", LIB)
        .env("SOURCE_DIR", SRC)
        .env("SANITIZE", "address");
    assert!(err(sanitize).contains("cannot apply"));
    let mut lto = Case::new().env("LIB_DIR", LIB).env("SOURCE_DIR", SRC);
    lto.rustflags = "-Clinker-plugin-lto";
    assert!(err(lto).contains("cannot apply"));
    let debug = Case::new()
        .env("LIB_DIR", LIB)
        .env("SOURCE_DIR", SRC)
        .env("C_DEBUG", "1");
    assert!(err(debug).contains("ERGO_AERON_SYS_C_DEBUG"));
}

#[test]
fn c_debug_zero_is_off_like_from_source_zero() {
    let mut case = Case::new().env("C_DEBUG", "0");
    case.binary_crate_dirs = vec![("/bin".into(), "/include".into())];
    assert_eq!(
        case.run(),
        Ok(Source::Prebuilt {
            dir: "/bin".into(),
            include: "/include".into()
        })
    );
    assert!(err(Case::new().env("NO_VENDOR", "1").env("C_DEBUG", "1")).contains("needs a source build"));
}

// Cargo hides a dependency's build warnings, so an exported ERGO_AERON_SYS_C_DEBUG=1 must not
// silently turn a release build's C code into an unoptimised one.
#[test]
fn c_debug_is_refused_in_a_release_build() {
    let mut case = Case::new().env("C_DEBUG", "1");
    case.release = true;
    let message = err(case);
    assert!(
        message.contains("ERGO_AERON_SYS_C_DEBUG=1") && message.contains("release"),
        "{message}"
    );
}

#[test]
fn c_debug_off_is_fine_in_a_release_build() {
    let mut case = Case::new().env("C_DEBUG", "0");
    case.release = true;
    case.binary_crate_dirs = vec![("/bin".into(), "/include".into())];
    assert!(matches!(case.run(), Ok(Source::Prebuilt { .. })));
}

#[test]
fn a_switch_refuses_a_value_that_is_neither_on_nor_off() {
    for name in ["C_DEBUG", "FROM_SOURCE", "NO_VENDOR"] {
        for value in ["yes", "on", "2", "debug", "TRUE"] {
            let message = err(Case::new().env(name, value));
            assert!(
                message.contains(&format!("ERGO_AERON_SYS_{name}={value}: use `1` or `true`")),
                "{message}"
            );
        }
    }
}

#[test]
fn every_switch_reads_the_same_values() {
    for (name, reason) in [
        ("FROM_SOURCE", "ERGO_AERON_SYS_FROM_SOURCE"),
        ("C_DEBUG", "ERGO_AERON_SYS_C_DEBUG"),
    ] {
        for value in ["1", "true"] {
            let source = Case::new().env(name, value).run();
            assert!(
                matches!(&source, Ok(Source::Cmake { reason: found, .. }) if *found == reason),
                "{name}={value}: {source:?}"
            );
        }
        for value in ["", "0", "false"] {
            let mut case = Case::new().env(name, value);
            case.binary_crate_dirs = vec![("/bin".into(), "/include".into())];
            let source = case.run();
            assert!(
                matches!(source, Ok(Source::Prebuilt { .. })),
                "{name}={value}: {source:?}"
            );
        }
    }
    for value in ["1", "true"] {
        assert!(err(Case::new().vendored().env("NO_VENDOR", value)).contains("no prebuilt"));
    }
    for value in ["", "0", "false"] {
        let source = Case::new().vendored().env("NO_VENDOR", value).run();
        assert!(
            matches!(source, Ok(Source::Cmake { .. })),
            "NO_VENDOR={value}: {source:?}"
        );
    }
}

#[test]
fn source_dir_wins_over_vendored_and_is_checked() {
    let case = Case::new().vendored().env("SOURCE_DIR", SRC);
    assert_eq!(
        case.run(),
        Ok(Source::Cmake {
            external: Some(SRC.into()),
            reason: "ERGO_AERON_SYS_SOURCE_DIR"
        })
    );
}

#[test]
fn vendored_builds_the_bundled_tree_unchecked() {
    assert_eq!(
        Case::new().vendored().run(),
        Ok(Source::Cmake {
            external: None,
            reason: "vendored"
        })
    );
}

#[test]
fn no_vendor_turns_vendored_off() {
    let mut case = Case::new().vendored().env("NO_VENDOR", "1");
    case.binary_crate_dirs = vec![("/bin".into(), "/include".into())];
    assert_eq!(
        case.run(),
        Ok(Source::Prebuilt {
            dir: "/bin".into(),
            include: "/include".into()
        })
    );
}

#[test]
fn empty_values_count_as_unset() {
    let case = Case::new().vendored().env("SOURCE_DIR", "").env("NO_VENDOR", "");
    assert_eq!(
        case.run(),
        Ok(Source::Cmake {
            external: None,
            reason: "vendored"
        })
    );
}

#[test]
fn sanitiser_without_a_source_tree_is_refused() {
    assert!(err(Case::new().env("NO_VENDOR", "1").env("SANITIZE", "address")).contains("needs a source build"));
    assert!(
        err(Case::new().vendored().env("NO_VENDOR", "1").env("SANITIZE", "thread")).contains("needs a source build")
    );
}

#[test]
fn lto_without_a_source_tree_is_refused() {
    let mut case = Case::new().env("NO_VENDOR", "1");
    case.rustflags = "-C\u{1f}linker-plugin-lto";
    case.binary_crate_dirs = vec![("/bin".into(), "/include".into())];
    let message = err(case);
    assert!(message.contains("cross-language LTO needs a source build"));
    assert!(message.contains("LLVM bitcode"));
}

#[test]
fn source_requests_override_the_binary_crate_without_a_feature() {
    let mut lto = Case::new();
    lto.rustflags = "-C\u{1f}linker-plugin-lto";
    for (mut case, reason) in [
        (Case::new().env("FROM_SOURCE", "1"), "ERGO_AERON_SYS_FROM_SOURCE"),
        (Case::new().env("FROM_SOURCE", "true"), "ERGO_AERON_SYS_FROM_SOURCE"),
        (Case::new().env("SANITIZE", "address"), "ERGO_AERON_SYS_SANITIZE"),
        // Prebuilt libraries are built for the baseline CPU, so a requested one needs a source build.
        (Case::new().env("C_MARCH", "x86-64-v3"), "ERGO_AERON_SYS_C_MARCH"),
        // They are Release builds, with no assertions.
        (Case::new().env("C_DEBUG", "1"), "ERGO_AERON_SYS_C_DEBUG"),
        (lto, "cross-language LTO"),
    ] {
        case.binary_crate_dirs = vec![("/bin".into(), "/include".into())];
        assert_eq!(case.run(), Ok(Source::Cmake { external: None, reason }));
    }
}

#[test]
fn prebuilt_needs_exactly_one_binary_crate() {
    assert!(err(Case::new()).contains("x86_64-unknown-linux-gnu: enable the `vendored` feature"));
    let mut two = Case::new();
    two.binary_crate_dirs = vec![("/a".into(), "/a/include".into()), ("/b".into(), "/b/include".into())];
    assert!(err(two).contains("more than one"));
}

#[test]
fn target_prefixed_name_comes_first() {
    assert_eq!(
        env_names("aarch64-unknown-linux-gnu", "C_MARCH"),
        [
            "AARCH64_UNKNOWN_LINUX_GNU_ERGO_AERON_SYS_C_MARCH".to_string(),
            "ERGO_AERON_SYS_C_MARCH".to_string()
        ]
    );
}

#[test]
fn linker_plugin_lto_is_found_in_every_spelling() {
    for flags in [
        "-Clinker-plugin-lto",
        "-C\u{1f}linker-plugin-lto",
        "--codegen=linker-plugin-lto",
        "-Copt-level=3\u{1f}-Clinker-plugin-lto=yes",
    ] {
        assert!(wants_linker_plugin_lto(flags), "{flags:?}");
    }
    for flags in [
        "",
        "-Clto=fat",
        "-C\u{1f}opt-level=3",
        "-Clinker=clang",
        "-Clinker-plugin-lto=no",
        "-C\u{1f}linker-plugin-lto=off",
        "-Ctarget-cpu=native",
    ] {
        assert!(!wants_linker_plugin_lto(flags), "{flags:?}");
    }
}

#[test]
fn the_last_linker_plugin_lto_option_wins_as_in_rustc() {
    assert!(!wants_linker_plugin_lto(
        "-Clinker-plugin-lto\u{1f}-Clinker-plugin-lto=no"
    ));
    assert!(wants_linker_plugin_lto(
        "-Clinker-plugin-lto=no\u{1f}-Clinker-plugin-lto"
    ));
    assert!(wants_linker_plugin_lto("--codegen\u{1f}linker-plugin-lto"));
}

#[test]
fn lto_is_refused_on_macos() {
    let mut case = Case::new().vendored();
    case.rustflags = "-Clinker-plugin-lto";
    case.target_os = "macos";
    assert!(err(case).contains("macOS"));
}

#[test]
fn no_vendor_zero_keeps_vendoring_as_openssl_does() {
    assert_eq!(
        Case::new().vendored().env("NO_VENDOR", "0").run(),
        Ok(Source::Cmake {
            external: None,
            reason: "vendored"
        })
    );
}

#[test]
fn relative_override_paths_are_refused() {
    assert!(err(Case::new().env("SOURCE_DIR", "aeron")).contains("absolute"));
    assert!(err(Case::new().env("LIB_DIR", "lib").env("SOURCE_DIR", SRC)).contains("absolute"));
}

#[test]
fn lto_requires_c_march_to_match_rustc_cpu() {
    let mut case = Case::new().vendored().env("C_MARCH", "x86-64-v3");
    case.rustflags = "-Clinker-plugin-lto";
    assert!(err(case).contains("-Ctarget-cpu"));
    let mut ci = Case::new().env("FROM_SOURCE", "1").env("C_MARCH", "x86-64-v3");
    ci.rustflags = "-Clinker-plugin-lto\u{1f}-Ctarget-cpu=x86-64-v3";
    assert_eq!(
        ci.run(),
        Ok(Source::Cmake {
            external: None,
            reason: "ERGO_AERON_SYS_FROM_SOURCE"
        })
    );
    ci.rustflags = "-Clinker-plugin-lto\u{1f}-Ctarget-cpu=native";
    assert!(err(ci).contains("-Ctarget-cpu"));
    let mut off = Case::new().vendored().env("C_MARCH", "x86-64-v3");
    off.rustflags = "-Clinker-plugin-lto=no";
    assert!(off.run().is_ok());
}

#[test]
fn rustc_target_cpu_is_the_last_one_given() {
    assert_eq!(
        rustc_target_cpu("-Ctarget-cpu=native\u{1f}-Clinker-plugin-lto"),
        Some("native")
    );
    assert_eq!(rustc_target_cpu("-C\u{1f}target-cpu=a\u{1f}-Ctarget-cpu=b"), Some("b"));
    assert_eq!(rustc_target_cpu("-Clinker-plugin-lto"), None);
}

#[test]
fn lto_c_follows_rustc_cpu() {
    assert_eq!(
        lto_release_c_flags("aarch64", Some("native")),
        "-O3 -DNDEBUG -funroll-loops -mcpu=native"
    );
    assert_eq!(
        lto_release_c_flags("x86_64", Some("emeraldrapids")),
        "-O3 -DNDEBUG -funroll-loops -march=emeraldrapids -mno-sgx"
    );
    assert_eq!(
        lto_release_c_flags("x86_64", None),
        "-O3 -DNDEBUG -funroll-loops -mno-sgx"
    );
}

#[test]
fn parses_llvm_major() {
    assert_eq!(llvm_major("rustc 1.95.0\nhost: x\nLLVM version: 22.1.2\n"), Some(22));
    assert_eq!(llvm_major("Homebrew clang version 22.1.8\nTarget: arm64"), Some(22));
    assert_eq!(llvm_major("Ubuntu clang version 18.1.3 (1ubuntu1)\n"), Some(18));
    assert_eq!(llvm_major("Apple clang version 21.0.0 (clang-2100.3.34.2)"), Some(21));
    assert_eq!(llvm_major("gcc (GCC) 13.2.0"), None);
}

#[test]
fn lto_flags_carry_kind_and_rustc_target() {
    let target = "x86_64-unknown-linux-gnu";
    assert_eq!(
        c_lto_flags(None, target),
        Ok("-flto --target=x86_64-unknown-linux-gnu".into())
    );
    assert_eq!(
        c_lto_flags(Some("thin"), target),
        Ok("-flto=thin --target=x86_64-unknown-linux-gnu".into())
    );
    assert!(c_lto_flags(Some("fat"), target).is_err());
}

#[test]
fn release_builds_target_the_architecture_baseline() {
    assert_eq!(
        release_c_flags("x86_64", "unknown", None),
        "-O3 -DNDEBUG -funroll-loops -fno-semantic-interposition -march=x86-64 -mtune=generic"
    );
    assert_eq!(
        release_c_flags("aarch64", "unknown", None),
        "-O3 -DNDEBUG -funroll-loops -fno-semantic-interposition -march=armv8-a"
    );
    // Apple's clang warns that the interposition flag is unused.
    assert_eq!(release_c_flags("aarch64", "apple", None), "-O3 -DNDEBUG -funroll-loops");
}

#[test]
fn staged_libraries_carry_symbols_and_fit_any_linker() {
    assert_eq!(
        staged_c_flags("x86_64-unknown-linux-musl", "x86_64"),
        " -g -Wa,-mrelax-relocations=no"
    );
    assert_eq!(
        staged_c_flags("x86_64-unknown-linux-gnu", "x86_64"),
        " -g -D_POSIX_C_SOURCE=200809L -Wa,-mrelax-relocations=no"
    );
    assert_eq!(
        staged_c_flags("aarch64-unknown-linux-gnu", "aarch64"),
        " -g -D_POSIX_C_SOURCE=200809L"
    );
    assert_eq!(staged_c_flags("aarch64-apple-darwin", "aarch64"), " -g");
    assert_eq!(staged_c_flags("x86_64-pc-windows-msvc", "x86_64"), " /Z7");
}

#[test]
fn march_override_wins() {
    assert_eq!(
        release_c_flags("x86_64", "unknown", Some("x86-64-v3")),
        "-O3 -DNDEBUG -funroll-loops -fno-semantic-interposition -march=x86-64-v3"
    );
    assert_eq!(
        release_c_flags("x86_64", "unknown", Some("")),
        "-O3 -DNDEBUG -funroll-loops -fno-semantic-interposition -march=x86-64 -mtune=generic"
    );
    // On aarch64 gcc and clang take a CPU name only through -mcpu, an architecture level through -march.
    assert_eq!(
        release_c_flags("aarch64", "unknown", Some("neoverse-n1")),
        "-O3 -DNDEBUG -funroll-loops -fno-semantic-interposition -mcpu=neoverse-n1"
    );
    assert_eq!(
        release_c_flags("aarch64", "unknown", Some("armv8.2-a")),
        "-O3 -DNDEBUG -funroll-loops -fno-semantic-interposition -march=armv8.2-a"
    );
}

#[test]
fn from_source_zero_keeps_the_prebuilt() {
    let mut case = Case::new().env("FROM_SOURCE", "0");
    case.binary_crate_dirs = vec![("/bin".into(), "/include".into())];
    assert!(matches!(case.run(), Ok(Source::Prebuilt { .. })));
}

#[test]
fn link_order_puts_dependants_first_and_the_driver_replaces_the_client() {
    assert_eq!(link_libs(Components::default()), ["aeron_static"]);
    let archive = Components {
        archive: true,
        media_driver: false,
    };
    assert_eq!(link_libs(archive), ["aeron_archive_c_client_static", "aeron_static"]);
    let all = Components {
        archive: true,
        media_driver: true,
    };
    assert_eq!(link_libs(all), ["aeron_archive_c_client_static", "aeron_driver_static"]);
    let driver = Components {
        archive: false,
        media_driver: true,
    };
    assert_eq!(link_libs(driver), ["aeron_driver_static"]);
}

#[test]
fn system_libs_per_os() {
    assert_eq!(system_libs("linux"), Ok(&["pthread", "m", "dl"][..]));
    assert_eq!(system_libs("macos"), Ok(&["pthread", "m"][..]));
    assert_eq!(system_libs("windows"), Ok(&["shell32", "iphlpapi", "ws2_32"][..]));
    assert!(system_libs("freebsd").is_err());
}

#[test]
fn library_files_follow_the_platform_naming() {
    assert_eq!(library_file("linux", "aeron_static"), "libaeron_static.a");
    assert_eq!(library_file("macos", "aeron_static"), "libaeron_static.a");
    assert_eq!(library_file("windows", "aeron_static"), "aeron_static.lib");
}

#[test]
fn windows_refuses_the_settings_msvc_cannot_apply() {
    for (name, value) in [("SANITIZE", "address"), ("C_DEBUG", "1"), ("C_MARCH", "x86-64-v3")] {
        let mut case = Case::new().vendored().env(name, value);
        case.target_os = "windows";
        // Not the advice for a release build, which names settings that Windows refuses too
        case.release = true;
        assert!(err(case).contains("Windows"), "{name}");
    }
    let mut lto = Case::new().vendored();
    lto.rustflags = "-Clinker-plugin-lto";
    lto.target_os = "windows";
    assert!(err(lto).contains("Windows"));
    let mut plain = Case::new().vendored();
    plain.target_os = "windows";
    assert!(matches!(plain.run(), Ok(Source::Cmake { .. })));
    plain.static_crt = true;
    assert!(err(plain).contains("crt-static"));
    // musl links its C library statically by default
    let mut musl = Case::new().vendored();
    musl.static_crt = true;
    assert!(musl.run().is_ok());
}

#[test]
fn manifest_round_trips_and_names_each_difference() {
    let mut expected = BTreeMap::new();
    expected.insert("a.h".to_string(), manifest::fnv1a(b"a"));
    expected.insert("b.h".to_string(), manifest::fnv1a(b"b"));
    assert_eq!(manifest::parse(&manifest::render(&expected)), Ok(expected.clone()));

    let mut actual = expected.clone();
    actual.insert("b.h".to_string(), manifest::fnv1a(b"changed"));
    actual.remove("a.h");
    actual.insert("c.h".to_string(), 1);
    assert_eq!(
        manifest::differences(&expected, &actual),
        ["missing: a.h", "different: b.h", "extra: c.h"]
    );
    assert!(manifest::differences(&expected, &expected).is_empty());
}

#[test]
fn fnv1a_matches_the_reference_values() {
    assert_eq!(manifest::fnv1a(b""), 0xcbf2_9ce4_8422_2325);
    assert_eq!(manifest::fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
}

/// Git for Windows checks text out with CRLF by default. Elsewhere other line endings are a change.
#[test]
fn manifest_ignores_crlf_line_endings_on_windows_only() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::temp_dir().join(format!("ergo-aeron-sys-crlf-{}", std::process::id()));
    std::fs::create_dir_all(&root)?;
    let mut hashes = Vec::new();
    for text in ["1.54.4\n", "1.54.4\r\n"] {
        std::fs::write(root.join("version.txt"), text)?;
        hashes.push(manifest::compute(&root)?);
    }
    std::fs::remove_dir_all(&root)?;
    assert_eq!(hashes[0] == hashes[1], cfg!(windows));
    Ok(())
}

#[test]
fn manifest_covers_headers_schema_and_version_only() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::temp_dir().join(format!("ergo-aeron-sys-manifest-{}", std::process::id()));
    let write = |rel: &str, body: &str| -> std::io::Result<()> {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().expect("has a parent"))?;
        std::fs::write(path, body)
    };
    write("aeron-client/src/main/c/aeronc.h", "h")?;
    write("aeron-client/src/main/c/concurrent/aeron_atomic.h", "h")?;
    write("aeron-client/src/main/c/aeronc.c", "c")?;
    write("aeron-archive/src/main/resources/archive/aeron-archive-codecs.xml", "x")?;
    write("version.txt", "1.54.4")?;
    let paths: Vec<String> = manifest::compute(&root)?.into_keys().collect();
    std::fs::remove_dir_all(&root)?;
    assert_eq!(
        paths,
        [
            "aeron-archive/src/main/resources/archive/aeron-archive-codecs.xml",
            "aeron-client/src/main/c/aeronc.h",
            "aeron-client/src/main/c/concurrent/aeron_atomic.h",
            "version.txt",
        ]
    );
    Ok(())
}
