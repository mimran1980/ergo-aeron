//! C compiler flags for the Aeron build. Pure functions, so `tests/build_logic.rs` can test them.

/// Atomics visible to ThreadSanitizer, swapped in only for `SANITIZE=thread`.
pub const TSAN_ATOMIC_HEADER: &str = include_str!("aeron_tsan_atomic.h");

/// `CMAKE_C_FLAGS_RELEASE` for `arch` (`CARGO_CFG_TARGET_ARCH`) and `vendor`
/// (`CARGO_CFG_TARGET_VENDOR`). The default runs on any CPU of the architecture;
/// `march` (`C_MARCH`) replaces that baseline.
pub fn release_c_flags(arch: &str, vendor: &str, march: Option<&str>) -> String {
    let mut flags = String::from("-O3 -DNDEBUG -funroll-loops");
    if vendor != "apple" {
        // In position-independent code gcc calls an exported function instead of inlining it, in case
        // another shared library replaces it at run time. Nothing can replace a function that is
        // linked statically. clang inlines without the flag, also for cross-language LTO.
        flags.push_str(" -fno-semantic-interposition");
    }
    match march.filter(|m| !m.is_empty()) {
        // On aarch64 a CPU name (neoverse-n1) needs -mcpu; -march takes only an architecture level.
        Some(cpu) if arch == "aarch64" && !cpu.starts_with("armv") => flags.push_str(&format!(" -mcpu={cpu}")),
        Some(march) => flags.push_str(&format!(" -march={march}")),
        None => match arch {
            "x86_64" => flags.push_str(" -march=x86-64 -mtune=generic"),
            "aarch64" if vendor != "apple" => flags.push_str(" -march=armv8-a"),
            // Apple's default CPU is already the platform baseline.
            _ => {}
        },
    }
    flags
}

/// `CMAKE_C_FLAGS` for MSVC: CMake's own defaults. MSVC unwinds through C frames without a flag.
/// Undeclared functions stay a warning (C4013), because Aeron's Windows code calls five of them.
/// Each returns `int` or nothing, so no pointer is cut short.
pub const MSVC_C_FLAGS: &str = "/DWIN32 /D_WINDOWS /W3";

/// `CMAKE_C_FLAGS_RELEASE` for MSVC. Aeron's own CMake adds `/MD`, the C runtime Rust links.
pub const MSVC_RELEASE_C_FLAGS: &str = "/O2 /Ob2 /DNDEBUG";

/// Extra `CMAKE_C_FLAGS` for the libraries staged into a Binary crate, for `target`
/// (cargo's `TARGET`) and `arch` (`CARGO_CFG_TARGET_ARCH`). Symbols stay in. A glibc 2.17 build
/// needs `_POSIX_C_SOURCE`, since `_DEFAULT_SOURCE` does not expose `strdup` and `strndup` under C11.
/// On x86-64 the assembler must not mark GOT loads relaxable: gcc 15 emits `push sym@GOTPCREL`,
/// which GNU ld 2.42 (Ubuntu 24.04) relaxes into a call, so a musl consumer built there crashed in
/// `aeron_driver_init`. The archives are linked by whatever `ld` the user has.
pub fn staged_c_flags(target: &str, arch: &str) -> String {
    if target.ends_with("-windows-msvc") {
        // Symbols in the objects, because a `.lib` cannot carry a separate `.pdb`
        return " /Z7".into();
    }
    let mut flags = String::from(" -g");
    if target.ends_with("-linux-gnu") {
        flags.push_str(" -D_POSIX_C_SOURCE=200809L");
    }
    if arch == "x86_64" {
        flags.push_str(" -Wa,-mrelax-relocations=no");
    }
    flags
}

/// `CMAKE_C_FLAGS_RELEASE` under cross-language LTO. LLVM inlines a C function into a Rust
/// caller only when the C target features are a subset of Rust's, so C targets exactly the
/// CPU rustc does (`rustc_cpu`, from `-Ctarget-cpu`; `None` keeps both on the target default).
pub fn lto_release_c_flags(arch: &str, rustc_cpu: Option<&str>) -> String {
    let mut flags = String::from("-O3 -DNDEBUG -funroll-loops");
    match rustc_cpu {
        // clang's -march=native on aarch64 picks a different CPU from rustc's native
        Some(cpu) if arch == "aarch64" => flags.push_str(&format!(" -mcpu={cpu}")),
        Some(cpu) => flags.push_str(&format!(" -march={cpu}")),
        None => {}
    }
    if arch == "x86_64" {
        // clang gives Ice Lake server and later Intel CPUs SGX, which LLVM's own CPU models
        // (and so rustc's) lack; Aeron uses no SGX
        flags.push_str(" -mno-sgx");
    }
    flags
}

/// The LLVM major version in `rustc -vV` (`LLVM version: 22.1.2`) or `clang --version`
/// (`clang version 22.1.8`) output.
pub fn llvm_major(version_output: &str) -> Option<u32> {
    version_output.lines().find_map(|line| {
        let rest = line
            .strip_prefix("LLVM version: ")
            .or_else(|| line.split_once("clang version ").map(|(_, v)| v))?;
        rest.split('.').next()?.trim().parse().ok()
    })
}

/// The C flags for cross-language LTO: `-flto` for `C_LTO` (`full`, the default, or `thin`),
/// and `--target` set to rustc's `target` (cargo's `TARGET`). Without it clang tags the bitcode
/// with its own default triple (`x86_64-pc-linux-gnu` on Debian and Ubuntu), and lld warns on
/// every C module linked into Rust's `x86_64-unknown-linux-gnu`. The cmake crate would pass
/// `--target` itself, but skips its compiler flags once `CMAKE_C_FLAGS` is defined.
pub fn c_lto_flags(kind: Option<&str>, target: &str) -> Result<String, String> {
    let lto = match kind.filter(|k| !k.is_empty()) {
        None | Some("full") => "-flto",
        Some("thin") => "-flto=thin",
        Some(other) => return Err(format!("ERGO_AERON_SYS_C_LTO={other} is not one of `full` or `thin`")),
    };
    Ok(format!("{lto} --target={target}"))
}
