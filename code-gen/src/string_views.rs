//! Borrowing rules for text returned by native getters.

use crate::Method;
use crate::c_facts::family;
use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StringView {
    Borrowed,
    BorrowedWithLength(&'static str),
    Static,
    Argument(&'static str),
    /// A binary buffer, not text. The string is the field that holds the byte count.
    Bytes(&'static str),
    Unchecked,
}

pub(crate) fn method(method: &Method) -> StringView {
    method.text().unwrap_or(StringView::Unchecked)
}

pub(crate) fn field(wrapper: &crate::CWrapper, field: &str) -> StringView {
    if let Some(view) = wrapper.text_field(field) {
        return view;
    }
    // Records without native methods have no safe writer for their text. Every way to fill their
    // pointers (`new`, `from_native`, `from_ptr`, `clone_struct`) is unsafe and requires the text to
    // outlive the handle, and zeroed storage reads as empty
    let is_text = |arg: &crate::Arg| arg.name == field && arg.is_c_string_any();
    if !wrapper.opaque && wrapper.methods.is_empty() && wrapper.fields.iter().any(is_text) {
        StringView::Borrowed
    } else {
        StringView::Unchecked
    }
}

/// Context getters, and a handle's lookup of text by a key, get the three forms: `x_owned`,
/// `with_x` and unsafe `x`.
pub(crate) fn has_owned_method(wrapper: &str, method: &Method) -> bool {
    let looks_up_text =
        matches!(&method.arguments[..], [handle, key] if handle.is_single_mut_pointer() && key.is_c_string());
    (family::is_context(wrapper) && method.struct_method_name.starts_with("get_")) || looks_up_text
}

/// Whether the crate converts the path that this C function lends, which it does on Windows. The
/// conversions are the entries of `convert_path_result!`
fn converts_path(function: &str) -> bool {
    let conversions = include_str!("../../ergo-aeron/src/windows_paths.rs");
    let entries = conversions
        .split_once("\nconvert_path_result! {")
        .expect("the conversions")
        .1;
    let entries = entries.split_once('}').expect("the end of the conversions").0;
    entries
        .lines()
        .any(|entry| entry.trim().split('(').next() == Some(function))
}

/// The `with_x` closure form and the unsafe `x` form of a text getter `name`.
/// The caller generates `name_owned`. A field and its `get_` method share one `with_x`,
/// so the method passes `shared_closure` to skip the duplicate.
pub(crate) fn getter_variants(
    wrapper: &crate::CWrapper,
    name: &Ident,
    arguments: &[TokenStream],
    read: TokenStream,
    shared_closure: bool,
) -> TokenStream {
    let name_text = name.to_string();
    let text = name_text.strip_prefix("get_").unwrap_or(&name_text);
    let (mutation, validity) = wrapper.text_changes(text).unwrap_or((
        "Do not call a setter on this object or a clone inside the closure.",
        "The `&str` is valid until you call a setter on this object or a clone of it, or drop it.",
    ));
    let with_name = format_ident!("with_{text}");
    // Text looked up by a key
    if !arguments.is_empty() {
        return quote! {
            /// Read native text without allocating. The borrow is valid only inside the closure,
            /// which is not called when there is no such text. Invalid UTF-8 is an empty string.
            #[doc = #mutation]
            #[inline]
            pub fn #with_name<R>(&self, #(#arguments,)* f: impl FnOnce(&str) -> R) -> Option<R> {
                native_text::with_native_text!(#read.map(f), std::convert::identity)
            }

            /// Borrow native text without allocating, or `None` when there is no such text. Invalid
            /// UTF-8 is an empty string.
            ///
            /// # Safety
            #[doc = #validity]
            #[inline]
            #[must_use]
            pub unsafe fn #name(&self, #(#arguments),*) -> Option<&str> {
                native_text::borrow_native_text!(#read)
            }
        };
    }
    let mut getters = wrapper
        .methods
        .iter()
        .filter(|method| *name == method.struct_method_name);
    let cost = getters.any(|method| converts_path(&method.fn_name)).then(|| {
        quote! {
            /// On Windows, a directory with letters that are not ASCII is converted, which allocates and takes a lock.
        }
    });
    let closure = (!shared_closure).then(|| {
        quote! {
            /// Read native text without allocating. The borrow is valid only inside the closure.
            /// Missing text and invalid UTF-8 are returned as an empty string.
            #cost
            #[doc = #mutation]
            #[inline]
            pub fn #with_name<R>(&self, f: impl FnOnce(&str) -> R) -> R {
                native_text::with_native_text!(#read, f)
            }
        }
    });
    quote! {
        #closure

        /// Borrow native text without allocating. Missing text and invalid UTF-8 return an empty string.
        #cost
        ///
        /// # Safety
        #[doc = #validity]
        #[inline]
        #[must_use]
        pub unsafe fn #name(&self) -> &str {
            native_text::borrow_native_text!(#read)
        }
    }
}

/// The `with_x` closure form of the response poller's binary challenge. The caller generates
/// `x_owned`, which returns a `Vec<u8>`.
pub(crate) fn bytes_variants(wrapper: &crate::CWrapper, name: &Ident, read: TokenStream) -> TokenStream {
    let with_name = format_ident!("with_{name}");
    let rule = wrapper
        .text_changes(&name.to_string())
        .map(|(inside, _)| quote! { #[doc = #inside] });
    quote! {
        /// Read the bytes without allocating. The borrow is valid only inside the closure.
        #rule
        #[inline]
        pub fn #with_name<R>(&self, f: impl FnOnce(&[u8]) -> R) -> R {
            native_text::with_native_text!(#read, f)
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::test_bindings::{self, is_safe};

    fn native(name: &str) -> Method {
        Method {
            fn_name: name.into(),
            struct_method_name: name.rsplit('_').next().unwrap().into(),
            arguments: vec![],
            return_type: crate::Arg {
                name: String::new(),
                c_type: "* const :: std :: os :: raw :: c_char".into(),
                processing: crate::ArgProcessing::Default,
            },
            docs: Default::default(),
            variadic: false,
        }
    }

    #[test]
    fn unknown_text_requires_an_explicit_borrow_contract() {
        assert_eq!(method(&native("aeron_future_text")), StringView::Unchecked);
        assert_eq!(
            field(
                &crate::CWrapper {
                    type_name: "future_t".into(),
                    ..Default::default()
                },
                "text"
            ),
            StringView::Unchecked
        );
        assert_eq!(method(&native("aeron_errmsg")), StringView::Unchecked);
        assert_eq!(method(&native("aeron_version_text")), StringView::Static);
        assert_eq!(method(&native("aeron_publication_channel")), StringView::Borrowed);
        assert_eq!(
            field(
                &crate::CWrapper {
                    type_name: "aeron_archive_recording_descriptor_t".into(),
                    fields: vec![crate::Arg {
                        name: "original_channel".into(),
                        ..native("aeron_future_text").return_type
                    }],
                    ..Default::default()
                },
                "original_channel"
            ),
            StringView::Borrowed
        );
        assert_eq!(
            field(
                &crate::CWrapper {
                    type_name: "aeron_archive_control_response_poller_t".into(),
                    ..Default::default()
                },
                "error_message"
            ),
            StringView::Unchecked
        );
    }

    /// The docs of the getters name the cost of the conversion, so this must find the entries
    #[test]
    fn converted_paths_are_read_from_the_conversions() {
        assert!(converts_path("aeron_context_get_dir"));
        assert!(converts_path("aeron_tmpdir"));
        assert!(!converts_path("aeron_context_get_client_name"));
        // It takes a path and returns none
        assert!(!converts_path("aeron_context_set_dir"));
    }

    #[test]
    fn generated_text_getters_only_copy_when_the_name_requests_ownership() {
        use quote::ToTokens;
        let bindings = test_bindings::archive();
        // Droppable native text requires a scoped borrow or an unsafe getter.
        // Thread-local errors use the existing stack copy in the custom code.
        for (native, name, getter_safety, has_owned, closure) in [
            (
                "aeron_archive_context_t",
                "get_control_response_channel",
                Some(false),
                true,
                Some("with_control_response_channel"),
            ),
            (
                "aeron_archive_recording_descriptor_t",
                "original_channel",
                Some(true),
                false,
                None,
            ),
            ("aeron_publication_t", "channel", Some(true), false, None),
            ("aeron_t", "errmsg", None, true, None),
        ] {
            let methods = test_bindings::all_methods(&bindings, native);
            let getter = methods.get(name);
            assert_eq!(getter.map(is_safe), getter_safety, "{native}::{name}");
            if let Some(getter) = getter {
                assert!(getter.sig.output.to_token_stream().to_string().ends_with("str"));
                let body = getter.block.to_token_stream().to_string();
                assert!(!body.contains("to_owned"), "{native}::{name}");
                assert!(!body.contains("String ::"), "{native}::{name}");
            }
            if let Some(closure) = closure {
                assert!(is_safe(&methods[closure]));
            }
            if has_owned {
                let owned = &methods[&format!("{name}_owned")];
                assert!(is_safe(owned));
                assert_eq!(owned.sig.output.to_token_stream().to_string(), "-> String");
                assert!(owned.block.to_token_stream().to_string().contains("to_owned"));
            }
        }
    }

    /// The methods that hand-written code gives this type
    pub(crate) fn hand_written_methods(class: &str) -> Vec<syn::ImplItemFn> {
        let of_class = |item: &syn::ItemImpl| matches!(&*item.self_ty, syn::Type::Path(ty) if item.trait_.is_none() && ty.path.segments[0].ident == class);
        [crate::CUSTOM_AERON_CODE, crate::CUSTOM_ARCHIVE_CODE]
            .iter()
            .chain(crate::CUSTOM_DRIVER_CODE)
            .flat_map(|code| syn::parse_file(code).unwrap().items)
            .filter_map(|item| match item {
                syn::Item::Impl(item) if of_class(&item) => Some(item.items),
                _ => None,
            })
            .flatten()
            .filter_map(|item| match item {
                syn::ImplItem::Fn(item) => Some(item),
                _ => None,
            })
            .collect()
    }

    /// The poller's challenge is binary: bytes by the native length, with no text forms.
    #[test]
    fn challenge_buffer_has_byte_forms_and_no_text_forms() {
        use quote::ToTokens;
        let methods = test_bindings::methods(&test_bindings::archive(), "aeron_archive_control_response_poller_t");
        let owned = &methods["encoded_challenge_buffer_owned"];
        assert!(is_safe(owned));
        assert_eq!(owned.sig.output.to_token_stream().to_string(), "-> Vec < u8 >");
        let closure = &methods["with_encoded_challenge_buffer"];
        assert!(is_safe(closure));
        assert!(closure.sig.to_token_stream().to_string().contains("FnOnce (& [u8])"));
        let body = closure.block.to_token_stream().to_string();
        assert!(body.contains("encoded_challenge . length"), "{body}");
        assert!(!methods.contains_key("encoded_challenge_buffer"));
        // The error message is text, so it keeps all three forms
        assert!(methods.contains_key("error_message_owned"));
        assert!(methods.contains_key("with_error_message"));
        assert!(!is_safe(&methods["error_message"]));
    }

    #[test]
    fn immutable_record_text_does_not_need_an_unsafe_getter() {
        let bindings = test_bindings::driver();
        for (record, name) in [("aeron_system_counter_t", "label"), ("addrinfo", "ai_canonname")] {
            let wrapper = &bindings.wrappers[record];
            assert_eq!(field(wrapper, name), StringView::Borrowed);
            let mut mutable = wrapper.clone();
            mutable.methods.push(native("aeron_future_update"));
            assert_eq!(field(&mutable, name), StringView::Unchecked);
        }
    }
}
