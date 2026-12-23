//! Borrowing rules for text returned by native getters.

use crate::Method;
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
    match method.fn_name.as_str() {
        "aeron_version_full"
        | "aeron_version_text"
        | "aeron_version_gitsha"
        | "aeron_archive_client_version_text"
        | "aeron_archive_client_version_git_sha"
        | "aeron_driver_version_text"
        | "aeron_driver_version_git_sha"
        | "aeron_driver_threading_mode_to_string"
        | "aeron_driver_uri_get_offset_info"
        | "aeron_error_code_str" => StringView::Static,
        "aeron_publication_channel" | "aeron_cnc_filename" => StringView::Borrowed,
        // POSIX returns constant text; Windows writes into this bounded buffer.
        "aeron_tmpdir" => StringView::Argument("path"),
        _ => StringView::Unchecked,
    }
}

pub(crate) fn field(wrapper: &crate::CWrapper, field: &str) -> StringView {
    match (wrapper.type_name.as_str(), field) {
        // The poller's buffer is zero padded to its capacity; the challenge length is in `encoded_challenge`
        ("aeron_archive_control_response_poller_t", "encoded_challenge_buffer") => {
            StringView::Bytes("encoded_challenge.length")
        }
        // These keys point into caller storage and carry their own length, so they are not NUL terminated
        ("aeron_str_to_ptr_hash_map_key_t", "str_") => StringView::BorrowedWithLength("str_length"),
        ("aeron_flow_control_tagged_options_t", "strategy_name") => {
            StringView::BorrowedWithLength("strategy_name_length")
        }
        // Plain data with no native methods and no safe native writer. Every way to fill
        // their pointers (`new`, `from_native`, `from_ptr`, `clone_struct`) is unsafe and
        // requires the text to outlive the handle, and zeroed storage reads as empty
        ("aeron_udp_channel_params_t" | "aeron_ipc_channel_params_t", _) | ("aeron_uri_param_t", "key" | "value") => {
            StringView::Borrowed
        }
        ("aeron_publication_constants_t" | "aeron_subscription_constants_t", "channel")
        | ("aeron_image_constants_t", "source_identity")
        | ("aeron_archive_recording_descriptor_t", "stripped_channel" | "original_channel" | "source_identity")
        | ("aeron_archive_recording_subscription_descriptor_t", "stripped_channel")
        | ("aeron_archive_replication_params_t", "live_destination" | "replication_channel" | "src_response_channel") => {
            StringView::Borrowed
        }
        // Records without native methods have no safe writer for their text.
        // Their unsafe constructors require the pointers to remain valid.
        _ if !wrapper.opaque
            && wrapper.methods.is_empty()
            && wrapper
                .fields
                .iter()
                .any(|arg| arg.name == field && arg.is_c_string_any()) =>
        {
            StringView::Borrowed
        }
        _ => StringView::Unchecked,
    }
}

pub(crate) fn has_owned_method(wrapper: &str, method: &Method) -> bool {
    (wrapper.ends_with("_context_t") && method.struct_method_name.starts_with("get_"))
        || method.fn_name == "aeron_errmsg"
        || method.fn_name == "aeron_uri_string_builder_get"
}

/// Fields of these handles get the three forms: `x_owned`, `with_x` and unsafe `x`.
pub(crate) fn has_owned_field(wrapper: &str) -> bool {
    wrapper.ends_with("_context_t") || matches!(wrapper, "aeron_archive_control_response_poller_t" | "ifaddrs")
}

/// Context getters and the URI builder's parameter lookup also get a `with_x` closure form.
pub(crate) fn supports_scoped_method(wrapper: &str, method: &Method) -> bool {
    (matches!(
        wrapper,
        "aeron_context_t"
            | "aeron_driver_context_t"
            | "aeron_archive_context_t"
            | "aeron_archive_persistent_subscription_context_t"
    ) && method.struct_method_name.starts_with("get_"))
        || method.fn_name == "aeron_uri_string_builder_get"
}

