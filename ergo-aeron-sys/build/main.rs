//! Finds or builds Aeron's static libraries and links them. See `decide.rs` for the order.

mod cflags;
mod decide;
mod manifest;

use decide::{Components, Inputs, Source};
use std::path::{Path, PathBuf};
use std::{env, fs};

/// Settings read as `ERGO_AERON_SYS_<NAME>`, each also with the target prefix.
const SETTINGS: [&str; 9] = [
    "SOURCE_DIR",
    "LIB_DIR",
    "FROM_SOURCE",
    "NO_VENDOR",
    "SANITIZE",
    "C_MARCH",
    "C_LTO",
    "C_DEBUG",
    "STAGE_DIR",
];

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn env_var(name: &str) -> Result<String, String> {
    env::var(name).map_err(|e| format!("{name}: {e}"))
}

fn run() -> Result<(), String> {
    let manifest_dir = PathBuf::from(env_var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env_var("OUT_DIR")?);
    let target = env_var("TARGET")?;
    let target_os = env_var("CARGO_CFG_TARGET_OS")?;
    println!("cargo::rerun-if-changed=build");
    println!("cargo::rerun-if-changed=src/bindings");
    println!("cargo::rerun-if-changed=codecs");
    println!("cargo::rerun-if-env-changed=DOCS_RS");
    for name in SETTINGS {
        for full in decide::env_names(&target, name) {
            println!("cargo::rerun-if-env-changed={full}");
        }
    }
    let var = |name: &str| {
        decide::env_names(&target, name)
            .iter()
            .find_map(|full| env::var(full).ok().filter(|v| !v.is_empty()))
    };

    let all_bindings = manifest_dir.join("src/bindings");
    let bindings = all_bindings.join(&target);
    if !bindings.is_dir() {
        let supported = fs::read_dir(&all_bindings)
            .map_err(|e| format!("reading src/bindings: {e}"))?
            .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect::<Vec<_>>();
        return Err(format!(
            "no Aeron bindings for target `{target}`; supported targets: {}. \
             To build without prebuilt libraries, enable the `vendored` feature on a target with bindings",
            supported.join(", ")
        ));
    }
    println!("cargo::metadata=bindings={}", bindings.display());
    println!("cargo::rustc-env=ERGO_AERON_SYS_BINDINGS={}", bindings.display());

    let components = Components {
        archive: env::var_os("CARGO_FEATURE_ARCHIVE").is_some(),
        media_driver: env::var_os("CARGO_FEATURE_MEDIA_DRIVER").is_some(),
    };
    let binary_crate_dirs: Vec<_> = env::vars_os()
        .filter_map(|(name, dir)| {
            let prefix = name.to_str()?.strip_suffix("_LIB_DIR")?;
            if !prefix.starts_with("DEP_AERON_BIN_") {
                return None;
            }
            let include = env::var_os(format!("{prefix}_INCLUDE"))?;
            Some((PathBuf::from(dir), PathBuf::from(include)))
        })
        .collect();
    let rustflags = env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
    let source = decide::decide(&Inputs {
        var: &var,
        docs_rs: env::var_os("DOCS_RS").is_some(),
        vendored: cfg!(feature = "vendored"),
        encoded_rustflags: &rustflags,
        binary_crate_dirs: &binary_crate_dirs,
        target: &target,
        target_os: &target_os,
        static_crt: env::var("CARGO_CFG_TARGET_FEATURE").is_ok_and(|f| f.split(',').any(|f| f == "crt-static")),
        // Not OPT_LEVEL: a dev profile with opt-level above 0 is a fair place for a Debug C build.
        // PROFILE is `release` for every profile that inherits from release, `cargo bench` included.
        release: env::var("PROFILE").as_deref() == Ok("release"),
    })?;

    // Binary crates never need a compiler probe.
    let (lib_dir, build, clang) = match &source {
        Source::DocsRs => {
            println!("cargo::rustc-env=ERGO_AERON_SYS_BUILD=docs.rs");
            return Ok(());
        }
        Source::LibDir { lib, src } => {
            // Cargo scans a directory for any change, so an edited header or rebuilt library reruns the checks.
            println!("cargo::rerun-if-changed={}", src.display());
            println!("cargo::rerun-if-changed={}", lib.display());
            check_tree(&manifest_dir, src)?;
            export_tree(src)?;
            (
                lib.clone(),
                format!("lib-dir {}", lib.display()),
                Some(c_compiler_is_clang()),
            )
        }
        Source::Cmake { external, reason } => {
            let src = external.clone().unwrap_or_else(ergo_aeron_src::source_dir);
            if external.is_some() {
                println!("cargo::rerun-if-changed={}", src.display());
                check_tree(&manifest_dir, &src)?;
            }
            let flags = CBuild {
                c_march: var("C_MARCH"),
                sanitize: var("SANITIZE"),
                debug: decide::wants_c_debug(&var)?,
                lto: decide::wants_linker_plugin_lto(&rustflags)
                    .then(|| var("C_LTO").unwrap_or_else(|| "full".to_string())),
                target_cpu: decide::rustc_target_cpu(&rustflags).map(str::to_string),
                target: target.clone(),
                stage_dir: var("STAGE_DIR").map(PathBuf::from),
            };
            println!("cargo::warning=building Aeron from source ({reason})");
            if let Some(s) = &flags.sanitize {
                println!("cargo::warning=ERGO_AERON_SYS_SANITIZE={s}: Aeron is built with the {s} sanitiser");
            }
            if flags.debug {
                println!(
                    "cargo::warning=ERGO_AERON_SYS_C_DEBUG: Aeron is built as a Debug build, with assertions and bounds checks"
                );
            }
            let lib = cmake_build(&manifest_dir, &src, components, &out_dir, &flags)?;
            // After the build: the cmake crate prints its own `root`, and Cargo keeps the last one.
            export_tree(&src)?;
            let mut kind = format!("source ({reason})");
            if external.is_some() {
                kind.push_str(&format!(" {}", src.display()));
            }
            // The LTO build always compiles with clang, whatever CC says.
            let clang = flags.lto.is_some() || c_compiler_is_clang();
            (lib, format!("{kind}{}", flags.describe()), Some(clang))
        }
        Source::Prebuilt { dir, include } => {
            for lib in decide::link_libs(components) {
                let file = dir.join(decide::library_file(&target_os, lib));
                if !file.is_file() {
                    return Err(format!(
                        "missing {}: set ERGO_AERON_SYS_FROM_SOURCE=1 or enable the `vendored` feature \
                         to build Aeron from source, or run `scripts/build-prebuilt.sh {target}` in the repository",
                        file.display()
                    ));
                }
                println!("cargo::rerun-if-changed={}", file.display());
            }
            println!("cargo::rerun-if-changed={}", include.display());
            export_tree(include)?;
            (dir.clone(), format!("prebuilt {target}"), None)
        }
    };

    #[cfg(feature = "test-loss")]
    build_loss_generators()?;
    println!("cargo::rustc-link-search=native={}", lib_dir.display());
    for lib in decide::link_libs(components) {
        println!("cargo::rustc-link-lib=static={lib}");
    }
    for lib in decide::system_libs(&target_os)? {
        println!("cargo::rustc-link-lib=dylib={lib}");
    }
    // clang, unlike gcc, turns the ring buffers' packed 64-bit atomics into __atomic_* calls
    // (measured on aarch64 Linux); the linker's default --as-needed drops it when unused.
    if target_os == "linux" && clang == Some(true) {
        println!("cargo::rustc-link-lib=dylib=atomic");
    }
    println!("cargo::rustc-env=ERGO_AERON_SYS_BUILD={build}");
    Ok(())
}

