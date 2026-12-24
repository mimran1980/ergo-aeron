#![allow(improper_ctypes_definitions)]
#![allow(non_upper_case_globals)]
#![allow(non_camel_case_types)]
#![allow(non_snake_case)]
#![allow(clippy::all)]
#![allow(unused_unsafe)]
#![allow(unused_variables)]
#![doc = include_str!("../README.md")]

mod arg_classifier;
mod c_facts;
mod common;
mod constant_enums;
mod convenience;
mod generator;
mod internals;
pub mod merge;
mod native_enums;
mod native_types;
mod parser;
mod string_views;
#[cfg(test)]
mod test_bindings;
mod thread_safety;

pub use arg_classifier::*;
pub use c_facts::unwinding_names;
pub use common::*;
pub use generator::*;
pub use internals::Api;
pub use native_types::NativeTypeMetadata;
pub use parser::*;

// Resource tests in this crate use Rust stand-ins for C and have no native TLS.
impl AeronCError {
    fn from_status(status: i32) -> Self {
        Self::from_code(status)
    }
}

/// Stands in for a client in resource tests: whether it has closed.
#[allow(dead_code)]
struct TestClient(bool);

impl<T: NativeResource> ManagedCResource<T> {
    /// The version for real clients is in `aeron_custom.rs`.
    fn closed_if_client(dependency: &dyn std::any::Any) -> Option<bool> {
        dependency.downcast_ref::<TestClient>().map(|client| client.0)
    }
}

use c_facts::{TypeFact, family};
use proc_macro2::TokenStream;
use std::collections::BTreeSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

pub const CUSTOM_AERON_CODE: &str = include_str!("./aeron_custom.rs");
pub const CUSTOM_ARCHIVE_CODE: &str = include_str!("./aeron_custom_archive.rs");
/// The media driver's hand-written methods. They stay in `ergo-aeron`, which compiles them itself
pub const CUSTOM_DRIVER_CODE: &[&str] = &[
    include_str!("../../ergo-aeron/src/media_driver/mod.rs"),
    include_str!("../../ergo-aeron/src/media_driver/extensions/idle.rs"),
];
pub const COMMON_CODE: &str = include_str!("./common.rs");

/// Drops the C types that get no generated wrapper. For the native assemblers, `aeron_custom.rs` has
/// owned ones that drive them directly: `FragmentAssembler`, `AeronImageFragmentAssembler` and their
/// controlled forms
fn remove_unwrapped_types(bindings: &mut CBinding) {
    let assemblers = bindings
        .wrappers
        .keys()
        .filter(|name| family::is_fragment_assembler(name));
    let replaced: Vec<_> = assemblers
        .map(|native| {
            let class = snake_to_pascal_case(native);
            // Those of a subscription are the usual ones, so their names are short
            let short = class.strip_prefix("Aeron").filter(|name| !name.starts_with("Image"));
            (native.clone(), short.unwrap_or(&class).to_owned())
        })
        .collect();
    bindings
        .wrappers
        .retain(|name, wrapper| !family::is_fragment_assembler(name) && !wrapper.has(TypeFact::Unwrapped));
    bindings.handlers.retain(|handler| !handler.has(TypeFact::Unwrapped));
    for wrapper in bindings.wrappers.values_mut() {
        // Fields pointing at a removed assembler would otherwise get a public raw pointer getter
        wrapper
            .fields
            .retain(|field| !family::is_fragment_assembler(field.base_type()));
        // Without their wrappers the C docs would name the native assembler types, so point
        // them at the hand-written replacements instead
        for docs in std::iter::once(&mut wrapper.docs).chain(wrapper.methods.iter_mut().map(|m| &mut m.docs)) {
            *docs = std::mem::take(docs)
                .into_iter()
                .map(|doc| {
                    replaced
                        .iter()
                        .fold(doc, |doc, (native, class)| doc.replace(native, &format!("`{class}`")))
                })
                .collect();
        }
    }
}

/// The native enums' Rust-name constants and checked integer conversions, for `ergo-aeron-regen`
/// to append to the raw bindings it writes: only the crate that defines the enums may hold them.
pub fn native_enum_impls(bindings: &CBinding) -> String {
    native_enums::impls(&bindings.enums).to_string()
}

/// Generate the current Rust wrappers from parsed, target-specific C bindings.
/// This does not run bindgen, rustfmt, or any native build tools.
pub fn generate_wrappers(bindings: &mut CBinding, wrapper_type_filter: fn(&str) -> bool, api: &Api) -> TokenStream {
    generate_component(bindings, wrapper_type_filter, |_| DriverSurface::Public, api)
}

/// Keep platform records used by callable wrappers and callbacks, including nested
/// fields such as a socket message's iovec. A self-link in a platform record or a
/// field in a private driver implementation does not make a Rust API.
fn public_records(bindings: &CBinding, surface: impl Fn(&str) -> DriverSurface) -> BTreeSet<String> {
    let mut pending = Vec::new();
    for wrapper in bindings.wrappers.values() {
        if surface(&wrapper.type_name) == DriverSurface::Public
            && (family::is_aeron(&wrapper.type_name) || !wrapper.methods.is_empty())
        {
            pending.push(wrapper.type_name.as_str());
        }
    }
    for handler in &bindings.handlers {
        pending.extend(handler.args.iter().chain([&handler.return_type]).map(Arg::base_type));
    }
    let mut used = BTreeSet::new();
    while let Some(name) = pending.pop() {
        let Some(wrapper) = bindings.wrappers.get(name) else {
            continue;
        };
        if surface(name) != DriverSurface::Public || !used.insert(name.to_owned()) {
            continue;
        }
        pending.extend(wrapper.fields.iter().map(Arg::base_type));
        for method in &wrapper.methods {
            pending.extend(method.arguments.iter().chain([&method.return_type]).map(Arg::base_type));
        }
    }
    used
}

