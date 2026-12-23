//! Regenerates what `ergo-aeron-sys` checks in from the bundled Aeron tree: the bindings for the
//! host target, with the native enums' Rust names and conversions, and the header manifest. Run through `just regen`, or `just regen-linux` for the
//! Linux targets.

#[path = "../../../ergo-aeron-sys/build/manifest.rs"]
#[allow(dead_code)] // shared with the build script, which uses the reading half
mod manifest;
mod reexport;

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use bindgen::EnumVariation;
use bindgen::callbacks::{IntKind, ParseCallbacks};

#[derive(Debug)]
struct AeronMacros;

impl ParseCallbacks for AeronMacros {
    fn int_macro(&self, name: &str, _value: i64) -> Option<IntKind> {
        use IntKind::{I16, I32, I64, U8};
        const SIZE: IntKind = IntKind::Custom {
            name: "usize",
            is_signed: false,
        };

        // A single * matches the part of the name that varies within a family.
        const TYPES: &[(&str, IntKind)] = &[
            // offer and try_claim return an int64_t position or failure.
            ("AERON_PUBLICATION_*", I64),
            // Archive positions and recording IDs are int64_t.
            ("AERON_NULL_VALUE", I64),
            ("AERON_NULL_POSITION", I64),
            ("AERON_ARCHIVE_PERSISTENT_SUBSCRIPTION_FROM_*", I64),
            // channel_status reads an int64_t counter value.
            ("AERON_COUNTER_CHANNEL_ENDPOINT_STATUS_*", I64),
            // The metadata reuse deadline is an int64_t timestamp.
            ("AERON_COUNTER_NOT_FREE_TO_REUSE", I64),
            // Counter registration, owner and reference IDs are int64_t.
            ("AERON_COUNTER_*_ID_DEFAULT", I64),
            // The counters reader returns int32_t IDs, type IDs and record states.
            ("AERON_NULL_COUNTER_ID", I32),
            ("AERON_COUNTER_*_TYPE_ID", I32),
            ("AERON_COUNTER_RECORD_*", I32),
            // aeron_errcode returns int and protocol error fields are int32_t.
            ("AERON_ERROR_CODE_*", I32),
            ("AERON_CLIENT_ERROR_*", I32),
            // The Archive maps int wire codes and reports int32_t client errors.
            ("AERON_ARCHIVE_ERROR_CODE_*", I32),
            ("AERON_ARCHIVE_CLIENT_ERROR_*", I32),
            ("ARCHIVE_ERROR_CODE_*", I32),
            // The frame header stores type in int16_t and flags in uint8_t.
            ("AERON_HDR_TYPE_*", I16),
            ("AERON_DATA_HEADER_*_FLAG", U8),
            ("AERON_DATA_HEADER_UNFRAGMENTED", U8),
            // Byte counts and counter offsetof values index Rust buffers.
            ("AERON_*_LENGTH", SIZE),
            ("AERON_*_LEN", SIZE),
            ("AERON_*_ALIGNMENT", SIZE),
            ("AERON_COUNTER_*_OFFSET", SIZE),
        ];
        TYPES.iter().find_map(|&(pattern, kind)| {
            let matches = match pattern.split_once('*') {
                Some((prefix, suffix)) => name.strip_prefix(prefix).is_some_and(|rest| rest.ends_with(suffix)),
                None => name == pattern,
            };
            matches.then_some(kind)
        })
    }
}

/// What `ergo-aeron-sys` compiles for each target, from the repository root: the canonical
/// `aeron.rs`, and the Component modules that re-export names from it.
const SYS_BINDINGS: &str = "ergo-aeron-sys/src/bindings";

/// The bindings of each Component alone, per target, from the repository root. The wrapper
/// generator reads them to tell which Component a type belongs to. They are never compiled and
/// never shipped.
const COMPONENT_BINDINGS: &str = "tools/regen/bindings";

/// One bindings file: its wrapper header, the Aeron directories it includes, and the extra
/// constants it lets through.
struct Component {
    name: &'static str,
    include_dirs: &'static [&'static str],
    extra_allowlist_vars: &'static [&'static str],
}

const CLIENT_C: &str = "aeron-client/src/main/c";

