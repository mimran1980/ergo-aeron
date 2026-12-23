//! How the build script gets Aeron's native libraries: a pure function of the
//! features, environment and target, so every branch is unit-tested.

use std::path::PathBuf;

/// The Aeron Components this build links.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Components {
    pub archive: bool,
    pub media_driver: bool,
}

/// Where the native libraries come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// docs.rs: no native build and no link directives.
    DocsRs,
    /// Prebuilt libraries in `lib`, built from the Aeron tree at `src`.
    LibDir { lib: PathBuf, src: PathBuf },
    /// Only external trees need a header check. Otherwise compile the bundled source.
    Cmake {
        external: Option<PathBuf>,
        reason: &'static str,
    },
    /// A Binary crate's libraries.
    Prebuilt { dir: PathBuf, include: PathBuf },
}

/// Inputs the decision reads. `var` looks a variable up by its unprefixed name, the target-prefixed
/// form first (see [`env_names`]).
pub struct Inputs<'a> {
    pub var: &'a dyn Fn(&str) -> Option<String>,
    pub docs_rs: bool,
    pub vendored: bool,
    pub encoded_rustflags: &'a str,
    /// Library and header roots from the same Binary crate.
    pub binary_crate_dirs: &'a [(PathBuf, PathBuf)],
    pub target: &'a str,
    /// `CARGO_CFG_TARGET_OS`.
    pub target_os: &'a str,
    /// Whether `CARGO_CFG_TARGET_FEATURE` has `crt-static`.
    pub static_crt: bool,
    /// Whether the build uses a release profile (`PROFILE` is `release`).
    pub release: bool,
}

/// The two names a setting is read under, most specific first: `<TARGET>_ERGO_AERON_SYS_<NAME>`
/// with the target in upper case and `-` as `_`, then `ERGO_AERON_SYS_<NAME>`.
pub fn env_names(target: &str, name: &str) -> [String; 2] {
    let prefix = target.to_ascii_uppercase().replace('-', "_");
    [
        format!("{prefix}_ERGO_AERON_SYS_{name}"),
        format!("ERGO_AERON_SYS_{name}"),
    ]
}

/// The `-C` options in `CARGO_ENCODED_RUSTFLAGS`, written `-Cname=value`, `-C name=value`,
/// `--codegen=name=value` or `--codegen name=value`.
fn codegen_options(encoded_rustflags: &str) -> impl Iterator<Item = &str> {
    let flags: Vec<&str> = encoded_rustflags.split('\u{1f}').collect();
    (0..flags.len()).filter_map(move |i| match flags[i].strip_prefix("-C") {
        Some("") => flags.get(i + 1).copied(),
        Some(option) => Some(option),
        None if flags[i] == "--codegen" => flags.get(i + 1).copied(),
        None => flags[i].strip_prefix("--codegen="),
    })
}

/// Whether `CARGO_ENCODED_RUSTFLAGS` asks for cross-language LTO; the last option wins, as in rustc.
pub fn wants_linker_plugin_lto(encoded_rustflags: &str) -> bool {
    codegen_options(encoded_rustflags)
        .filter_map(|option| option.strip_prefix("linker-plugin-lto"))
        .last()
        .is_some_and(|value| !matches!(value, "=n" | "=no" | "=off" | "=false"))
}

/// The last `-Ctarget-cpu` in `CARGO_ENCODED_RUSTFLAGS`.
pub fn rustc_target_cpu(encoded_rustflags: &str) -> Option<&str> {
    codegen_options(encoded_rustflags)
        .filter_map(|option| option.strip_prefix("target-cpu="))
        .last()
}

/// Whether the switch `name` is on: `1` or `true`. `0`, `false`, an empty value or none is off.
/// Any other value is an error, because a typo would otherwise pick the build by accident.
fn switch(var: &dyn Fn(&str) -> Option<String>, name: &str) -> Result<bool, String> {
    match var(name).as_deref() {
        None | Some("" | "0" | "false") => Ok(false),
        Some("1" | "true") => Ok(true),
        Some(other) => Err(format!(
            "ERGO_AERON_SYS_{name}={other}: use `1` or `true` to turn it on, `0` or `false` to turn it off"
        )),
    }
}

/// Whether `C_DEBUG` asks for a Debug build of Aeron's C code.
pub fn wants_c_debug(var: &dyn Fn(&str) -> Option<String>) -> Result<bool, String> {
    switch(var, "C_DEBUG")
}