/// Methods need the callback signatures first, but the callback definitions come last.
fn render_handlers(bindings: &mut CBinding, internal: &BTreeSet<String>) -> TokenStream {
    let mut handlers = bindings.handlers.clone();
    let mut stream = TokenStream::new();
    for handler in &mut handlers {
        let is_internal = internal.contains(&handler.type_name);
        stream.extend(gate_items(is_internal, generate_handlers(handler, bindings)));
    }
    bindings.handlers = handlers;
    stream
}

/// Puts the items behind the `internals` feature if they belong to one of Aeron's internals
fn gate_items(is_internal: bool, items: TokenStream) -> TokenStream {
    if !is_internal {
        return items;
    }
    let file: syn::File = syn::parse2(items).expect("the generated items parse");
    let is_empty =
        |item: &syn::Item| matches!(item, syn::Item::Impl(item) if item.trait_.is_none() && item.items.is_empty());
    internals::gate(file.items.into_iter().filter(|item| !is_empty(item)))
}

fn generate_component(
    bindings: &mut CBinding,
    wrapper_type_filter: fn(&str) -> bool,
    surface: impl Fn(&str) -> DriverSurface,
    api: &Api,
) -> TokenStream {
    remove_unwrapped_types(bindings);
    let internal = api.internal_types(bindings, |name| surface(name) == DriverSurface::Public);
    for wrapper in bindings.wrappers.values_mut() {
        let functions = wrapper.methods.iter().map(|method| &method.fn_name);
        wrapper.internal_functions = functions.filter(|name| !api.has_function(name)).cloned().collect();
    }
    let handlers = render_handlers(bindings, &internal);

    // Preserve the full native graph for field layout and ownership analysis.
    let used = public_records(bindings, &surface);
    let mut stream = TokenStream::new();
    let mut needs_common_code = true;
    for wrapper in bindings
        .wrappers
        .values()
        .filter(|wrapper| wrapper_type_filter(&wrapper.type_name))
        .filter(|wrapper| family::is_aeron(&wrapper.type_name) || used.contains(&wrapper.type_name))
    {
        let is_internal = internal.contains(&wrapper.type_name);
        let include_common_code = needs_common_code && !is_internal;
        needs_common_code &= is_internal;
        let items = generate_wrapper(
            &surface,
            wrapper,
            &bindings.wrappers,
            include_common_code,
            false,
            true,
            &bindings.handlers,
            &bindings.constants,
        );
        stream.extend(gate_items(is_internal, items));
    }
    stream.extend(convenience::system_counter_enum(&bindings.constants));
    stream.extend(constant_enums::generate(&bindings.constants));
    stream.extend(native_enums::generate(&bindings.enums));
    stream.extend(handlers);
    stream
}

/// Minimal stubs of `AeronArchiveError` and a hand-written method for the `archive` trybuild test
/// only. The real ones live in `aeron_custom_archive.rs`, which depends on ergo-aeron's hand-written
/// archive types, which the isolated trybuild compile cannot see. Generated `aeron_archive_t`
/// methods only call `from_code` and `with_message`, so a bare struct suffices.
#[cfg(test)]
const TRYBUILD_ARCHIVE_ERROR_STUB: &str = r#"
    #[derive(Debug, Clone)]
    pub struct AeronArchiveError { pub code: i32, pub message: std::borrow::Cow<'static, str> }
    impl AeronArchiveError { pub fn from_code(code: i32) -> Self { Self { code, message: "".into() } }
        pub fn from_answer_number() -> Self { Self::from_code(-1) }
        pub fn with_message(code: i32, message: &'static str) -> Self { Self { code, message: message.into() } } }
    impl std::fmt::Display for AeronArchiveError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "archive error {}", self.code) }
    }
    impl std::error::Error for AeronArchiveError {}
    impl From<AeronArchiveError> for AeronCError { fn from(error: AeronArchiveError) -> Self { Self::from_code(error.code) } }
    macro_rules! typed { ($($name:ident($raw:ty)),+) => { $(
        #[derive(Debug, Clone, Copy)]
        pub struct $name($raw);
        impl From<$raw> for $name { fn from(raw: $raw) -> Self { Self(raw) } }
        impl From<$name> for $raw { fn from(value: $name) -> Self { value.0 } }
    )+ } }
    typed!(AutoStop(bool), RecordingSubscriptionId(i64), ReplaySessionId(i64));
    pub use bindings::aeron_archive_source_location_en as SourceLocation;
    impl<S: ResourceStorage<aeron_archive_context_t>> AeronArchiveContext<S> {
        fn retained_aeron(&self) -> Result<Aeron, AeronCError> { Err(AeronCError::from_code(-1)) }
    }
    impl<S: ResourceStorage<aeron_archive_replay_merge_t>> AeronArchiveReplayMerge<S> {
        fn answer_error(&self, status: i32) -> AeronCError { AeronCError::from_status(status) }
    }
"#;

pub fn append_to_file(file_path: &str, code: &str) -> std::io::Result<()> {
    let path = Path::new(file_path);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let mut file = OpenOptions::new().create(true).write(true).append(true).open(path)?;

    writeln!(file, "\n{}", code)?;

    Ok(())
}

#[allow(dead_code)]
pub fn format_with_rustfmt(code: &str) -> Result<String, std::io::Error> {
    // Published crates have no workspace rustfmt.toml, and rustfmt on stdin defaults to edition 2015
    let mut rustfmt = Command::new("rustfmt")
        .args(["--edition", "2024"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;

    if let Some(mut stdin) = rustfmt.stdin.take() {
        stdin.write_all(code.as_bytes())?;
    }

    let output = rustfmt.wait_with_output()?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            format!("rustfmt failed: {}", stderr),
        ));
    }

    let formatted_code = String::from_utf8_lossy(&output.stdout).to_string();

    // Empty output is an error unless the input was empty or whitespace only
    if !code.trim().is_empty() && formatted_code.trim().is_empty() {
        Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            "rustfmt produced empty output",
        ))
    } else {
        Ok(formatted_code)
    }
}