const COMPONENTS: [Component; 4] = [
    Component {
        name: "client",
        include_dirs: &[CLIENT_C],
        extra_allowlist_vars: &[],
    },
    Component {
        name: "archive",
        include_dirs: &["aeron-archive/src/main/c", CLIENT_C],
        extra_allowlist_vars: &["ARCHIVE_ERROR_CODE_.*"],
    },
    Component {
        name: "media_driver",
        include_dirs: &["aeron-driver/src/main/c", CLIENT_C],
        extra_allowlist_vars: &[],
    },
    // What the sys crate compiles, and the source of every name the three Component modules
    // re-export; the three above are the wrapper generator's inputs.
    Component {
        name: "aeron",
        include_dirs: &["aeron-driver/src/main/c", "aeron-archive/src/main/c", CLIENT_C],
        extra_allowlist_vars: &["ARCHIVE_ERROR_CODE_.*"],
    },
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    match env::args().nth(1).as_deref() {
        None => bindings(&repo),
        Some("--wrappers") => wrappers(&repo),
        Some(other) => Err(format!("unknown argument {other}: regen takes none, or --wrappers").into()),
    }
}

/// Writes `ergo-aeron`'s generated wrappers from every target's checked-in Component bindings:
/// the items all targets share, one file of target-only items per target, and the custom code.
/// Also writes every target's Component modules for `ergo-aeron-sys`, which come from the same
/// bindings.
fn wrappers(repo: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let out = repo.join(GENERATED);
    fs::create_dir_all(out.join("target"))?;
    for (file, text) in wrapper_files(repo)? {
        let path = out.join(file);
        fs::write(&path, text)?;
        eprintln!("wrote {}", path.display());
    }
    for target in targets(repo)? {
        write_reexports(repo, &target)?;
    }
    Ok(())
}

/// Every target with checked-in Component bindings, sorted. Target folders only: Finder and
/// macOS tar leave `.DS_Store` and `._*` files beside them.
fn targets(repo: &Path) -> std::io::Result<Vec<String>> {
    let mut targets = Vec::new();
    for entry in fs::read_dir(repo.join(COMPONENT_BINDINGS))? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            targets.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    targets.sort();
    Ok(targets)
}

/// Each Component module of `target` for `ergo-aeron-sys`: its path and the names it re-exports
/// from the target's canonical `aeron.rs`.
fn reexport_files(repo: &Path, target: &str) -> Result<Vec<(PathBuf, String)>, Box<dyn std::error::Error>> {
    let parse = |path: &Path| -> Result<syn::File, Box<dyn std::error::Error>> {
        syn::parse_file(&fs::read_to_string(path)?).map_err(|e| format!("{}: {e}", path.display()).into())
    };
    let sys = repo.join(SYS_BINDINGS).join(target);
    let canonical = reexport::Canonical::new(&parse(&sys.join("aeron.rs"))?)?;
    let mut files = Vec::with_capacity(WRAPPER_INPUTS.len());
    for input in &WRAPPER_INPUTS {
        let component = parse(&repo.join(COMPONENT_BINDINGS).join(target).join(input.file))?;
        let text = reexport::render(&component, &canonical).map_err(|e| format!("{target}/{}: {e}", input.file))?;
        files.push((sys.join(input.file), format_rust(repo, &text)?));
    }
    Ok(files)
}

/// Writes `target`'s Component modules for `ergo-aeron-sys`.
fn write_reexports(repo: &Path, target: &str) -> Result<(), Box<dyn std::error::Error>> {
    for (path, text) in reexport_files(repo, target)? {
        fs::write(&path, text)?;
        eprintln!("wrote {}", path.display());
    }
    Ok(())
}

/// Where `ergo-aeron`'s generated wrappers live, from the repository root.
const GENERATED: &str = "ergo-aeron/src/generated";

/// The bundled Aeron tree, from the repository root.
const AERON: &str = "ergo-aeron-src/aeron";

/// One input of the wrapper generator: a Component's bindings file, the C types it wraps, extra
/// custom code, and the C source folders of the Aeron libraries its feature links.
struct WrapperInput {
    file: &'static str,
    filter: fn(&str) -> bool,
    custom: &'static [&'static str],
    sources: &'static [&'static str],
}