#[cfg(feature = "test-loss")]
fn build_loss_generators() -> Result<(), String> {
    let src = ergo_aeron_src::source_dir();
    let support = src.join("aeron-test-support/src/main/c");
    println!("cargo::rerun-if-changed={}", support.display());
    cc::Build::new()
        .extra_warnings(false) // Driver headers have unused callback parameters.
        .define("_GNU_SOURCE", None)
        .include(src.join("aeron-client/src/main/c"))
        .include(src.join("aeron-driver/src/main/c"))
        .file(support.join("aeron_data_in_range_loss_generator.c"))
        .file(support.join("aeron_setup_at_position_loss_generator.c"))
        .try_compile("aeron_targeted_loss")
        .map_err(|e| e.to_string())
}

/// Whether `CC`, as the cmake crate resolves it, is clang.
fn c_compiler_is_clang() -> bool {
    cc::Build::new().try_get_compiler().is_ok_and(|c| c.is_like_clang())
}

/// Fails when a user-supplied Aeron tree differs from the one the bindings were generated from.
fn check_tree(manifest_dir: &Path, src: &Path) -> Result<(), String> {
    let path = manifest_dir.join("build/headers.manifest");
    let expected = manifest::parse(&fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?)?;
    let actual = manifest::compute(src).map_err(|e| format!("hashing {}: {e}", src.display()))?;
    let diff = manifest::differences(&expected, &actual);
    if diff.is_empty() {
        return Ok(());
    }
    Err(format!(
        "the Aeron tree at {} does not match the headers ergo-aeron-sys's bindings were generated from:\n  {}\n\
         Use the Aeron version this crate bundles, or regenerate the bindings in a fork with `just regen`",
        src.display(),
        diff.join("\n  ")
    ))
}