#[allow(dead_code)]
pub fn format_token_stream(tokens: TokenStream) -> String {
    let code = tokens.to_string();

    match format_with_rustfmt(&code) {
        Ok(formatted_code) if !formatted_code.trim().is_empty() => formatted_code,
        _ => code.replace("{", "{\n"), // Fallback to unformatted code in case of error
    }
}

#[cfg(test)]
mod tests {
    use crate::c_facts::family;
    use crate::generator::MEDIA_DRIVER_BINDINGS;
    use crate::parser::parse_bindings;
    use crate::test_bindings::{archive, client, driver};
    use crate::{
        ARCHIVE_BINDINGS, CLIENT_BINDINGS, CUSTOM_AERON_CODE, TRYBUILD_ARCHIVE_ERROR_STUB, format_with_rustfmt,
    };
    use proc_macro2::TokenStream;
    use quote::ToTokens;
    use std::fs;

    // Valgrind reports false positives on these pure-Rust parsing and code generation tests
    fn running_under_valgrind() -> bool {
        std::env::var_os("ERGO_AERON_VALGRIND").is_some()
    }

    /// Build all three components together so they share one trybuild invocation.
    #[test]
    #[cfg(not(target_os = "windows"))] // the generated bindings have different sizes
    fn generated_wrappers_compile() -> std::io::Result<()> {
        if running_under_valgrind() {
            return Ok(());
        }

        let [client, driver, archive] = std::thread::scope(|scope| {
            let client = scope.spawn(|| compile_fixture("client.rs", CLIENT_BINDINGS));
            let media_driver = scope.spawn(|| compile_fixture("media_driver.rs", MEDIA_DRIVER_BINDINGS));
            let archive = compile_fixture("archive.rs", ARCHIVE_BINDINGS);
            [client.join().unwrap(), media_driver.join().unwrap(), archive]
        });
        let files = [client?, driver?, archive?];
        let t = trybuild::TestCases::new();
        for file in files {
            t.pass(file);
        }
        Ok(())
    }

    /// The constants that the custom code reads from the driver's headers. ergo-aeron has every
    /// component's constants whatever its features, but one component's bindings do not.
    fn driver_names() -> String {
        MEDIA_DRIVER_BINDINGS
            .lines()
            .filter(|line| {
                [
                    "_FLOW_CONTROL_STRATEGY_NAME:",
                    "_CC_PARAM_VALUE:",
                    "pub const AERON_COUNTER_CHANNEL_ENDPOINT_STATUS_",
                ]
                .iter()
                .any(|name| line.contains(name))
            })
            .map(|line| format!("{line}\n"))
            .collect()
    }

    /// Format each component once, including every wrapper, enum and handler.
    #[cfg(not(target_os = "windows"))]
    fn compile_fixture(file: &str, raw: &str) -> std::io::Result<std::path::PathBuf> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut bindings = parse_bindings(&crate::test_bindings::path(file));
        assert_eq!(
            "AeronImageFragmentAssembler",
            bindings.wrappers["aeron_image_fragment_assembler_t"].class_name
        );
        if file == "client.rs" {
            assert_eq!(
                0,
                bindings.methods.len(),
                "expected all methods to have been matched {:#?}",
                bindings.methods
            );
        }