/// Picks the source of the native libraries, or explains why there is none.
pub fn decide(inputs: &Inputs) -> Result<Source, String> {
    if inputs.docs_rs {
        return Ok(Source::DocsRs);
    }
    let var = |name: &str| (inputs.var)(name).filter(|v| !v.is_empty());
    let c_debug = wants_c_debug(inputs.var)?;
    let from_source = switch(inputs.var, "FROM_SOURCE")?;
    let no_vendor = switch(inputs.var, "NO_VENDOR")?;
    let sanitize = var("SANITIZE");
    let lto = wants_linker_plugin_lto(inputs.encoded_rustflags);
    // Before the other checks, whose advice does not apply on Windows
    if inputs.target_os == "windows" {
        if inputs.static_crt {
            return Err(
                "Aeron's C code links the C runtime as a DLL on Windows: remove -Ctarget-feature=+crt-static \
                 from RUSTFLAGS and ship the Visual C++ runtime with your program"
                    .into(),
            );
        }
        // C_DEBUG would also link the debug C runtime, and Rust links the release one.
        if lto || sanitize.is_some() || c_debug || var("C_MARCH").is_some() {
            return Err(
                "on Windows, Aeron builds with MSVC's default Release options only: unset \
                 ERGO_AERON_SYS_SANITIZE, ERGO_AERON_SYS_C_DEBUG and ERGO_AERON_SYS_C_MARCH, and remove \
                 -Clinker-plugin-lto from RUSTFLAGS"
                    .into(),
            );
        }
    }
    if c_debug && inputs.release {
        return Err(
            "ERGO_AERON_SYS_C_DEBUG=1 in a release build would leave Aeron's C code unoptimised, and cargo hides \
             a dependency's warnings: unset it, or build with a dev profile"
                .into(),
        );
    }
    if let Some(s) = &sanitize
        && s != "address"
        && s != "thread"
    {
        return Err(format!("ERGO_AERON_SYS_SANITIZE={s}: use `address` or `thread`"));
    }
    if lto && inputs.target_os == "macos" {
        return Err(
            "-Clinker-plugin-lto is not supported on macOS: Apple's linker rejects rustc's LTO flags \
                    and Apple clang's bitcode does not match rustc's LLVM"
                .into(),
        );
    }
    if lto
        && let Some(cpu) = var("C_MARCH")
        && Some(cpu.as_str()) != rustc_target_cpu(inputs.encoded_rustflags)
    {
        return Err(
            "with -Clinker-plugin-lto, ERGO_AERON_SYS_C_MARCH must match rustc's -Ctarget-cpu \
                    or be unset so C follows rustc"
                .into(),
        );
    }
    // Relative paths would resolve differently in each build script that reads DEP_AERON_*.
    let path = |name: &str| match var(name).map(PathBuf::from) {
        Some(p) if !p.is_absolute() => Err(format!(
            "ERGO_AERON_SYS_{name}={} must be an absolute path",
            p.display()
        )),
        p => Ok(p),
    };
    let source_dir = path("SOURCE_DIR")?;

    if let Some(lib) = path("LIB_DIR")? {
        let Some(src) = source_dir else {
            return Err(
                "ERGO_AERON_SYS_LIB_DIR also needs ERGO_AERON_SYS_SOURCE_DIR: the Aeron tree the \
                        libraries were built from, so the bindings can be checked against its headers"
                    .into(),
            );
        };
        if sanitize.is_some() || lto || c_debug {
            return Err(
                "ERGO_AERON_SYS_LIB_DIR links your libraries as they are, so it cannot apply \
                        ERGO_AERON_SYS_SANITIZE, ERGO_AERON_SYS_C_DEBUG or -Clinker-plugin-lto: unset LIB_DIR to build from source"
                    .into(),
            );
        }
        return Ok(Source::LibDir { lib, src });
    }
    if source_dir.is_some() {
        return Ok(Source::Cmake {
            external: source_dir,
            reason: "ERGO_AERON_SYS_SOURCE_DIR",
        });
    }
    let reason = if from_source {
        Some("ERGO_AERON_SYS_FROM_SOURCE")
    } else if lto {
        Some("cross-language LTO")
    } else if sanitize.is_some() {
        Some("ERGO_AERON_SYS_SANITIZE")
    } else if c_debug {
        // Prebuilt libraries are Release builds.
        Some("ERGO_AERON_SYS_C_DEBUG")
    } else if var("C_MARCH").is_some() {
        // Prebuilt libraries target the architecture baseline.
        Some("ERGO_AERON_SYS_C_MARCH")
    } else {
        (inputs.vendored && !no_vendor).then_some("vendored")
    };
    if let Some(reason) = reason {
        if no_vendor {
            let detail = if lto { " to produce LLVM bitcode" } else { "" };
            return Err(format!(
                "{reason} needs a source build{detail}: unset ERGO_AERON_SYS_NO_VENDOR or set ERGO_AERON_SYS_SOURCE_DIR"
            ));
        }
        return Ok(Source::Cmake { external: None, reason });
    }
    match inputs.binary_crate_dirs {
        [(dir, include)] => Ok(Source::Prebuilt {
            dir: dir.clone(),
            include: include.clone(),
        }),
        [] => Err(format!(
            "no prebuilt Aeron for {}: enable the `vendored` feature to build from source with CMake and a C compiler",
            inputs.target
        )),
        dirs => Err(format!("more than one prebuilt Aeron library directory: {dirs:?}")),
    }
}

/// Static libraries to link, dependants first: the archive client calls the client, and the
/// driver library embeds the whole client, so it replaces the client library.
pub fn link_libs(components: Components) -> Vec<&'static str> {
    let mut libs = Vec::with_capacity(2);
    if components.archive {
        libs.push("aeron_archive_c_client_static");
    }
    libs.push(if components.media_driver {
        "aeron_driver_static"
    } else {
        "aeron_static"
    });
    libs
}

/// The file name of the static library `lib` on `target_os`.
pub fn library_file(target_os: &str, lib: &str) -> String {
    if target_os == "windows" {
        format!("{lib}.lib")
    } else {
        format!("lib{lib}.a")
    }
}

/// System libraries the static Aeron libraries need, after them on the link line.
pub fn system_libs(target_os: &str) -> Result<&'static [&'static str], String> {
    match target_os {
        "linux" => Ok(&["pthread", "m", "dl"]),
        "macos" => Ok(&["pthread", "m"]),
        "windows" => Ok(&["shell32", "iphlpapi", "ws2_32"]),
        other => Err(format!("ergo-aeron-sys does not support target_os `{other}`")),
    }
}