/// In the order `merge_targets` takes them: client, archive, media driver.
const WRAPPER_INPUTS: [WrapperInput; 3] = [
    WrapperInput {
        file: "client.rs",
        filter: |t| t.starts_with("aeron_"),
        custom: &[],
        sources: &[CLIENT_C],
    },
    WrapperInput {
        file: "archive.rs",
        filter: |t| t.starts_with("aeron_"),
        custom: &[ergo_aeron_code_gen::CUSTOM_ARCHIVE_CODE],
        sources: &["aeron-archive/src/main/c", CLIENT_C],
    },
    WrapperInput {
        file: "media_driver.rs",
        // The driver's wrappers also cover the socket types its API takes; pthread internals stay out.
        filter: |t| !t.contains("pthread") && !t.contains("_t_"),
        custom: ergo_aeron_code_gen::CUSTOM_DRIVER_CODE,
        sources: &["aeron-driver/src/main/c", CLIENT_C],
    },
];

/// One input's bindings for `target`, parsed for the wrapper generator, keeping only the functions
/// its libraries define. A header can declare a function that another library defines (the
/// client's `aeron_is_driver_active` is in the driver) or that nothing does; its wrapper would
/// compile, then fail to link once called. One the driver defines comes back through the driver
/// input, so the merge gates it on `media-driver`.
fn parsed_component(
    repo: &Path,
    target: &str,
    input: &WrapperInput,
) -> Result<ergo_aeron_code_gen::CBinding, Box<dyn std::error::Error>> {
    let path = repo.join(COMPONENT_BINDINGS).join(target).join(input.file);
    let mut parsed = ergo_aeron_code_gen::parse_bindings_with_custom(&path, input.custom);
    let mut defined = defined_functions(repo, input.sources)?;
    if target.contains("-windows-") {
        // Aeron has functions for Windows alone, such as DLL hooks and look-alikes of pthread's.
        // They are not part of its API, which is the same on every target.
        let linux = repo
            .join(COMPONENT_BINDINGS)
            .join("x86_64-unknown-linux-gnu")
            .join(input.file);
        let linux = fs::read_to_string(linux)?;
        defined.retain(|name| linux.contains(&format!("pub fn {name}(")));
    }
    parsed.methods.retain(|m| defined.contains(&m.fn_name));
    for wrapper in parsed.wrappers.values_mut() {
        wrapper.methods.retain(|m| defined.contains(&m.fn_name));
    }
    Ok(parsed)
}

/// The C functions that the `.c` files under `dirs` of the Aeron tree define, as opposed to
/// declare or call.
fn defined_functions(repo: &Path, dirs: &[&str]) -> std::io::Result<BTreeSet<String>> {
    let sources = files_with(repo, dirs, "c")?;
    Ok(sources.iter().flat_map(|(_, text)| c_definitions(text)).collect())
}

/// Aeron's headers: the path of each in the Aeron tree, with `/` on every host, and its text.
fn headers(repo: &Path) -> std::io::Result<Vec<(String, String)>> {
    let dirs = WRAPPER_INPUTS.map(|input| input.sources[0]);
    let headers = files_with(repo, &dirs, "h")?.into_iter();
    let headers = headers.map(|(path, text)| (path.to_string_lossy().replace('\\', "/"), text));
    Ok(headers.collect())
}

/// The files under `dirs` of the Aeron tree with this extension: their paths in the tree and texts.
fn files_with(repo: &Path, dirs: &[&str], extension: &str) -> std::io::Result<Vec<(PathBuf, String)>> {
    let aeron = repo.join(AERON);
    let mut files = Vec::new();
    let mut pending: Vec<PathBuf> = dirs.iter().map(|dir| aeron.join(dir)).collect();
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|e| e == extension) {
                let text = fs::read_to_string(&path)?;
                files.push((path.strip_prefix(&aeron).unwrap_or(&path).to_owned(), text));
            }
        }
    }
    Ok(files)
}

/// The functions C source in Aeron's style defines: the name on an unindented line, its
/// parameter list followed by `{` before any `;`.
fn c_definitions(source: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut line_start = 0;
    for line in source.split_inclusive('\n') {
        let start = line_start;
        line_start += line.len();
        if !line.starts_with(|c: char| c.is_ascii_alphabetic()) {
            continue;
        }
        let Some(open) = line.find('(') else { continue };
        let name = line[..open]
            .trim_end()
            .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .next()
            .unwrap_or_default();
        let rest = &source[start + open..];
        if !name.is_empty() && rest.find(['{', ';']).is_some_and(|i| rest.as_bytes()[i] == b'{') {
            names.push(name.to_string());
        }
    }
    names
}

