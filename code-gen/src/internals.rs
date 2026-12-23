//! Which wrappers need the `internals` feature: those of C functions and types that Aeron does not
//! declare in its public headers. Aeron may change them in any version, and most programs need none.
//!
//! Aeron's own headers decide, so a new version needs no work here.

use crate::c_facts::{TypeFact, family};
use crate::{Arg, CBinding};
use proc_macro2::TokenStream;
use quote::quote;
use std::collections::BTreeSet;

/// The headers that Aeron installs for users
const PUBLIC: &[&str] = &[
    "aeronc.h",
    "aeron_common.h",
    "aeron_counters.h",
    "aeron_uri_string_builder.h",
    "aeron_archive.h",
    "aeronmd.h",
];

/// The other headers whose wrappers every program gets, with the reason. A name that ends in `/` is
/// that of an Aeron library and stands for all its headers
const KEPT: &[(&str, &str)] = &[
    (
        "aeron-archive/",
        "Only the proxy sends a request without waiting for the answer, which the pollers then read",
    ),
    ("aeron_cnc_file_descriptor.h", "Monitoring opens the driver's CnC file"),
    ("aeron_counters_manager.h", "Monitoring reads the counters in it"),
    ("aeron_distinct_error_log.h", "Monitoring reads the error log in it"),
    (
        "aeron_driver.h",
        "Whether a driver runs, and which CPUs its threads get",
    ),
    ("aeron_driver_context.h", "The driver's settings"),
    ("aeron_driver_version.h", "The driver's version"),
    (
        "aeron_local_sockaddr.h",
        "The addresses of a stream are in the counters",
    ),
    ("aeron_loss_reporter.h", "Monitoring reads the loss report"),
    ("aeron_termination_validator.h", "Who may stop the driver is a setting"),
];

/// The names of the headers whose wrappers every program gets
fn names() -> impl Iterator<Item = &'static str> {
    PUBLIC.iter().copied().chain(KEPT.iter().map(|(name, _)| *name))
}

fn stands_for(name: &str, path: &str) -> bool {
    path.starts_with(name) || path.ends_with(&format!("/{name}"))
}

/// The C functions and types that every program gets
#[derive(Debug, Default)]
pub struct Api {
    functions: BTreeSet<String>,
    types: BTreeSet<String>,
}

impl Api {
    /// The headers above that Aeron no longer has. The wrappers of what they declared would move
    /// behind the feature
    pub fn missing_headers(headers: &[(String, String)]) -> Vec<&'static str> {
        let is_missing = |name: &&str| !headers.iter().any(|(path, _)| stands_for(name, path));
        names().filter(is_missing).collect()
    }

    /// From Aeron's headers: the path of each in the Aeron tree, and its text
    pub fn new(headers: &[(String, String)]) -> Self {
        let mut api = Self::default();
        for (_, text) in headers
            .iter()
            .filter(|(path, _)| names().any(|name| stands_for(name, path)))
        {
            for line in text.lines() {
                api.functions.extend(declared_function(line));
                api.types.extend(declared_type(line));
            }
        }
        api
    }

    pub(crate) fn has_function(&self, name: &str) -> bool {
        self.functions.contains(name)
    }

    /// The C types, callbacks included, whose wrappers no program sees without the feature. A type
    /// that Aeron keeps to itself stays if a method, a field or a callback that stays uses it.
    /// `is_public` is false for the driver's own objects, which get no public wrapper
    pub(crate) fn internal_types(&self, bindings: &CBinding, is_public: impl Fn(&str) -> bool) -> BTreeSet<String> {
        let is_wrapped = |name: &str| bindings.wrappers.contains_key(name) && is_public(name);
        let mut pending: Vec<&str> = self.types.iter().map(String::as_str).collect();
        for wrapper in bindings
            .wrappers
            .values()
            .filter(|wrapper| is_public(&wrapper.type_name))
        {
            if wrapper.has(TypeFact::DriverPublic) {
                pending.push(&wrapper.type_name);
            }
            for method in &wrapper.methods {
                if self.has_function(&method.fn_name) {
                    pending.extend(method.arguments.iter().chain([&method.return_type]).map(Arg::base_type));
                }
            }
        }
        let mut stays = BTreeSet::new();
        while let Some(name) = pending.pop() {
            if !stays.insert(name) {
                continue;
            }
            if let Some(callback) = bindings.handlers.iter().find(|handler| handler.type_name == name) {
                pending.extend(callback.args.iter().chain([&callback.return_type]).map(Arg::base_type));
            }
            if is_wrapped(name) && !bindings.wrappers[name].has(TypeFact::PrivateFields) {
                pending.extend(bindings.wrappers[name].fields.iter().map(Arg::base_type));
            }
        }
        let callbacks = bindings.handlers.iter().map(|handler| &handler.type_name);
        let types = bindings
            .wrappers
            .keys()
            .filter(|name| is_wrapped(name))
            .chain(callbacks);
        types.filter(|name| !stays.contains(name.as_str())).cloned().collect()
    }
}