/// Header and tree locations for crates that compile C against this Aeron (`DEP_AERON_*`).
fn export_tree(src: &Path) -> Result<(), String> {
    let version = fs::read_to_string(src.join("version.txt")).map_err(|e| format!("{}: {e}", src.display()))?;
    println!("cargo::metadata=root={}", src.display());
    println!("cargo::metadata=version={}", version.trim());
    println!(
        "cargo::metadata=include={}",
        src.join("aeron-client/src/main/c").display()
    );
    println!(
        "cargo::metadata=driver_include={}",
        src.join("aeron-driver/src/main/c").display()
    );
    println!(
        "cargo::metadata=archive_include={}",
        src.join("aeron-archive/src/main/c").display()
    );
    Ok(())
}

/// C build settings from the environment.
struct CBuild {
    /// Set only by scripts/build-prebuilt.sh to collect all three archives.
    stage_dir: Option<PathBuf>,
    c_march: Option<String>,
    /// `address` or `thread`.
    sanitize: Option<String>,
    /// CMake's Debug build: no `NDEBUG`, so Aeron's `assert`s and bounds checks run.
    debug: bool,
    /// `full` or `thin`, when the final binary links with `-Clinker-plugin-lto`.
    lto: Option<String>,
    /// rustc's `-Ctarget-cpu`, which the C follows under LTO.
    target_cpu: Option<String>,
    target: String,
}

impl CBuild {
    fn describe(&self) -> String {
        let mut out = String::new();
        if let Some(kind) = &self.lto {
            out.push_str(if kind == "thin" { " lto=thin" } else { " lto=fat" });
        }
        if let Some(cpu) = self
            .c_march
            .as_ref()
            .or(self.lto.as_ref().and(self.target_cpu.as_ref()))
        {
            out.push_str(&format!(" cpu={cpu}"));
        }
        if let Some(s) = &self.sanitize {
            out.push_str(&format!(" sanitize={s}"));
        }
        if self.debug {
            out.push_str(" debug");
        }
        out
    }
}