/// Each generated wrapper file's path under [`GENERATED`] and its formatted text.
fn wrapper_files(repo: &Path) -> Result<Vec<(PathBuf, String)>, Box<dyn std::error::Error>> {
    let headers = headers(repo)?;
    let missing = ergo_aeron_code_gen::Api::missing_headers(&headers);
    if !missing.is_empty() {
        return Err(format!("Aeron has no header {missing:?} any more: update code-gen/src/internals.rs").into());
    }
    let api = ergo_aeron_code_gen::Api::new(&headers);
    let mut inputs = Vec::new();
    for target in &targets(repo)? {
        let mut files = Vec::with_capacity(WRAPPER_INPUTS.len());
        let [client, archive, driver] = &WRAPPER_INPUTS;
        let mut client_bindings = parsed_component(repo, target, client)?;
        let mut archive_bindings = parsed_component(repo, target, archive)?;
        let mut driver_bindings = parsed_component(repo, target, driver)?;
        for (input, tokens) in [
            (
                client,
                ergo_aeron_code_gen::generate_wrappers(&mut client_bindings, client.filter, &api),
            ),
            (
                archive,
                ergo_aeron_code_gen::generate_wrappers(&mut archive_bindings, archive.filter, &api),
            ),
            (
                driver,
                ergo_aeron_code_gen::generate_driver_wrappers(
                    &mut driver_bindings,
                    &client_bindings,
                    driver.filter,
                    &api,
                ),
            ),
        ] {
            files.push(
                syn::parse2(tokens)
                    .map_err(|e| format!("{target}/{}: generated wrappers do not parse: {e}", input.file))?,
            );
        }
        let files: [syn::File; 3] = files.try_into().map_err(|_| "one wrapper file per input")?;
        inputs.push((target.clone(), files));
    }
    let merged = ergo_aeron_code_gen::merge::merge_targets(&inputs)?;
    for key in &merged.client_overrides {
        eprintln!("client form kept: {key}");
    }

    // Running rustfmt on the token stream preserves each
    // `#[doc = "..."]` as written, where a pretty-printer turns multi-line ones into block
    // comments whose indented C prose rustdoc then compiles as code.
    let render = |units: &[ergo_aeron_code_gen::merge::Unit]| ergo_aeron_code_gen::merge::render(units).to_string();
    let mut files = vec![(PathBuf::from("aeron.rs"), render(&merged.shared))];
    for (target, units) in &merged.per_target {
        files.push((Path::new("target").join(format!("{target}.rs")), render(units)));
    }
    files.push((
        PathBuf::from("aeron_custom.rs"),
        ergo_aeron_code_gen::CUSTOM_AERON_CODE.to_string(),
    ));
    files.push((
        PathBuf::from("aeron_custom_archive.rs"),
        ergo_aeron_code_gen::CUSTOM_ARCHIVE_CODE.to_string(),
    ));
    let header =
        "// @generated by `just regen` (ergo-aeron-regen --wrappers) from ergo-aeron-sys's bindings: do not edit.\n";
    files
        .into_iter()
        .map(|(file, body)| Ok((file, format_rust(repo, &format!("{header}\n{body}"))?)))
        .collect()
}

/// The files checked in under the generated folder `out`, sorted, as paths relative to it.
#[cfg(test)]
fn committed_files(out: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for dir in [Path::new(""), Path::new("target")] {
        for entry in fs::read_dir(out.join(dir))? {
            let name = entry?.file_name();
            // Finder metadata (`.DS_Store`, `._*`) is never checked in; `target/` is listed itself.
            if name.to_string_lossy().starts_with('.') || (dir.as_os_str().is_empty() && name == "target") {
                continue;
            }
            files.push(dir.join(name));
        }
    }
    files.sort();
    Ok(files)
}