/// The function that this line of a header declares or defines. In Aeron's style its name follows the
/// result in an unindented line
fn declared_function(line: &str) -> Option<String> {
    let (start, _) = line.split_once('(')?;
    let name = start.trim_end().rsplit([' ', '*']).next()?;
    let unindented = line.starts_with(|c: char| c.is_ascii_alphabetic());
    (unindented && !line.starts_with("typedef") && family::is_aeron(name)).then(|| name.to_owned())
}

/// The type that this line of a header names: the end of a struct or enum, a callback, or an alias
fn declared_type(line: &str) -> Option<String> {
    let name = if let Some(end) = line.strip_prefix('}') {
        end.trim().strip_suffix(';')?
    } else if let Some(definition) = line.strip_prefix("typedef ") {
        match definition.split_once("(*") {
            Some((_, callback)) => callback.split_once(')')?.0,
            None => definition.trim_end().strip_suffix(';')?.rsplit([' ', '*']).next()?,
        }
    } else {
        // The end of a struct can be a line of its own
        line.trim_end()
            .strip_suffix(';')
            .filter(|name| !name.contains([' ', '(']))?
    };
    family::is_aeron(name).then(|| name.to_owned())
}

/// Puts each of these items, or of the methods of an impl, behind the feature
pub(crate) fn gate(items: impl IntoIterator<Item = impl quote::ToTokens>) -> TokenStream {
    let items = items.into_iter();
    items
        .map(|item| quote! { #[cfg(feature = "internals")] #item })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_bindings::declared;

    #[test]
    fn functions_and_types_are_read_from_their_declarations() {
        for (line, function, ty) in [
            (
                "int aeron_thing_poll(aeron_thing_t *thing);",
                Some("aeron_thing_poll"),
                None,
            ),
            ("inline void *aeron_thing_get(void)", Some("aeron_thing_get"), None),
            // A call in an inline function
            ("    return aeron_thing_poll(thing);", None, None),
            (" * aeron_thing_poll(thing) reads one", None, None),
            ("#define AERON_THING(x) aeron_thing(x)", None, None),
            ("}", None, None),
            ("aeron_thing_t;", None, Some("aeron_thing_t")),
            ("    aeron_thing_t;", None, None),
            ("} aeron_thing_t;", None, Some("aeron_thing_t")),
            (
                "typedef struct aeron_thing_stct aeron_thing_t;",
                None,
                Some("aeron_thing_t"),
            ),
            (
                "typedef int (*aeron_thing_func_t)(void *clientd);",
                None,
                Some("aeron_thing_func_t"),
            ),
        ] {
            assert_eq!(declared_function(line).as_deref(), function, "{line}");
            assert_eq!(declared_type(line).as_deref(), ty, "{line}");
        }
    }

    /// The record has no public declaration, but a public function takes it
    #[test]
    fn a_type_stays_if_something_that_stays_uses_it() {
        let bindings = declared(
            "pub struct aeron_thing_stct { _unused: [u8; 0usize] }
            pub type aeron_thing_t = aeron_thing_stct;
            pub struct aeron_record_stct { pub part: aeron_part_t }
            pub type aeron_record_t = aeron_record_stct;
            pub struct aeron_part_stct { pub id: i64 }
            pub type aeron_part_t = aeron_part_stct;
            pub struct aeron_file_stct { pub length: usize }
            pub type aeron_file_t = aeron_file_stct;
            extern \"C\" {
                pub fn aeron_thing_read(thing: *mut aeron_thing_t, record: *mut aeron_record_t) -> c_int;
                pub fn aeron_thing_map(thing: *mut aeron_thing_t, file: *mut aeron_file_t) -> c_int;
            }",
        );
        let headers = [
            (
                "aeron-client/src/main/c/aeronc.h".to_owned(),
                "int aeron_thing_read(aeron_thing_t *thing, aeron_record_t *record);".to_owned(),
            ),
            (
                "aeron-client/src/main/c/util/aeron_fileutil.h".to_owned(),
                "} aeron_file_t;\nint aeron_thing_map(aeron_thing_t *thing, aeron_file_t *file);".to_owned(),
            ),
        ];
        let missing = Api::missing_headers(&headers);
        assert!(!missing.contains(&"aeronc.h") && missing.contains(&"aeron_archive.h"));
        let api = Api::new(&headers);
        assert!(api.has_function("aeron_thing_read") && !api.has_function("aeron_thing_map"));
        let internal = api.internal_types(&bindings, |_| true);
        assert_eq!(internal, BTreeSet::from(["aeron_file_t".to_owned()]));
    }
}