/// Builds the `_static` libraries with Aeron's own CMake, needing no Java, Gradle or network,
/// and returns the directory holding them.
fn cmake_build(
    manifest_dir: &Path,
    src: &Path,
    components: Components,
    out_dir: &Path,
    flags: &CBuild,
) -> Result<PathBuf, String> {
    let stubs = write_stubs(out_dir)?;
    if components.archive {
        let codecs = manifest_dir.join("codecs");
        let generated = out_dir.join("build/generated/c");
        copy_dir(&codecs, &generated).map_err(|e| format!("copying archive codecs from {}: {e}", codecs.display()))?;
    }

    // An undeclared libc function is a miscompile (pointers truncated to int), never a warning.
    // -fexceptions lets a Rust panic unwind through Aeron's C poll loops (the bindings mark them C-unwind).
    let target_os = env_var("CARGO_CFG_TARGET_OS")?;
    let msvc = target_os == "windows";
    let mut c_flags = if msvc {
        cflags::MSVC_C_FLAGS.to_string()
    } else {
        format!(
            "-fexceptions -fno-omit-frame-pointer \"-ffile-prefix-map={}=aeron\" -Werror=implicit-function-declaration",
            src.display()
        )
    };
    let mut config = cmake::Config::new(src);
    let arch = env_var("CARGO_CFG_TARGET_ARCH")?;
    if flags.stage_dir.is_some() {
        c_flags.push_str(&cflags::staged_c_flags(&flags.target, &arch));
    }
    let release_flags = match &flags.lto {
        Some(kind) => {
            c_flags.push(' ');
            c_flags.push_str(&cflags::c_lto_flags(Some(kind), &flags.target)?);
            use_lto_clang(&mut config)?;
            cflags::lto_release_c_flags(&arch, flags.target_cpu.as_deref())
        }
        None if msvc => cflags::MSVC_RELEASE_C_FLAGS.to_string(),
        None => cflags::release_c_flags(&arch, &env_var("CARGO_CFG_TARGET_VENDOR")?, flags.c_march.as_deref()),
    };
    // Set both ways: CMake keeps a cached option when the next configure in this OUT_DIR omits it.
    config.define(
        "SANITISE_BUILD",
        if flags.sanitize.as_deref() == Some("address") {
            "ON"
        } else {
            "OFF"
        },
    );
    match flags.sanitize.as_deref() {
        // Aeron's own sanitiser build: ASan with use-after-scope, UBSan, and LSan off AppleClang.
        Some("address") => c_flags.push_str(" -g"),
        Some("thread") => {
            c_flags.push_str(" -fsanitize=thread -g");
            // Aeron's volatile/fence and inline-assembly atomics are invisible to TSan, so
            // instrumented builds use compiler atomics. Quote includes precede CMake's -I paths.
            let include = out_dir.join("tsan-include");
            let concurrent = include.join("concurrent");
            fs::create_dir_all(&concurrent).map_err(|e| format!("{}: {e}", concurrent.display()))?;
            for name in ["aeron_atomic64_gcc_x86_64.h", "aeron_atomic64_c11.h"] {
                let path = concurrent.join(name);
                fs::write(&path, cflags::TSAN_ATOMIC_HEADER).map_err(|e| format!("{}: {e}", path.display()))?;
            }
            c_flags.push_str(&format!(" -iquote \"{}\"", include.display()));
            println!("cargo::metadata=tsan_include={}", include.display());
        }
        _ => {}
    }

    let on_off = |on: bool| if on { "ON" } else { "OFF" };
    let gradle = stubs.join(format!("gradle-noop{STUB_SUFFIX}"));
    // Windows' real paths start with `\\?\`, which Git does not match
    let ceiling = if msvc {
        src.to_path_buf()
    } else {
        fs::canonicalize(src).map_err(|e| format!("{}: {e}", src.display()))?
    };
    config
        .profile(if flags.debug { "Debug" } else { "Release" })
        // Aeron's build runs `git log` in its tree for the version SHA: a tree with no `.git` of its
        // own (a packaged crate) must not report the commit of a repository that encloses it.
        // Git compares the ceiling with real paths, so a symlinked tree is resolved first.
        .env("GIT_CEILING_DIRECTORIES", ceiling.parent().unwrap_or(&ceiling))
        .define("CMAKE_C_FLAGS", &c_flags)
        .define("CMAKE_C_FLAGS_RELEASE", &release_flags)
        .define("CMAKE_POSITION_INDEPENDENT_CODE", "ON")
        .define("AERON_TESTS", "OFF")
        .define("AERON_UNIT_TESTS", "OFF")
        .define("AERON_SYSTEM_TESTS", "OFF")
        .define("AERON_BUILD_SAMPLES", "OFF")
        .define("AERON_BUILD_DOCUMENTATION", "OFF")
        .define("AERON_INSTALL_TARGETS", "OFF")
        .define("BUILD_AERON_DRIVER", on_off(components.media_driver))
        .define("BUILD_AERON_ARCHIVE_API", on_off(components.archive))
        .define("GRADLE_WRAPPER", &gradle)
        .define("Java_JAVA_EXECUTABLE", stubs.join(format!("java{STUB_SUFFIX}")))
        .define("Java_JAR_EXECUTABLE", &gradle)
        .define("Java_JAVAC_EXECUTABLE", &gradle)
        .define("Java_JAVADOC_EXECUTABLE", &gradle)
        // Empty values keep CMake from finding libuuid, libbsd and arc4random on the host;
        // Aeron then uses its own fallbacks and the result does not depend on the machine.
        .define("LIBUUID_EXISTS", "")
        .define("LIBBSD_EXISTS", "")
        .define("UUID_H_EXISTS", "")
        .define("BSDSTDLIB_H_EXISTS", "")
        .define("UUID_GENERATE_PROTOTYPE_EXISTS", "")
        .define("ARC4RANDOM_PROTOTYPE_EXISTS", "");
    if components.media_driver {
        config.define("CMAKE_PROJECT_INCLUDE", manifest_dir.join("build/aeronmd.cmake"));
    }
    if target_os == "macos" {
        let min = env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "11.0".to_string());
        config.define("CMAKE_OSX_DEPLOYMENT_TARGET", min);
    }

    let mut targets = decide::link_libs(components);
    if flags.stage_dir.is_some() {
        // The driver embeds the client, but client-only consumers need the separate archive.
        targets.push("aeron_static");
    }
    let mut lib_dir = PathBuf::new();
    for target in targets {
        lib_dir = config.build_target(target).build().join("build/lib");
        // Visual Studio puts each build type in its own folder; with CMAKE_GENERATOR=Ninja there is none.
        if msvc && lib_dir.join("Release").is_dir() {
            lib_dir.push("Release");
        }
        if let Some(dir) = &flags.stage_dir {
            let name = decide::library_file(&target_os, target);
            fs::copy(lib_dir.join(&name), dir.join(&name))
                .map_err(|e| format!("staging {name} in {}: {e}", dir.display()))?;
        }
    }
    Ok(lib_dir)
}