/// Formats Rust source with rustfmt and the repository's `rustfmt.toml`.
fn format_rust(repo: &Path, source: &str) -> Result<String, Box<dyn std::error::Error>> {
    let mut child = Command::new("rustfmt")
        .args(["--edition=2024", "--emit=stdout"])
        .current_dir(repo)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("running rustfmt: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("rustfmt has no stdin")?;
    // Written from another thread: rustfmt can fill its stdout pipe before it has read all its input.
    let source = source.to_owned();
    let writer = std::thread::spawn(move || stdin.write_all(source.as_bytes()));
    let output = child.wait_with_output()?;
    writer.join().map_err(|_| "the rustfmt input thread panicked")??;
    if !output.status.success() {
        return Err("rustfmt failed on generated wrappers".into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

/// Regenerates the host target's raw bindings and the header manifest.
fn bindings(repo: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let repo = repo.to_path_buf();
    let aeron = repo.join(AERON);
    let hashes = manifest::compute(&aeron)?;
    if hashes.is_empty() {
        return Err(format!(
            "no Aeron headers under {}: is the submodule checked out?",
            aeron.display()
        )
        .into());
    }

    let sys_out = repo.join(SYS_BINDINGS).join(env!("REGEN_TARGET"));
    let component_out = repo.join(COMPONENT_BINDINGS).join(env!("REGEN_TARGET"));
    fs::create_dir_all(&sys_out)?;
    fs::create_dir_all(&component_out)?;
    // bindgen's macro fallback writes scratch files; keep them out of the source tree
    let scratch = env::temp_dir().join(format!("ergo-aeron-regen-{}", std::process::id()));
    fs::create_dir_all(&scratch)?;
    let resource_dir = clang_resource_dir()?;
    eprintln!("libclang: {}", bindgen::clang_version().full);
    for component in &COMPONENTS {
        let out = if component.name == "aeron" {
            &sys_out
        } else {
            &component_out
        };
        let file = out.join(format!("{}.rs", component.name));
        generate(component, &repo, &aeron, &scratch, resource_dir.as_deref())?.write_to_file(&file)?;
        let impls = ergo_aeron_code_gen::native_enum_impls(&ergo_aeron_code_gen::parse_bindings(&file));
        fs::OpenOptions::new()
            .append(true)
            .open(&file)?
            .write_all(impls.as_bytes())?;
        rustfmt(&file)?;
        eprintln!("wrote {}", file.display());
    }
    fs::remove_dir_all(&scratch)?;
    write_reexports(&repo, env!("REGEN_TARGET"))?;

    let manifest_path = repo.join("ergo-aeron-sys/build/headers.manifest");
    fs::write(&manifest_path, manifest::render(&hashes))?;
    eprintln!("wrote {} entries to {}", hashes.len(), manifest_path.display());
    Ok(())
}

fn generate(
    component: &Component,
    repo: &Path,
    aeron: &Path,
    scratch: &Path,
    resource_dir: Option<&str>,
) -> Result<bindgen::Bindings, Box<dyn std::error::Error>> {
    let header = repo.join(format!("tools/regen/wrappers/{}.h", component.name));
    // Match the CMAKE_C_STANDARD 11 used to compile the Aeron C sources.
    let mut builder = bindgen::Builder::default().clang_arg("-std=gnu11");
    for dir in component.include_dirs {
        builder = builder.clang_arg(format!("-I{}", aeron.join(dir).display()));
    }
    if let Some(dir) = resource_dir {
        builder = builder.clang_arg(format!("-resource-dir={dir}"));
    }
    builder = builder
        .parse_callbacks(Box::new(AeronMacros))
        .header(header.to_str().ok_or("wrapper header path is not UTF-8")?)
        .allowlist_function("aeron_.*")
        .allowlist_type("aeron_.*")
        .allowlist_var("AERON_.*")
        // bindgen's own evaluator skips macros that call function-like macros, so constants
        // such as `AERON_DATA_HEADER_BEGIN_FLAG (UINT8_C(0x80))` would otherwise be dropped
        .clang_macro_fallback()
        .clang_macro_fallback_build_dir(scratch)
        .rustified_enum("aeron_.*_enum")
        .default_enum_style(EnumVariation::Rust { non_exhaustive: false })
        .derive_debug(true)
        .derive_copy(true)
        .derive_eq(true)
        .derive_default(true)
        .derive_hash(true)
        .derive_partialeq(true)
        .formatter(bindgen::Formatter::None);
    for var in component.extra_allowlist_vars {
        builder = builder.allowlist_var(*var);
    }
    // Only these functions let a panic through, so only they and their handler types are
    // `C-unwind`. Every other handler catches its panic before returning to C.
    for name in ergo_aeron_code_gen::unwinding_names() {
        builder = builder.override_abi(bindgen::Abi::CUnwind, format!("^{name}$"));
    }
    Ok(builder.generate()?)
}

/// Formats with the repository's `rustfmt.toml` and the pinned toolchain's rustfmt, so the
/// output is the same on every host; bindgen's own call ignores the config.
fn rustfmt(file: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let status = Command::new("rustfmt")
        .arg("--edition=2024")
        .arg(file)
        .status()
        .map_err(|e| format!("running rustfmt: {e}"))?;
    if !status.success() {
        return Err(format!("rustfmt failed on {}", file.display()).into());
    }
    Ok(())
}

/// On Linux, libclang can resolve `<stdatomic.h>` to GCC's copy instead of the one bundled with
/// the clang parsing the headers, so pin clang's own resource directory there. A missing clang
/// would silently change the output, so it is an error.
fn clang_resource_dir() -> Result<Option<String>, Box<dyn std::error::Error>> {
    if !cfg!(target_os = "linux") {
        return Ok(None);
    }
    let output = Command::new("clang")
        .arg("-print-resource-dir")
        .output()
        .map_err(|e| format!("running `clang -print-resource-dir`: {e}"))?;
    let dir = String::from_utf8(output.stdout)?.trim().to_string();
    if !output.status.success() || dir.is_empty() {
        return Err("`clang -print-resource-dir` gave no directory".into());
    }
    Ok(Some(dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_families_match_the_c_api() -> Result<(), Box<dyn std::error::Error>> {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        for target in targets(&repo)? {
            for component in &COMPONENTS {
                let root = if component.name == "aeron" {
                    SYS_BINDINGS
                } else {
                    COMPONENT_BINDINGS
                };
                let file = repo.join(root).join(&target).join(format!("{}.rs", component.name));
                let bindings = ergo_aeron_code_gen::parse_bindings(&file);
                for constant in bindings.constants {
                    // String macros share prefixes with integer results.
                    if constant.c_type.starts_with('&') {
                        continue;
                    }
                    let expected = match AeronMacros.int_macro(&constant.name, 0) {
                        Some(IntKind::I64) => "i64",
                        Some(IntKind::I32) => "i32",
                        Some(IntKind::I16) => "i16",
                        Some(IntKind::U8) => "u8",
                        Some(IntKind::Custom { name, .. }) => name,
                        Some(other) => return Err(format!("unhandled macro type {other:?}").into()),
                        None => continue,
                    };
                    assert_eq!(constant.c_type, expected, "{}: {}", file.display(), constant.name);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn macro_types_follow_the_family_instead_of_the_value() {
        assert_eq!(
            AeronMacros.int_macro("AERON_COUNTER_NEW_TYPE_ID", 1),
            Some(IntKind::I32)
        );
        assert_eq!(
            AeronMacros.int_macro("AERON_PUBLICATION_NEW_RESULT", -7),
            Some(IntKind::I64)
        );
        assert_eq!(AeronMacros.int_macro("AERON_LOSS_GENERATOR_NULL_OFFSET", -1), None);
        assert_eq!(AeronMacros.int_macro("AERON_RB_PADDING_MSG_TYPE_ID", -1), None);
    }

    /// The checked-in wrappers are exactly what the generator makes from the checked-in bindings,
    /// with no file for a target that no longer has bindings. It parses and prints every wrapper,
    /// about 15 s of CPU, not waiting.
    #[test]
    fn committed_wrappers_match_the_generator() -> Result<(), Box<dyn std::error::Error>> {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let out = repo.join(GENERATED);
        let files = wrapper_files(&repo)?;
        for (file, generated) in &files {
            let committed = fs::read_to_string(out.join(file))?;
            let drift = committed.lines().zip(generated.lines()).position(|(c, g)| c != g);
            assert!(
                committed == *generated,
                "{} differs from the generator (first at line {}): run `just regen`",
                file.display(),
                drift.map_or_else(|| "end".to_string(), |i| (i + 1).to_string()),
            );
        }
        let mut generated: Vec<_> = files.iter().map(|(file, _)| file.clone()).collect();
        generated.sort();
        assert_eq!(
            committed_files(&out)?,
            generated,
            "{GENERATED} must hold exactly the generator's files: run `just regen` and remove any other"
        );
        Ok(())
    }

    /// Each target's Component modules are exactly what the generator makes from its checked-in
    /// bindings, and its folder holds nothing else the crate would ship: the Component bindings the
    /// wrapper generator reads live under `tools/regen`.
    #[test]
    fn committed_component_modules_match_the_generator() -> Result<(), Box<dyn std::error::Error>> {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let targets = targets(&repo)?;
        assert!(!targets.is_empty(), "no target has Component bindings");
        for target in &targets {
            let mut expected = vec![PathBuf::from("aeron.rs")];
            for (path, generated) in reexport_files(&repo, target)? {
                let committed = fs::read_to_string(&path)?;
                assert!(
                    committed == generated,
                    "{} differs from the generator: run `just regen`",
                    path.display()
                );
                expected.extend(path.file_name().map(PathBuf::from));
            }
            let mut shipped: Vec<PathBuf> = fs::read_dir(repo.join(SYS_BINDINGS).join(target))?
                .map(|entry| entry.map(|e| PathBuf::from(e.file_name())))
                .collect::<Result<_, _>>()?;
            shipped.retain(|name| !name.to_string_lossy().starts_with('.'));
            shipped.sort();
            expected.sort();
            assert_eq!(shipped, expected, "{target}: the sys crate compiles only these");
        }
        Ok(())
    }

    /// The generator is never published, so a doc example that imports it fails for a crates.io user.
    /// `committed_wrappers_match_the_generator` ties the checked-in files to the generator.
    #[test]
    fn wrappers_name_no_unpublished_crate() -> Result<(), Box<dyn std::error::Error>> {
        let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").join(GENERATED);
        for file in committed_files(&out)? {
            assert!(
                !fs::read_to_string(out.join(&file))?.contains("ergo_aeron_code_gen"),
                "{} names the unpublished generator crate",
                file.display()
            );
        }
        Ok(())
    }

    /// Every file in the generated folder counts, at its root as well as under `target/`.
    #[test]
    fn committed_files_lists_strays_at_the_root_and_under_target() -> Result<(), Box<dyn std::error::Error>> {
        let out = env::temp_dir().join(format!("ergo-aeron-regen-test-{}", std::process::id()));
        fs::create_dir_all(out.join("target"))?;
        for file in ["aeron.rs", "stray.rs", ".DS_Store", "target/x.rs", "target/._x.rs"] {
            fs::write(out.join(file), "")?;
        }
        let listed = committed_files(&out);
        fs::remove_dir_all(&out)?;
        let expected: Vec<PathBuf> = ["aeron.rs", "stray.rs", "target/x.rs"]
            .iter()
            .map(PathBuf::from)
            .collect();
        assert_eq!(listed?, expected);
        Ok(())
    }

    /// A wrapper for a function that no library of its feature defines compiles, then fails to
    /// link once called: each input keeps only the functions its libraries define.
    #[test]
    fn wrappers_call_only_functions_their_libraries_define() -> Result<(), Box<dyn std::error::Error>> {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut undefined = Vec::new();
        for input in &WRAPPER_INPUTS {
            let defined = defined_functions(&repo, input.sources)?;
            let parsed = parsed_component(&repo, env!("REGEN_TARGET"), input)?;
            let methods = parsed
                .methods
                .iter()
                .chain(parsed.wrappers.values().flat_map(|w| &w.methods));
            undefined.extend(
                methods
                    .filter(|m| !defined.contains(&m.fn_name))
                    .map(|m| format!("{}: {}", input.file, m.fn_name)),
            );
        }
        undefined.sort();
        undefined.dedup();
        assert!(
            undefined.is_empty(),
            "undefined in the linked libraries: {undefined:#?}"
        );
        Ok(())
    }

    /// Definitions count; declarations, calls and function-pointer typedefs do not.
    #[test]
    fn c_definitions_finds_only_definitions() {
        let source = "int aeron_declared(int a);\n\
            typedef int (*aeron_func_t)(void *);\n\
            bool aeron_defined(\n    const char *dir, int64_t t)\n{\n    \
            if (aeron_called(dir))\n    {\n        return true;\n    }\n    return aeron_other(t);\n}\n\
            static inline void *aeron_inline(void) { return NULL; }\n";
        assert_eq!(c_definitions(source), ["aeron_defined", "aeron_inline"]);
    }
}
