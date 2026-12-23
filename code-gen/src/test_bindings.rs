//! What the tests of the generator read: the checked-in raw bindings, or a few made-up declarations.
//!
//! A test of a rule takes made-up declarations, so that it does not depend on what Aeron calls its
//! functions. A test of what Aeron's own functions become takes the checked-in bindings.

use crate::{CBinding, CUSTOM_ARCHIVE_CODE, CUSTOM_DRIVER_CODE, parse_bindings_with_custom};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The folder with the raw bindings of one target
pub(crate) fn directory(target: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../tools/regen/bindings")
        .join(target)
}

/// The path of `client.rs`, `archive.rs` or `media_driver.rs` for the Mac
pub(crate) fn path(file: &str) -> PathBuf {
    directory("aarch64-apple-darwin").join(file)
}

pub(crate) fn client() -> CBinding {
    parse_bindings_with_custom(&path("client.rs"), &[])
}

pub(crate) fn archive() -> CBinding {
    parse_bindings_with_custom(&path("archive.rs"), &[CUSTOM_ARCHIVE_CODE])
}

pub(crate) fn driver() -> CBinding {
    let mut driver = parse_bindings_with_custom(&path("media_driver.rs"), CUSTOM_DRIVER_CODE);
    crate::generator::mark_driver_internals(&mut driver, &client());
    driver
}

/// The client's, the Archive's and the media driver's
pub(crate) fn all() -> [CBinding; 3] {
    [client(), archive(), driver()]
}

/// Made-up declarations, as bindgen writes them except that `c_int` and the like have no path
pub(crate) fn declared(declarations: &str) -> CBinding {
    let source = ["c_char", "c_int", "c_void"]
        .iter()
        .fold(declarations.to_owned(), |source, name| {
            source.replace(name, &format!("::std::os::raw::{name}"))
        });
    crate::parser::bindings_in(&source)
}

/// The wrapper of a C type, with what belongs to it
pub(crate) fn wrapper(bindings: &CBinding, native: &str) -> syn::File {
    let generated = crate::generate_rust_code(
        &bindings.wrappers[native],
        &bindings.wrappers,
        false,
        false,
        true,
        &bindings.handlers,
        &bindings.constants,
    );
    syn::parse2(generated).expect("the wrapper parses")
}

/// The generated methods of a C type's wrapper
pub(crate) fn methods(bindings: &CBinding, native: &str) -> BTreeMap<String, syn::ImplItemFn> {
    let items = wrapper(bindings, native).items.into_iter();
    items
        .filter_map(|item| match item {
            syn::Item::Impl(item) => Some(item.items),
            _ => None,
        })
        .flatten()
        .filter_map(|item| match item {
            syn::ImplItem::Fn(method) => Some((method.sig.ident.to_string(), method)),
            _ => None,
        })
        .collect()
}

/// Those, and the hand-written ones
pub(crate) fn all_methods(bindings: &CBinding, native: &str) -> BTreeMap<String, syn::ImplItemFn> {
    let hand_written = crate::string_views::tests::hand_written_methods(&bindings.wrappers[native].class_name);
    let mut methods = methods(bindings, native);
    methods.extend(
        hand_written
            .into_iter()
            .map(|method| (method.sig.ident.to_string(), method)),
    );
    methods
}

pub(crate) fn is_safe(method: &syn::ImplItemFn) -> bool {
    matches!(method.sig.safety, syn::Safety::Default)
}