/// Compiles with `CC`, which must be a clang of rustc's LLVM major for the linker to read its
/// bitcode, and archives with the llvm-ar and llvm-ranlib beside it.
fn use_lto_clang(config: &mut cmake::Config) -> Result<(), String> {
    use std::process::Command;
    println!("cargo::rerun-if-env-changed=CC");
    let output = |program: &str, args: &[&str]| {
        Command::new(program)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    };
    let rustc = env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let rustc_llvm = output(&rustc, &["-vV"])
        .as_deref()
        .and_then(cflags::llvm_major)
        .ok_or("cannot read rustc's LLVM version from `rustc -vV`")?;
    let clang = env::var("CC").unwrap_or_else(|_| "clang".into());
    let fix = format!(
        "-Clinker-plugin-lto (cross-language LTO) needs clang with LLVM {rustc_llvm}, as rustc uses: \
         install it (apt.llvm.org `clang-{rustc_llvm} lld-{rustc_llvm} llvm-{rustc_llvm}`) \
         and set CC to it, or remove -Clinker-plugin-lto from RUSTFLAGS"
    );
    let version = output(&clang, &["--version"]).ok_or_else(|| format!("`{clang} --version` failed. {fix}"))?;
    // Apple's clang numbers its own LLVM fork, whose bitcode rustc's LLVM cannot read.
    if version.contains("Apple clang") || cflags::llvm_major(&version) != Some(rustc_llvm) {
        return Err(format!(
            "{clang} is `{}`. {fix}",
            version.lines().next().unwrap_or_default()
        ));
    }
    let tool = |name: &str| {
        let path = output(&clang, &[&format!("-print-prog-name={name}")]).unwrap_or_default();
        let path = path.trim();
        if path.contains(std::path::MAIN_SEPARATOR) {
            Ok(path.to_string())
        } else {
            Err(format!("{name} not found next to {clang}. {fix}"))
        }
    };
    config
        .define("CMAKE_C_COMPILER", &clang)
        .define("CMAKE_AR", tool("llvm-ar")?)
        .define("CMAKE_RANLIB", tool("llvm-ranlib")?);
    // CI's LTO job checks for this line.
    println!("cargo::warning=cross-language LTO: Aeron C compiled to bitcode by {clang} (LLVM {rustc_llvm})");
    Ok(())
}

/// Windows runs a script only by its extension.
const STUB_SUFFIX: &str = if cfg!(windows) { ".bat" } else { "" };

/// A no-op for Gradle and the Java tools, and a `java` that only answers `-version`.
fn write_stubs(out_dir: &Path) -> Result<PathBuf, String> {
    let stubs = out_dir.join("stubs");
    fs::create_dir_all(&stubs).map_err(|e| format!("{}: {e}", stubs.display()))?;
    let (gradle, java) = if cfg!(windows) {
        (
            "@exit /b 0\r\n",
            "@echo openjdk version \"17.0.0\" 2021-09-14 1>&2\r\n@exit /b 0\r\n",
        )
    } else {
        (
            "#!/bin/sh\nexit 0\n",
            "#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then echo 'openjdk version \"17.0.0\" 2021-09-14' >&2; exit 0; fi\n\
             echo \"java stub: only -version is supported\" >&2\nexit 1\n",
        )
    };
    for (name, body) in [("gradle-noop", gradle), ("java", java)] {
        let path = stubs.join(format!("{name}{STUB_SUFFIX}"));
        fs::write(&path, body).map_err(|e| format!("{}: {e}", path.display()))?;
        make_executable(&path)?;
    }
    Ok(stubs)
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<(), String> {
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let dest = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &dest)?;
        } else {
            fs::copy(entry.path(), dest)?;
        }
    }
    Ok(())
}