        let driver = file == "media_driver.rs";
        let mut stream = TokenStream::new();
        crate::remove_unwrapped_types(&mut bindings);
        let handlers = crate::render_handlers(&mut bindings, &Default::default());
        for (p, w) in bindings
            .wrappers
            .values()
            .filter(|w| !driver || (!w.type_name.contains("pthread") && !w.type_name.contains("_t_")))
            .enumerate()
        {
            stream.extend(crate::generate_rust_code(
                w,
                &bindings.wrappers,
                p == 0,
                true,
                true,
                &bindings.handlers,
                &bindings.constants,
            ));
        }
        stream.extend(crate::convenience::system_counter_enum(&bindings.constants));
        stream.extend(crate::constant_enums::generate(&bindings.constants));
        stream.extend(crate::native_enums::generate(&bindings.enums));
        stream.extend(handlers);
        let wrappers = format_with_rustfmt(&stream.to_string())?;
        let extra_bindings = if driver { String::new() } else { driver_names() };
        let extra_code = if file == "archive.rs" {
            TRYBUILD_ARCHIVE_ERROR_STUB
        } else {
            ""
        };
        fs::create_dir_all(root.join("target"))?;
        let path = root.join("target").join(if driver { "md.rs" } else { file });
        fs::write(
            &path,
            format!(
                "{wrappers}\nuse bindings::*; mod bindings {{\n{raw}\n{extra_bindings}\n}}\n{CUSTOM_AERON_CODE}\n{extra_code}\n{TRYBUILD_MAIN}\n"
            ),
        )?;
        Ok(path)
    }

    /// Find native text copies by return type so a missing `_owned` suffix fails the test too.
    #[test]
    #[cfg(not(target_os = "windows"))]
    fn every_owned_text_getter_has_closure_and_unsafe_siblings() -> Result<(), syn::Error> {
        use std::collections::BTreeMap;
        if running_under_valgrind() {
            return Ok(());
        }
        let mut files = vec![
            syn::parse_file(CUSTOM_AERON_CODE)?,
            syn::parse_file(crate::CUSTOM_ARCHIVE_CODE)?,
            syn::parse_file(include_str!("../../ergo-aeron/src/client/mod.rs"))?,
            syn::parse_file(include_str!("../../ergo-aeron/src/archive/mod.rs"))?,
            syn::parse_file(include_str!("../../ergo-aeron/src/media_driver/mod.rs"))?,
        ];
        let handwritten = files.len();
        for mut bindings in [client(), archive()] {
            files.push(syn::parse2(crate::generate_wrappers(
                &mut bindings,
                family::is_aeron,
                &Default::default(),
            ))?);
        }
        files.push(syn::parse2(crate::generate_driver_wrappers(
            &mut driver(),
            &client(),
            |name| !name.contains("pthread") && !name.contains("_t_"),
            &Default::default(),
        ))?);

        // type name -> method name -> (is unsafe, returns text)
        let mut types: BTreeMap<String, BTreeMap<String, (bool, bool)>> = BTreeMap::new();
        for (index, item) in files
            .iter()
            .enumerate()
            .flat_map(|(i, file)| file.items.iter().map(move |item| (i, item)))
        {
            let syn::Item::Impl(item) = item else { continue };
            let syn::Type::Path(path) = &*item.self_ty else {
                continue;
            };
            let Some(segment) = path.path.segments.last() else {
                continue;
            };
            for method in item.items.iter().filter_map(|item| match item {
                syn::ImplItem::Fn(method) if matches!(method.vis, syn::Visibility::Public(_)) => Some(method),
                _ => None,
            }) {
                let name = method.sig.ident.to_string();
                let output = method.sig.output.to_token_stream().to_string();
                // Generated buffer writers and private driver fields can also return String.
                // Check every hand-written method that copies text from a handle.
                let getter = name.ends_with("_owned") || (index < handwritten && method.sig.receiver().is_some());
                types.entry(segment.ident.to_string()).or_default().insert(
                    name,
                    (
                        !matches!(method.sig.safety, syn::Safety::Default),
                        getter
                            && output
                                .split(|c: char| !c.is_alphanumeric() && c != '_')
                                .any(|t| t == "String"),
                    ),
                );
            }
        }

        // Thread-local errors can change on the next call. Resolved addresses use a temporary buffer.
        let closure_only = [
            "errmsg_owned",
            "get_last_err_message_owned",
            "resolved_endpoint_owned",
            "resolved_channel_owned",
        ];
        let mut checked = 0;
        let mut problems = Vec::new();
        for (class, methods) in &types {
            for (owned, (is_unsafe, returns_text)) in methods {
                // The subscription channel is constant for the life of the handle.
                if !returns_text || (class == "AeronSubscription" && owned == "channel") {
                    continue;
                }
                if *is_unsafe {
                    problems.push(format!("{class}::{owned} must be safe"));
                }
                let Some(base) = owned.strip_suffix("_owned") else {
                    problems.push(format!("{class}::{owned} needs the name `{owned}_owned`"));
                    continue;
                };
                checked += 1;
                let with = format!("with_{}", base.strip_prefix("get_").unwrap_or(base));
                match methods.get(&with) {
                    Some((false, _)) => {}
                    _ => problems.push(format!("{class}::{owned} needs a safe `{with}`")),
                }
                if !closure_only.contains(&owned.as_str()) && !matches!(methods.get(base), Some((true, _))) {
                    problems.push(format!("{class}::{owned} needs an unsafe `{base}`"));
                }
            }
        }
        assert!(problems.is_empty(), "{problems:#?}");
        // The rule must see the real getters, not pass because nothing matched
        assert!(checked >= 25, "only {checked} owned text getters found");
        assert!(types["AeronArchivePersistentSubscription"].contains_key("get_failure_reason_owned"));
        for owned in closure_only {
            assert!(
                types.values().any(|methods| methods.contains_key(owned)),
                "{owned} not found"
            );
        }
        Ok(())
    }

    /// `_unwind` trampolines are a plain call, `_catch` ones store the panic, plain ones log it.
    /// None of them abort
    #[test]
    #[cfg(not(target_os = "windows"))]
    fn trampolines_unwind_catch_or_log() {
        if running_under_valgrind() {
            return;
        }
        let stream = crate::render_handlers(&mut client(), &Default::default());
        let file: syn::File = syn::parse2(stream).expect("generated handlers parse");
        let custom = syn::parse_file(CUSTOM_AERON_CODE).expect("the custom code parses");
        // (abi, body tokens) of the fn with this exact name
        let trampoline = |name: &str| {
            file.items
                .iter()
                .chain(&custom.items)
                .find_map(|item| match item {
                    syn::Item::Fn(f) if f.sig.ident == name => {
                        let abi = f.sig.abi.as_ref().and_then(|a| a.name.as_ref()).map(|n| n.value());
                        let block = &f.block;
                        Some((abi, quote::quote!(#block).to_string()))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {name}"))
        };
        for handler in crate::c_facts::types_with(crate::c_facts::TypeFact::PanicsThrough) {
            for suffix in ["_callback", "_callback_for_once_closure"] {
                let (abi, body) = trampoline(&format!("{handler}{suffix}_unwind"));
                assert_eq!(abi.as_deref(), Some("C-unwind"));
                assert!(!body.contains("_panic") && !body.contains("catch_unwind"), "{body}");
                let (abi, body) = trampoline(&format!("{handler}{suffix}_catch"));
                assert_eq!(abi.as_deref(), Some("C-unwind"));
                assert!(body.contains("catch_panic"), "{body}");
            }
        }
        let (_, body) = trampoline("aeron_controlled_fragment_handler_t_callback_catch");
        assert!(body.contains("AERON_ACTION_ABORT"), "{body}");
        let (abi, body) = trampoline("aeron_error_handler_t_callback");
        assert_eq!(abi.as_deref(), Some("C"));
        assert!(body.contains("log_panic"), "{body}");
        let (abi, body) = trampoline("aeron_error_handler_t_callback_shared");
        assert_eq!(abi.as_deref(), Some("C"));
        assert!(body.contains("report"), "{body}");
        assert!(!body.contains("log") && !body.contains("lock_raw"), "{body}");
        // The conductor writes the snapshot without acquiring a Handler lock.
        let context = crate::string_views::tests::hand_written_methods("AeronContext");
        let setter = context.iter().find(|method| method.sig.ident == "set_error_handler");
        let setter = setter.to_token_stream().to_string();
        assert!(setter.contains("aeron_error_handler_t_callback_shared"), "{setter}");
        // `offer_with_supplier` and `offerv_fn` pass this one, the only trampoline a supplier has
        let (_, body) = trampoline("aeron_reserved_value_supplier_t_callback_for_once_closure_catch");
        assert!(body.contains("catch_panic (Default :: default ()"), "{body}");
        assert!(!body.contains("buffer . is_null"), "{body}");
        let suppliers = file.items.iter().filter(|item| {
            matches!(item, syn::Item::Fn(f) if f.sig.ident.to_string().starts_with("aeron_reserved_value_supplier_t"))
        });
        assert_eq!(suppliers.count(), 1);
    }

    /// Builds reuse the committed bindings on every platform, so a macOS
    /// `link_name` (`\u{1}_aeron_...`) would leave Linux with undefined symbols
    #[test]
    fn snapshots_have_no_platform_link_names() {
        for bindings in [CLIENT_BINDINGS, ARCHIVE_BINDINGS, MEDIA_DRIVER_BINDINGS] {
            assert!(!bindings.contains("#[link_name"));
        }
    }

    /// Descriptor callbacks outlive reset. Both pollers must use the retained-callback
    /// template, with no stack closure variant or unrestricted native constructor.
    #[test]
    #[cfg(not(target_os = "windows"))]
    fn descriptor_pollers_use_retained_callback_generation() {
        let generated = crate::generate_wrappers(&mut archive(), family::is_aeron, &Default::default());
        let generated = format_with_rustfmt(&generated.to_string()).unwrap();
        let custom = crate::CUSTOM_ARCHIVE_CODE;
        for poller in [
            "recording_descriptor_poller",
            "recording_subscription_descriptor_poller",
        ] {
            assert!(
                generated.contains(&format!("aeron_archive_{poller}_t")),
                "{poller} not generated"
            );
            for op in ["reset", "poll"] {
                let call = format!("aeron_archive_{poller}_{op}(");
                assert!(generated.contains(&call), "missing generated {call}");
                assert!(!custom.contains(&call), "duplicate custom {call}");
            }
        }
        let syntax = syn::parse_file(&generated).unwrap();
        for class in [
            "AeronArchiveRecordingDescriptorPoller",
            "AeronArchiveRecordingSubscriptionDescriptorPoller",
        ] {
            let methods: Vec<_> = syntax
                .items
                .iter()
                .filter_map(|item| match item {
                    syn::Item::Impl(i) if i.self_ty.to_token_stream().to_string().starts_with(class) => Some(&i.items),
                    _ => None,
                })
                .flatten()
                .filter_map(|item| match item {
                    syn::ImplItem::Fn(method) => Some(method),
                    _ => None,
                })
                .collect();
            assert_eq!(methods.iter().filter(|m| m.sig.ident == "new").count(), 1);
            assert!(!methods.iter().any(|m| m.sig.ident == "reset_fn"));
            let new = methods.iter().find(|m| m.sig.ident == "new").unwrap();
            assert!(
                new.sig
                    .to_token_stream()
                    .to_string()
                    .contains("archive : & AeronArchive")
            );
        }
    }

    // Standalone wrappers have no sys crate to report a build mode from, and no `ergo-aeron` code.
    const TRYBUILD_MAIN: &str = "\nfn log_build() {}\nuse aeron_init as init_client;\npub fn main() {}\n";
}

#[cfg(test)]
mod test {
    use crate::common::ResourceStorageExt;
    use crate::{Borrowed, CResource, CleanupBox, Inline, ManagedCResource, ResourceStorage};

    use crate::common::ResourceRef;
    #[allow(unused_imports)]
    use ResourceRef as Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn make_resource(val: i32) -> *mut i32 {
        Box::into_raw(Box::new(val))
    }

    unsafe fn reclaim_resource(ptr: *mut i32) {
        if !ptr.is_null() {
            let _ = unsafe { Box::from_raw(ptr) };
        }
    }

    fn callback_owner() -> ManagedCResource<i32> {
        ManagedCResource::<i32>::new(
            |ptr: *mut *mut i32| {
                unsafe { *ptr = make_resource(1) };
                0
            },
            Some(Box::new(|ptr: *mut *mut i32| {
                unsafe { reclaim_resource(*ptr) };
                0
            })),
            false,
        )
        .unwrap_or_else(|err| panic!("callback owner init failed: {}", err.code))
    }

    #[test]
    fn callback_snapshots_keep_only_the_registration_they_copied() {
        let context = callback_owner();
        let first = Arc::new(());
        let probe = Arc::downgrade(&first);
        context.replace_callback_dependency("error", Some(first));
        let connection = callback_owner();
        connection.copy_dependencies_from(&context);
        context.replace_callback_dependency("error", Some(42u32));
        assert!(probe.upgrade().is_some());
        assert_eq!(context.dependency_len(), 1);
        drop(connection);
        assert!(probe.upgrade().is_none());
        assert_eq!(context.get_dependency::<u32>(), Some(42));
        context.replace_callback_dependency::<u32>("error", None);
        assert_eq!(context.dependency_len(), 0);
    }

    /// C refuses to close what belongs to a closed client, and frees it with the client, so nothing
    /// may keep that client open. After any other failed close C may still use the dependencies.
    #[test]
    fn a_failed_close_keeps_the_dependencies_unless_the_client_is_closed() {
        for (client, kept) in [(None, true), (Some(false), true), (Some(true), false)] {
            let child = ManagedCResource::<i32>::new(
                |ptr: *mut *mut i32| {
                    unsafe { *ptr = make_resource(1) };
                    0
                },
                Some(Box::new(|ptr: *mut *mut i32| {
                    unsafe { reclaim_resource(*ptr) };
                    -1
                })),
                false,
            )
            .unwrap_or_else(|err| panic!("child init failed: {}", err.code));
            if let Some(closed) = client {
                child.add_dependency(crate::TestClient(closed));
            }
            let dependency = Arc::new(());
            let probe = Arc::downgrade(&dependency);
            child.add_dependency(dependency);
            drop(child);
            assert_eq!(probe.upgrade().is_some(), kept, "client closed: {client:?}");
        }
    }

    #[test]
    fn a_completed_operation_transfers_its_callback_dependencies() {
        let source = CResource::new(Arc::new(callback_owner()));
        let target = CResource::new(Arc::new(callback_owner()));
        let capture = Arc::new(());
        let probe = Arc::downgrade(&capture);
        source
            .as_owned()
            .unwrap()
            .replace_callback_dependency("error", Some(capture));
        target.take_dependencies_from(&source);
        assert_eq!(source.dependency_len(), 0);
        assert_eq!(target.dependency_len(), 1);
        drop(target);
        assert!(probe.upgrade().is_none());
    }

    #[test]
    fn replacing_a_callback_does_not_remove_other_dependencies() {
        let context = callback_owner();
        context.add_dependency(123i32);
        context.replace_callback_dependency("error", Some(42u32));
        context.replace_callback_dependency("signal", Some(7u32));
        for value in 0..100 {
            context.replace_callback_dependency("error", Some(value as u64));
        }
        assert_eq!(context.dependency_len(), 3);
        assert_eq!(context.get_dependency::<i32>(), Some(123));
        assert_eq!(context.get_dependency::<u32>(), Some(7));
        context.replace_callback_dependency::<u64>("error", None);
        assert_eq!(context.dependency_len(), 2);
    }

    #[test]
    fn replaced_captures_drop_after_the_dependency_lock_is_released() {
        struct Capture(std::sync::Weak<ManagedCResource<i32>>);
        impl Drop for Capture {
            fn drop(&mut self) {
                // This would deadlock if replacement held the dependency lock.
                self.0.upgrade().unwrap().add_dependency(123i32);
            }
        }
        let context = Arc::new(callback_owner());
        context.replace_callback_dependency("error", Some(Capture(Arc::downgrade(&context))));
        context.replace_callback_dependency::<Capture>("error", None);
        assert_eq!(context.get_dependency::<i32>(), Some(123));
    }

    #[test]
    fn test_drop_calls_cleanup_non_borrowed_no_cleanup_struct() {
        let flag = Arc::new(AtomicBool::new(false));
        let flag_clone = flag.clone();
        let resource_ptr = make_resource(10);

        let cleanup = Some(Box::new(move |res: *mut *mut i32| -> i32 {
            flag_clone.store(true, Ordering::SeqCst);
            unsafe {
                reclaim_resource(*res);
                *res = std::ptr::null_mut();
            }
            0
        }) as CleanupBox<i32>);

        {
            let _resource = ManagedCResource::<i32>::new(
                |res: *mut *mut i32| {
                    unsafe {
                        *res = resource_ptr;
                    }
                    0
                },
                cleanup,
                false,
            );
            assert!(_resource.is_ok())
        }
        assert!(flag.load(Ordering::SeqCst));
    }

    #[test]
    fn test_drop_calls_cleanup_non_borrowed_with_cleanup_struct() {
        let flag = Arc::new(AtomicBool::new(false));
        let flag_clone = flag.clone();
        let resource_ptr = make_resource(20);

        let cleanup = Some(Box::new(move |res: *mut *mut i32| -> i32 {
            flag_clone.store(true, Ordering::SeqCst);
            unsafe {
                *res = std::ptr::null_mut();
            }
            0
        }) as CleanupBox<i32>);

        {
            let _resource = ManagedCResource::<i32>::new(
                |res: *mut *mut i32| {
                    unsafe {
                        *res = resource_ptr;
                    }
                    0
                },
                cleanup,
                true,
            );
            assert!(_resource.is_ok())
        }
        assert!(flag.load(Ordering::SeqCst));
    }

    #[test]
    fn test_drop_does_not_call_cleanup_if_already_closed() {
        let flag = Arc::new(AtomicBool::new(false));
        let flag_clone = flag.clone();
        let resource_ptr = make_resource(30);

        let cleanup = Some(Box::new(move |res: *mut *mut i32| -> i32 {
            flag_clone.store(true, Ordering::SeqCst);
            unsafe {
                reclaim_resource(*res);
                *res = std::ptr::null_mut();
            }
            0
        }) as CleanupBox<i32>);

        let resource = ManagedCResource::<i32>::new(
            |res: *mut *mut i32| {
                unsafe {
                    *res = resource_ptr;
                }
                0
            },
            cleanup,
            false,
        );
        assert!(resource.is_ok());

        if let Ok(ref resource) = resource {
            assert!(resource.close_shared().is_ok());
        }

        // Reset the flag to ensure drop does not call cleanup a second time.
        flag.store(false, Ordering::SeqCst);
        drop(resource);
        assert!(!flag.load(Ordering::SeqCst));
    }

    #[test]
    fn close_resource_closes_shared_resource_once_across_clones() {
        let close_count = ResourceRef::new(std::sync::atomic::AtomicI32::new(0));
        let close_count_for_cleanup = close_count.clone();
        let resource_ptr = make_resource(40);

        let cleanup = Some(Box::new(move |res: *mut *mut i32| -> i32 {
            close_count_for_cleanup.fetch_add(1, Ordering::SeqCst);
            unsafe {
                reclaim_resource(*res);
                *res = std::ptr::null_mut();
            }
            0
        }) as CleanupBox<i32>);

        let resource = ManagedCResource::<i32>::new(
            |res: *mut *mut i32| {
                unsafe {
                    *res = resource_ptr;
                }
                0
            },
            cleanup,
            false,
        );
        assert!(resource.is_ok());
        let resource = resource.ok().unwrap();
        let inner = Rc::new(resource);
        let handle_one = CResource::new(inner.clone());
        let handle_two = CResource::new(inner);

        assert!(!handle_one.get().is_null());
        assert!(!handle_two.get().is_null());

        assert!(handle_one.close_resource().is_ok());
        assert_eq!(1, close_count.load(Ordering::SeqCst));
        assert!(handle_one.get().is_null());
        assert!(handle_two.get().is_null());

        assert!(handle_two.close_resource().is_ok());
        assert_eq!(1, close_count.load(Ordering::SeqCst));
    }

    #[test]
    fn close_resource_defers_owner_close_while_dependent_is_alive() {
        let close_count = ResourceRef::new(std::sync::atomic::AtomicI32::new(0));
        let close_count_for_cleanup = close_count.clone();
        let owner_ptr = make_resource(60);
        let child_ptr = make_resource(61);

        let owner_cleanup = Some(Box::new(move |res: *mut *mut i32| -> i32 {
            close_count_for_cleanup.fetch_add(1, Ordering::SeqCst);
            unsafe {
                reclaim_resource(*res);
                *res = std::ptr::null_mut();
            }
            0
        }) as CleanupBox<i32>);

        let owner = ManagedCResource::<i32>::new(
            |res: *mut *mut i32| {
                unsafe {
                    *res = owner_ptr;
                }
                0
            },
            owner_cleanup,
            false,
        );
        assert!(owner.is_ok());
        let owner = CResource::new(Rc::new(owner.ok().unwrap()));

        let child = ManagedCResource::<i32>::new(
            |res: *mut *mut i32| {
                unsafe {
                    *res = child_ptr;
                }
                0
            },
            Some(Box::new(move |res| {
                unsafe {
                    reclaim_resource(*res);
                    *res = std::ptr::null_mut();
                }
                0
            })),
            false,
        );
        assert!(child.is_ok());
        let child = CResource::new(Rc::new(child.ok().unwrap()));
        child.add_dependency(owner.clone());

        assert!(owner.close_resource_deferred_if_shared().is_ok());
        assert_eq!(0, close_count.load(Ordering::SeqCst));
        assert!(!owner.get().is_null());

        drop(owner);
        drop(child);
        assert_eq!(1, close_count.load(Ordering::SeqCst));
    }

    #[test]
    fn close_resource_deferral_is_retryable_if_owner_close_fails_after_dependent_drops() {
        let close_count = ResourceRef::new(std::sync::atomic::AtomicI32::new(0));
        let close_count_for_cleanup = close_count.clone();
        let owner_ptr = make_resource(70);
        let child_ptr = make_resource(71);

        let owner_cleanup = Some(Box::new(move |res: *mut *mut i32| -> i32 {
            let count = close_count_for_cleanup.fetch_add(1, Ordering::SeqCst) + 1;
            if count == 1 {
                return -1;
            }
            unsafe {
                reclaim_resource(*res);
                *res = std::ptr::null_mut();
            }
            0
        }) as CleanupBox<i32>);

        let owner = ManagedCResource::<i32>::new(
            |res: *mut *mut i32| {
                unsafe {
                    *res = owner_ptr;
                }
                0
            },
            owner_cleanup,
            false,
        );
        assert!(owner.is_ok());
        let owner = CResource::new(Rc::new(owner.ok().unwrap()));
        let owner_retry_handle = owner.clone();

        let child = ManagedCResource::<i32>::new(
            |res: *mut *mut i32| {
                unsafe {
                    *res = child_ptr;
                }
                0
            },
            Some(Box::new(move |res| {
                unsafe {
                    reclaim_resource(*res);
                    *res = std::ptr::null_mut();
                }
                0
            })),
            false,
        );
        assert!(child.is_ok());
        let child = CResource::new(Rc::new(child.ok().unwrap()));
        child.add_dependency(owner.clone());

        assert!(owner.close_resource_deferred_if_shared().is_ok());
        drop(owner);
        drop(child);
        assert_eq!(0, close_count.load(Ordering::SeqCst));
        assert!(!owner_retry_handle.get().is_null());

        assert!(owner_retry_handle.close_resource_deferred_if_shared().is_err());
        assert_eq!(1, close_count.load(Ordering::SeqCst));
        assert!(!owner_retry_handle.get().is_null());

        assert!(owner_retry_handle.close_resource_deferred_if_shared().is_ok());
        assert_eq!(2, close_count.load(Ordering::SeqCst));
        assert!(owner_retry_handle.get().is_null());
    }

    #[test]
    fn failed_drop_keeps_native_dependencies_and_cleanup_captures_alive() {
        // This error path leaks because C has not released its pointers.
        // Exercise it in the normal suite, outside Valgrind's no-leaks job.
        if std::env::var_os("ERGO_AERON_VALGRIND").is_some() {
            return;
        }
        let dependency = Rc::new(());
        let capture = Rc::new(());
        let dependency_weak = Rc::downgrade(&dependency);
        let capture_weak = Rc::downgrade(&capture);
        let pointer = make_resource(51);
        let capture_for_cleanup = capture.clone();
        let resource = ManagedCResource::<i32>::new(
            |output| {
                unsafe { *output = pointer };
                0
            },
            Some(Box::new(move |_| {
                std::hint::black_box(&capture_for_cleanup);
                -1
            })),
            false,
        )
        .ok()
        .unwrap();
        resource.add_dependency(dependency.clone());
        drop(dependency);
        drop(capture);
        drop(resource);
        assert!(dependency_weak.upgrade().is_some());
        assert!(capture_weak.upgrade().is_some());
        // The fake native resource has stopped using these values. Production
        // cleanup failures retain them because C may still use them.
        unsafe {
            reclaim_resource(pointer);
        }
    }

    #[test]
    fn close_resource_propagates_failure_and_allows_retry() {
        let close_count = ResourceRef::new(std::sync::atomic::AtomicI32::new(0));
        let close_count_for_cleanup = close_count.clone();
        let resource_ptr = make_resource(50);

        let cleanup = Some(Box::new(move |res: *mut *mut i32| -> i32 {
            let count = close_count_for_cleanup.fetch_add(1, Ordering::SeqCst) + 1;
            if count == 1 {
                return -1;
            }
            unsafe {
                reclaim_resource(*res);
                *res = std::ptr::null_mut();
            }
            0
        }) as CleanupBox<i32>);

        let resource = ManagedCResource::<i32>::new(
            |res: *mut *mut i32| {
                unsafe {
                    *res = resource_ptr;
                }
                0
            },
            cleanup,
            false,
        );
        assert!(resource.is_ok());
        let resource = resource.ok().unwrap();
        let handle = CResource::new(Rc::new(resource));

        assert!(handle.close_resource().is_err());
        assert_eq!(1, close_count.load(Ordering::SeqCst));
        assert!(!handle.get().is_null());

        assert!(handle.close_resource().is_ok());
        assert_eq!(2, close_count.load(Ordering::SeqCst));
        assert!(handle.get().is_null());
    }

    #[test]
    fn close_resource_with_uses_custom_cleanup_once_across_clones() {
        let default_close_count = ResourceRef::new(std::sync::atomic::AtomicI32::new(0));
        let custom_close_count = ResourceRef::new(std::sync::atomic::AtomicI32::new(0));
        let default_close_count_for_cleanup = default_close_count.clone();
        let resource_ptr = make_resource(80);

        let cleanup = Some(Box::new(move |res: *mut *mut i32| -> i32 {
            default_close_count_for_cleanup.fetch_add(1, Ordering::SeqCst);
            unsafe {
                reclaim_resource(*res);
                *res = std::ptr::null_mut();
            }
            0
        }) as CleanupBox<i32>);

        let resource = ManagedCResource::<i32>::new(
            |res: *mut *mut i32| {
                unsafe {
                    *res = resource_ptr;
                }
                0
            },
            cleanup,
            false,
        );
        assert!(resource.is_ok());
        let inner = Rc::new(resource.ok().unwrap());
        let handle_one = CResource::new(inner.clone());
        let handle_two = CResource::new(inner);

        let custom_close_count_for_cleanup = custom_close_count.clone();
        assert!(
            handle_one
                .close_resource_with(move |res| {
                    custom_close_count_for_cleanup.fetch_add(1, Ordering::SeqCst);
                    unsafe {
                        reclaim_resource(*res);
                        *res = std::ptr::null_mut();
                    }
                    0
                })
                .is_ok()
        );

        assert_eq!(0, default_close_count.load(Ordering::SeqCst));
        assert_eq!(1, custom_close_count.load(Ordering::SeqCst));
        assert!(handle_one.get().is_null());
        assert!(handle_two.get().is_null());

        assert!(handle_two.close_resource().is_ok());
        assert_eq!(0, default_close_count.load(Ordering::SeqCst));
        assert_eq!(1, custom_close_count.load(Ordering::SeqCst));
    }

    #[test]
    fn close_resource_with_failure_restores_default_cleanup_for_retry() {
        let default_close_count = ResourceRef::new(std::sync::atomic::AtomicI32::new(0));
        let custom_close_count = ResourceRef::new(std::sync::atomic::AtomicI32::new(0));
        let default_close_count_for_cleanup = default_close_count.clone();
        let resource_ptr = make_resource(90);

        let cleanup = Some(Box::new(move |res: *mut *mut i32| -> i32 {
            default_close_count_for_cleanup.fetch_add(1, Ordering::SeqCst);
            unsafe {
                reclaim_resource(*res);
                *res = std::ptr::null_mut();
            }
            0
        }) as CleanupBox<i32>);

        let resource = ManagedCResource::<i32>::new(
            |res: *mut *mut i32| {
                unsafe {
                    *res = resource_ptr;
                }
                0
            },
            cleanup,
            false,
        );
        assert!(resource.is_ok());
        let handle = CResource::new(Rc::new(resource.ok().unwrap()));

        let custom_close_count_for_cleanup = custom_close_count.clone();
        assert!(
            handle
                .close_resource_with(move |_res| {
                    custom_close_count_for_cleanup.fetch_add(1, Ordering::SeqCst);
                    -1
                })
                .is_err()
        );

        assert_eq!(0, default_close_count.load(Ordering::SeqCst));
        assert_eq!(1, custom_close_count.load(Ordering::SeqCst));
        assert!(!handle.get().is_null());

        assert!(handle.close_resource().is_ok());
        assert_eq!(1, default_close_count.load(Ordering::SeqCst));
        assert_eq!(1, custom_close_count.load(Ordering::SeqCst));
        assert!(handle.get().is_null());
    }

    #[test]
    fn close_resource_is_noop_for_stack_and_borrowed_resources() {
        let mut borrowed_value = 10;
        let borrowed = unsafe { Borrowed::new(&mut borrowed_value as *mut i32) };
        assert!(borrowed.close_resource().is_ok());
        assert_eq!(10, borrowed_value);

        let stack = Inline::new(20);
        assert!(stack.close_resource().is_ok());
        assert_eq!(20, unsafe { *stack.get() });
    }

    // C fills stack structs (claims, constants, header values) through `get()`
    // on `&self`; run under Miri to catch a write through a read-only borrow.
    #[test]
    fn stack_resource_is_writable_through_shared_get() {
        let stack = Inline::new(20);
        let shared = &stack;
        unsafe { *shared.get() = 30 };
        assert_eq!(30, unsafe { *stack.get() });
        // A separate explicit copy is independent; inline ownership has no Clone.
        let copy = Inline::new(unsafe { *stack.get() });
        unsafe { *stack.get() = 40 };
        assert_eq!(30, unsafe { *copy.get() });
    }
}