const CONTROL_CHANNEL_RULE: &str = "Keep the context open throughout the borrow, including inside the closure.
These calls can rewrite both control channels. Avoid them on this context and its clones, even when reconnecting.

- Do not call a setter.
- Do not call `conclude()`.
- Do not connect with `connect()`.
- Do not start a connection with `async_connect()`.";

const REPLAY_CHANNEL_RULE: &str = "Keep the context open throughout the borrow, including inside the closure.

- Do not call a setter on this context or a clone.
- Do not pass this context or a clone to `AeronArchivePersistentSubscription::create()`. Aeron rewrites the replay channel to add `rejoin=false`.";

const RESPONSE_RULE: &str = "Keep the poller open throughout the borrow, including inside the closure.
Avoid any call that polls the same response buffer, even through another handle.

- Do not call the poller's `poll()`.
- Do not call `AeronArchive::do_work()`.
- Do not call `poll_for_recording_signals()`.
- Do not call `poll_for_error()`, `poll_for_error_response()` or `poll_for_error_response_as_string()`.
- Do not call `check_for_error_response()`.
- Do not send an archive request that waits for a reply, such as `get_recording_position()`.
- Do not call `AeronArchiveReplayMerge::do_work()` on this archive.
- Do not call the merge's `poll()`.
- Do not call the merge's `poll_fragments()`.";

/// The `with_x` closure form and the unsafe `x` form of a text getter `name`.
/// The caller generates `name_owned`. A field and its `get_` method share one `with_x`,
/// so the method passes `shared_closure` to skip the duplicate.
pub(crate) fn getter_variants(
    wrapper: &str,
    name: &Ident,
    arguments: &[TokenStream],
    read: TokenStream,
    shared_closure: bool,
) -> TokenStream {
    let name_text = name.to_string();
    let (mutation, validity) = match wrapper {
        "aeron_uri_string_builder_t" => (
            "Do not modify or reinitialise this builder inside the closure.",
            "The `&str` is valid until you modify or reinitialise this builder or drop it.",
        ),
        "aeron_archive_control_response_poller_t" => (RESPONSE_RULE, RESPONSE_RULE),
        "ifaddrs" => (
            "Keep the interface list live until the closure returns.",
            "The `&str` is valid until you free or change the interface list.",
        ),
        "aeron_context_t" => (
            "Do not call a setter on this object inside the closure.",
            "The `&str` is valid until you call a setter on this object or a clone of it, pass it to `Aeron::new`, or drop it.",
        ),
        "aeron_driver_context_t" => (
            "Do not call a setter on this object inside the closure.",
            "The `&str` is valid until you call a setter on this object or a clone of it, pass it to `AeronDriver::new`, or drop it.",
        ),
        "aeron_archive_context_t"
            if matches!(
                name_text.trim_start_matches("get_"),
                "control_request_channel" | "control_response_channel"
            ) =>
        {
            (CONTROL_CHANNEL_RULE, CONTROL_CHANNEL_RULE)
        }
        "aeron_archive_persistent_subscription_context_t" if name_text == "get_replay_channel" => {
            (REPLAY_CHANNEL_RULE, REPLAY_CHANNEL_RULE)
        }
        _ => (
            "Do not call a setter on this object or a clone inside the closure.",
            "The `&str` is valid until you call a setter on this object or a clone of it, or drop it.",
        ),
    };
    let with_name = format_ident!("with_{}", name_text.strip_prefix("get_").unwrap_or(&name_text));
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
    let cost = matches!(name_text.as_str(), "get_dir" | "get_aeron_directory_name").then(|| {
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
pub(crate) fn bytes_variants(name: &Ident, read: TokenStream) -> TokenStream {
    let with_name = format_ident!("with_{name}");
    quote! {
        /// Read the bytes without allocating. The borrow is valid only inside the closure.
        #[doc = #RESPONSE_RULE]
        #[inline]
        pub fn #with_name<R>(&self, f: impl FnOnce(&[u8]) -> R) -> R {
            native_text::with_native_text!(#read, f)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn generated_text_getters_only_copy_when_the_name_requests_ownership() {
        use quote::ToTokens;
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/archive.rs");
        let bindings = crate::parse_bindings_with_custom(&path, &[crate::CUSTOM_ARCHIVE_CODE]);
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
            let methods = generated_methods(&bindings, native);
            let getter = methods.iter().find(|method| method.sig.ident == name);
            assert_eq!(getter.is_some(), getter_safety.is_some(), "{native}::{name}");
            if let Some(getter) = getter {
                assert_eq!(
                    Some(matches!(getter.sig.safety, syn::Safety::Default)),
                    getter_safety,
                    "{native}::{name}"
                );
                assert!(getter.sig.output.to_token_stream().to_string().ends_with("str"));
                let body = getter.block.to_token_stream().to_string();
                assert!(!body.contains("to_owned"), "{native}::{name}");
                assert!(!body.contains("String ::"), "{native}::{name}");
            }
            if let Some(closure) = closure {
                let method = methods.iter().find(|method| method.sig.ident == closure);
                assert!(method.is_some_and(|method| matches!(method.sig.safety, syn::Safety::Default)));
            }
            if has_owned {
                let owned_name = format!("{name}_owned");
                let owned = methods.iter().find(|method| method.sig.ident == owned_name).unwrap();
                assert!(matches!(owned.sig.safety, syn::Safety::Default));
                assert_eq!(owned.sig.output.to_token_stream().to_string(), "-> String");
                assert!(owned.block.to_token_stream().to_string().contains("to_owned"));
            }
        }
    }

    fn generated_methods(bindings: &crate::CBinding, native: &str) -> Vec<syn::ImplItemFn> {
        let generated = crate::generate_rust_code(
            &bindings.wrappers[native],
            &bindings.wrappers,
            false,
            false,
            true,
            &bindings.handlers,
            &bindings.constants,
        );
        syn::parse2::<syn::File>(generated)
            .unwrap()
            .items
            .into_iter()
            .filter_map(|item| match item {
                syn::Item::Impl(item) => Some(item.items),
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
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/archive.rs");
        let bindings = crate::parse_bindings_with_custom(&path, &[crate::CUSTOM_ARCHIVE_CODE]);
        let methods = generated_methods(&bindings, "aeron_archive_control_response_poller_t");
        let find = |name: &str| methods.iter().find(|method| method.sig.ident == name);

        let owned = find("encoded_challenge_buffer_owned").unwrap();
        assert!(matches!(owned.sig.safety, syn::Safety::Default));
        assert_eq!(owned.sig.output.to_token_stream().to_string(), "-> Vec < u8 >");
        let closure = find("with_encoded_challenge_buffer").unwrap();
        assert!(matches!(closure.sig.safety, syn::Safety::Default));
        assert!(closure.sig.to_token_stream().to_string().contains("FnOnce (& [u8])"));
        let body = closure.block.to_token_stream().to_string();
        assert!(body.contains("encoded_challenge . length"), "{body}");
        assert!(find("encoded_challenge_buffer").is_none());
        // The error message is text, so it keeps all three forms
        assert!(find("error_message_owned").is_some());
        assert!(find("with_error_message").is_some());
        assert!(find("error_message").is_some_and(|getter| !matches!(getter.sig.safety, syn::Safety::Default)));
    }

    #[test]
    fn immutable_record_text_does_not_need_an_unsafe_getter() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/media_driver.rs");
        let bindings = crate::parse_bindings(&path);
        for (record, name) in [("aeron_system_counter_t", "label"), ("addrinfo", "ai_canonname")] {
            let wrapper = &bindings.wrappers[record];
            assert_eq!(field(wrapper, name), StringView::Borrowed);
            let mut mutable = wrapper.clone();
            mutable.methods.push(native("aeron_future_update"));
            assert_eq!(field(&mutable, name), StringView::Unchecked);
        }
    }
}
