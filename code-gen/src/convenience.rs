//! Shared templates for methods built from native signatures and URI keys.

use crate::{ArgProcessing, CWrapper, Method};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::BTreeMap;

/// Native counter IDs are constants, so they do not enter the struct generator.
pub(crate) fn system_counter_enum(constants: &[crate::Arg]) -> TokenStream {
    let variants: Vec<_> = constants
        .iter()
        .filter(|constant| constant.c_type == "u32")
        .filter_map(|constant| {
            constant.name.strip_prefix("AERON_SYSTEM_COUNTER_ID_").map(|name| {
                (
                    format_ident!("{}", crate::snake_to_pascal_case(&name.to_ascii_lowercase())),
                    constant.as_ident(),
                )
            })
        })
        .collect();
    if variants.is_empty() {
        return quote! {};
    }
    let declarations = variants.iter().map(|(variant, constant)| {
        let doc = format!("Native counter `{constant}`.");
        quote! { #[doc = #doc] #variant = #constant }
    });
    let conversions = variants
        .iter()
        .map(|(variant, constant)| quote! { #constant => Ok(Self::#variant) });
    quote! {
        /// Aeron Media Driver system counter IDs, read from the native bindings.
        #[repr(u32)]
        #[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
        #[non_exhaustive]
        pub enum AeronSystemCounterType { #(#declarations),* }
        impl std::convert::TryFrom<i32> for AeronSystemCounterType {
            type Error = UnknownSystemCounterId;
            fn try_from(value: i32) -> Result<Self, Self::Error> {
                match value as u32 { #(#conversions,)* _ => Err(UnknownSystemCounterId(value)) }
            }
        }
    }
}

pub(crate) fn generate(
    wrapper: &CWrapper,
    wrappers: &BTreeMap<String, CWrapper>,
    constants: &[crate::Arg],
) -> TokenStream {
    let class = format_ident!("{}", wrapper.class_name);
    let native = format_ident!("{}", wrapper.type_name);
    let mut durations = duration_methods(wrapper);
    durations.extend(optional_getters(wrapper));
    let destinations = destination_methods(wrapper, wrappers);
    let uri = uri_methods(wrapper, constants);
    let poller = descriptor_poller_methods(wrapper);
    let durations = if durations.is_empty() {
        quote! {}
    } else {
        quote! { impl<S: ResourceStorage<#native>> #class<S> { #durations } }
    };
    quote! {
        #durations
        #destinations
        #uri
        #poller
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Arg, test_bindings};

    #[test]
    fn system_counter_enum_uses_native_constants_and_preserves_variant_names() {
        let constants = [
            Arg {
                name: "AERON_SYSTEM_COUNTER_ID_BYTES_SENT".into(),
                c_type: "u32".into(),
                processing: ArgProcessing::Default,
            },
            Arg {
                name: "AERON_SYSTEM_COUNTER_ID_PUBLICATIONS_REVOKED".into(),
                c_type: "u32".into(),
                processing: ArgProcessing::Default,
            },
            Arg {
                name: "AERON_UNRELATED".into(),
                c_type: "u32".into(),
                processing: ArgProcessing::Default,
            },
        ];
        let syntax = syn::parse2::<syn::File>(system_counter_enum(&constants)).unwrap();
        let syn::Item::Enum(counter) = &syntax.items[0] else {
            panic!()
        };
        assert_eq!(counter.variants.len(), 2);
        assert_eq!(counter.variants[0].ident, "BytesSent");
        assert_eq!(counter.variants[1].ident, "PublicationsRevoked");
        for (variant, constant) in counter.variants.iter().zip(&constants) {
            let syn::Expr::Path(path) = &variant.discriminant.as_ref().unwrap().1 else {
                panic!()
            };
            assert!(path.path.is_ident(&constant.name));
        }
        assert!(system_counter_enum(&[]).is_empty());
    }

    fn methods(tokens: TokenStream) -> BTreeMap<String, syn::ImplItemFn> {
        syn::parse2::<syn::ItemImpl>(quote! { impl Example { #tokens } })
            .unwrap()
            .items
            .into_iter()
            .filter_map(|item| match item {
                syn::ImplItem::Fn(method) => Some((method.sig.ident.to_string(), method)),
                _ => None,
            })
            .collect()
    }

    fn context() -> CWrapper {
        let arg = |name: &str, c_type: &str| Arg {
            name: name.into(),
            c_type: c_type.into(),
            processing: ArgProcessing::Default,
        };
        CWrapper {
            type_name: "example_context_t".into(),
            methods: vec![
                Method {
                    fn_name: "example_context_set_timeout_ms".into(),
                    struct_method_name: "set_timeout_ms".into(),
                    arguments: vec![arg("context", "* mut example_context_t"), arg("value", "u64")],
                    return_type: arg("", ":: std :: os :: raw :: c_int"),
                    docs: Default::default(),
                    variadic: false,
                },
                Method {
                    fn_name: "example_context_get_timeout_ms".into(),
                    struct_method_name: "get_timeout_ms".into(),
                    arguments: vec![arg("context", "* mut example_context_t")],
                    return_type: arg("", "u64"),
                    docs: Default::default(),
                    variadic: false,
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn duration_helpers_use_matching_units_and_only_accept_valid_native_pairs() {
        let mut wrapper = context();
        let generated = methods(duration_methods(&wrapper));
        assert_eq!(generated.len(), 2);
        assert!(
            quote::ToTokens::to_token_stream(&generated["set_timeout"])
                .to_string()
                .contains("duration_to_millis")
        );
        assert!(
            quote::ToTokens::to_token_stream(&generated["get_timeout"])
                .to_string()
                .contains("from_millis")
        );
        wrapper.methods[0].arguments[1].c_type = "bool".into();
        wrapper.methods[1].return_type.c_type = "bool".into();
        assert!(duration_methods(&wrapper).is_empty());
        wrapper.methods[0].arguments[1].c_type = "i64".into();
        wrapper.methods[1].return_type.c_type = "i64".into();
        assert_eq!(methods(duration_methods(&wrapper)).len(), 2);
    }

    /// Every time setting has a raw form, which ends in its unit, and a `Duration` form
    #[test]
    fn each_time_setting_has_a_raw_and_a_duration_form() {
        let mut found = std::collections::BTreeSet::new();
        for bindings in test_bindings::all() {
            for wrapper in bindings.wrappers.values() {
                let forms = methods(duration_methods(wrapper));
                for method in &wrapper.methods {
                    let name = &method.struct_method_name;
                    let accessor = name.starts_with("set_") || name.starts_with("get_");
                    if !accessor || !(name.ends_with("_ns") || name.ends_with("_ms")) {
                        continue;
                    }
                    let setting = time_setting(wrapper, method)
                        .unwrap_or_else(|| panic!("{} has a shape the rule does not know", method.fn_name));
                    assert!(forms.contains_key(&setting.duration_name), "{}", method.fn_name);
                    let other = match setting.duration_name.split_once('_').unwrap() {
                        ("set", stem) => format!("get_{stem}"),
                        (_, stem) => format!("set_{stem}"),
                    };
                    assert!(forms.contains_key(&other), "{} has no {other}", method.fn_name);
                    found.insert(method.fn_name.clone());
                }
            }
        }
        assert!(found.len() >= 60, "{} time settings", found.len());
        for stem in INHERITED_TIMES {
            for access in ["get", "set"] {
                let function = format!("aeron_driver_context_{access}_{stem}_ns");
                assert!(found.contains(&function), "{function} is in no bindings file");
            }
        }
    }

    #[test]
    fn duration_helpers_preserve_native_and_custom_overrides() {
        let mut wrapper = context();
        wrapper.skipped_methods.insert("set_timeout".into());
        assert_eq!(
            methods(duration_methods(&wrapper))
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["get_timeout"]
        );
        wrapper.methods[1].struct_method_name = "get_timeout".into();
        assert!(duration_methods(&wrapper).is_empty());
    }

    fn uri_builder() -> CWrapper {
        let mut bindings = test_bindings::declared(
            "pub struct aeron_builder_stct { _unused: [u8; 0usize] }
            pub type aeron_builder_t = aeron_builder_stct;
            extern \"C\" {
                pub fn aeron_builder_put(
                    builder: *mut aeron_builder_t, key: *const c_char, value: *const c_char) -> c_int;
            }",
        );
        bindings.wrappers.remove("aeron_builder_t").unwrap()
    }

    #[test]
    fn uri_keys_have_unique_methods_and_use_checked_duration_conversion() {
        let bindings = test_bindings::client();
        let wrapper = uri_builder();
        let syntax = syn::parse2::<syn::File>(uri_methods(&wrapper, &bindings.constants)).unwrap();
        let syn::Item::Impl(implementation) = &syntax.items[0] else {
            panic!()
        };
        let names: std::collections::BTreeSet<_> = implementation
            .items
            .iter()
            .map(|item| {
                let syn::ImplItem::Fn(method) = item else { panic!() };
                method.sig.ident.to_string()
            })
            .collect();
        // Each of the 5 times has a raw form too
        assert_eq!(names.len(), 42 + 5);
        assert_eq!(names.len(), implementation.items.len());
        assert!(!names.contains("timestamp_offset_reserved"));
        let output = uri_methods(&wrapper, &bindings.constants).to_string();
        assert_eq!(output.matches("duration_to_nanos").count(), 5);
        assert!(uri_methods(&context(), &bindings.constants).is_empty());

        // A row for a parameter that Aeron renamed or dropped does nothing, so it must go
        let parameters: Vec<_> = bindings.constants.iter().filter_map(uri_parameter_name).collect();
        for (name, _) in URI_VALUES {
            assert!(
                parameters.iter().any(|parameter| parameter == name),
                "no URI key for {name}"
            );
        }
        for name in &parameters {
            let time = ["_timeout", "_delay", "_interval", "_linger"]
                .iter()
                .any(|end| name.ends_with(end));
            assert_eq!(time, matches!(uri_value(name), UriValue::Nanos), "{name}");
            assert_eq!(time, names.contains(&format!("{name}_ns")), "{name}");
        }
    }

    #[test]
    fn uri_names_strip_native_prefixes_and_only_accept_string_keys() {
        for (constant, c_type, expected) in [
            ("AERON_URI_ALIAS_KEY", "&[u8; 6]", Some("alias")),
            (
                "AERON_UDP_CHANNEL_CONTROL_MODE_KEY",
                "& [u8 ; 13usize]",
                Some("control_mode"),
            ),
            ("AERON_URI_STRING_BUILDER_MEDIA_KEY", "&[u8; 8]", Some("media")),
            ("AERON_URI_STRING_BUILDER_PREFIX_KEY", "&[u8; 9]", Some("prefix")),
            ("AERON_URI_TIMESTAMP_OFFSET_RESERVED", "&[u8; 9]", None),
            ("AERON_UDP_CHANNEL_CONTROL_MODE_MANUAL_VALUE", "&[u8; 7]", None),
            ("AERON_URI_MAX_LENGTH", "u32", None),
            ("AERON_CONTEXT_ALIAS_KEY", "&[u8; 6]", None),
            ("AERON_URI_NUMERIC_KEY", "u32", None),
            ("AERON_URI_WIDE_KEY", "&[u16; 6]", None),
            ("AERON_URI_MUTABLE_KEY", "&mut [u8; 6]", None),
            ("AERON_URI_EMPTY_KEY", "not a type", None),
            ("AERON_URI__KEY", "&[u8; 1]", None),
        ] {
            let constant = Arg {
                name: constant.into(),
                c_type: c_type.into(),
                processing: ArgProcessing::Default,
            };
            assert_eq!(uri_parameter_name(&constant).as_deref(), expected, "{}", constant.name);
        }
    }

    #[test]
    fn uri_generation_accepts_new_keys_and_preserves_overrides() {
        let constants = ["AERON_URI_FUTURE_OPTION_KEY", "AERON_URI_NAK_DELAY_KEY"].map(|name| Arg {
            name: name.into(),
            c_type: "&[u8; 16]".into(),
            processing: ArgProcessing::Default,
        });
        let mut wrapper = uri_builder();
        let generated = uri_methods(&wrapper, &constants);
        let output = generated.to_string();
        syn::parse2::<syn::File>(generated).unwrap();
        assert!(output.contains("fn future_option (& self , value : & str)"));
        assert!(output.contains("from_bytes_until_nul (AERON_URI_FUTURE_OPTION_KEY)"));
        assert!(output.contains("fn nak_delay (& self , value : std :: time :: Duration)"));
        assert!(output.contains("fn nak_delay_ns (& self , value : i64)"));
        assert!(!output.contains("fn alias"));

        wrapper
            .skipped_methods
            .extend(["future_option".into(), "nak_delay_ns".into()]);
        wrapper.methods.push(Method {
            struct_method_name: "nak_delay".into(),
            ..context().methods.remove(0)
        });
        let syn::Item::Impl(implementation) = syn::parse2::<syn::Item>(uri_methods(&wrapper, &constants)).unwrap()
        else {
            panic!()
        };
        assert!(implementation.items.is_empty());
    }

    #[test]
    fn destination_helpers_follow_available_native_operations() {
        let mut bindings = test_bindings::client();
        for (native, expected) in [
            ("aeron_subscription_t", 4),
            ("aeron_publication_t", 6),
            ("aeron_exclusive_publication_t", 6),
        ] {
            let code = destination_methods(&bindings.wrappers[native], &bindings.wrappers);
            let syn::Item::Impl(implementation) = syn::parse2::<syn::Item>(code).unwrap() else {
                panic!()
            };
            assert_eq!(implementation.items.len(), expected);
        }
        let wrapper = bindings.wrappers["aeron_publication_t"].clone();
        bindings.wrappers.remove("aeron_async_destination_t");
        assert!(destination_methods(&wrapper, &bindings.wrappers).is_empty());
    }
}

/// Driver context times that can be `AERON_NULL_VALUE`, which makes the driver use another setting.
/// Their `Duration` forms take and return `Option`
const INHERITED_TIMES: &[&str] = &["untethered_linger_timeout"];

/// A C getter or setter of a time, by its shape: `set_x_ns(handle, integer)` or
/// `get_x_ns(handle) -> integer`, in `ns` or `ms`.
struct TimeSetting {
    setter: bool,
    /// The name of the `Duration` form: the C name without its unit
    duration_name: String,
    nanos: bool,
    /// In [`INHERITED_TIMES`]
    inherited: bool,
}

fn time_setting(wrapper: &CWrapper, method: &Method) -> Option<TimeSetting> {
    let (name, unit) = method.struct_method_name.rsplit_once('_')?;
    let (kind, stem) = name.split_once('_')?;
    let integer = |arg: &crate::Arg| matches!(arg.c_type.as_str(), "u64" | "i64");
    let setter = match (kind, &method.arguments[..]) {
        ("set", [_, value]) if integer(value) => true,
        ("get", [_]) if integer(&method.return_type) => false,
        _ => return None,
    };
    if !matches!(unit, "ns" | "ms") || method.arguments[0].base_type() != wrapper.type_name {
        return None;
    }
    Some(TimeSetting {
        setter,
        duration_name: name.to_string(),
        nanos: unit == "ns",
        inherited: INHERITED_TIMES.contains(&stem),
    })
}

/// The `Duration` form of each time setting. The raw form, whose name ends in the unit, passes C's
/// integer through unchanged.
fn duration_methods(wrapper: &CWrapper) -> TokenStream {
    let mut output = TokenStream::new();
    for method in &wrapper.methods {
        let Some(setting) = time_setting(wrapper, method) else {
            continue;
        };
        if has_method(wrapper, &setting.duration_name) {
            continue;
        }
        let name = format_ident!("{}", setting.duration_name);
        let raw = format_ident!("{}", method.struct_method_name);
        if setting.setter {
            let conversion = if setting.nanos {
                quote! { duration_to_nanos(value) as _ }
            } else {
                quote! { duration_to_millis(value) as _ }
            };
            // Some setters return a 64-bit status that is always 0 for a live context
            let (output_type, end) = if method.return_type.is_c_raw_int() {
                (quote! { -> Result<i32, AeronCError> }, quote! {})
            } else {
                (quote! {}, quote! { ; })
            };
            if setting.inherited {
                output.extend(quote! {
                    /// Set a duration, or `None` for Aeron's default: the driver then uses the value
                    /// of a related setting. A duration above about 146 years is set as 146 years.
                    #[inline]
                    pub fn #name(&self, value: Option<std::time::Duration>) #output_type {
                        self.#raw(value.map_or(AERON_NULL_VALUE as _, |value| #conversion))#end
                    }
                });
                continue;
            }
            output.extend(quote! {
                /// Set a duration. Millisecond settings round fractional milliseconds up.
                /// A duration above about 146 years is set as 146 years.
                #[inline]
                pub fn #name(&self, value: std::time::Duration) #output_type {
                    self.#raw(#conversion)#end
                }
            });
        } else {
            let from = format_ident!("from_{}", if setting.nanos { "nanos" } else { "millis" });
            if setting.inherited {
                output.extend(quote! {
                    /// Read the configured duration. `None` when the driver uses the value of a related
                    /// setting.
                    #[inline]
                    pub fn #name(&self) -> Option<std::time::Duration> {
                        let value = self.#raw();
                        (value != AERON_NULL_VALUE).then(|| std::time::Duration::#from(value as u64))
                    }
                });
                continue;
            }
            output.extend(quote! {
                /// Read the configured duration.
                #[inline]
                pub fn #name(&self) -> std::time::Duration {
                    std::time::Duration::#from(self.#raw() as u64)
                }
            });
        }
    }
    output
}

/// C's pairs of getters `get_x_is_present(handle) -> bool` and `get_x_value(handle)`, as
/// `(x, flag, value)`
fn optional_getter_pairs(wrapper: &CWrapper) -> impl Iterator<Item = (&str, &Method, &Method)> {
    let reads_handle =
        |method: &Method| matches!(&method.arguments[..], [handle] if handle.base_type() == wrapper.type_name);
    wrapper.methods.iter().filter_map(move |flag| {
        let name = flag.struct_method_name.strip_suffix("_is_present")?;
        let value = wrapper
            .methods
            .iter()
            .find(|method| method.struct_method_name.strip_suffix("_value") == Some(name))?;
        (flag.return_type.c_type == "bool" && reads_handle(flag) && reads_handle(value)).then_some((name, flag, value))
    })
}

/// One getter that returns `Option` for each pair, which [`replaces_method`] drops.
fn optional_getters(wrapper: &CWrapper) -> TokenStream {
    optional_getter_pairs(wrapper)
        .map(|(name, flag, value)| {
            let ty = value.return_type.as_type();
            let [name, flag, value] = [name, &flag.fn_name, &value.fn_name].map(|name| format_ident!("{name}"));
            quote! {
                /// The configured value, or `None` when it is not set.
                #[inline]
                #[must_use]
                pub fn #name(&self) -> Option<#ty> {
                    // SAFETY: the handle is live for both reads.
                    unsafe { #flag(self.get_inner()).then(|| #value(self.get_inner())) }
                }
            }
        })
        .collect()
}

fn has_method(wrapper: &CWrapper, name: &str) -> bool {
    wrapper.skipped_methods.contains(name) || wrapper.methods.iter().any(|method| method.struct_method_name == name)
}

fn destination_methods(wrapper: &CWrapper, wrappers: &BTreeMap<String, CWrapper>) -> TokenStream {
    let class = format_ident!("{}", wrapper.class_name);
    let mut methods = TokenStream::new();
    for operation in ["add_destination", "remove_destination", "remove_destination_by_id"] {
        let native_name = format!("{}_async_{operation}", wrapper.without_name);
        // The operation is a method of the request that it makes
        let mut native_methods = wrappers.values().flat_map(|request| &request.methods);
        let Some(method) = native_methods.find(|method| method.fn_name == native_name) else {
            continue;
        };
        // Destination operations retain a client, this handle and one address or id.
        if method.arguments.len() != 4 || method.arguments[2].base_type() != wrapper.type_name {
            continue;
        }
        let argument = &method.arguments[3];
        if !argument.is_c_string() && argument.c_type != "i64" {
            continue;
        }
        let argument_name = argument.as_ident();
        let argument_type = if argument.is_c_string() {
            quote! { &std::ffi::CStr }
        } else {
            quote! { i64 }
        };
        let native = format_ident!("{}", native_name);
        let asynchronous = format_ident!("async_{operation}");
        let blocking = format_ident!("{operation}");
        if !has_method(wrapper, &asynchronous.to_string()) {
            methods.extend(quote! {
                /// Start a destination change, and call [`AeronAsyncDestination::poll`] until it is
                /// done. Dropping the operation does not cancel it.
                pub fn #asynchronous(&self, #argument_name: #argument_type)
                    -> Result<AeronAsyncDestination, AeronCError>
                {
                    let client = self.inner.get_handle_dependency::<Aeron>()
                        .ok_or_else(|| AeronCError::with_message(-1, "handle has no owning Aeron client"))?;
                    AeronAsyncDestination::#native(&client, self, #argument_name)
                }
            });
        }
        if !has_method(wrapper, &blocking.to_string()) {
            let blocks = format!(
                " Blocks the thread until the media driver answers, at most for `timeout`. In a loop, call [`Self::{asynchronous}`] and poll the result on each pass."
            );
            methods.extend(quote! {
                #[doc = #blocks]
                ///
                /// Wait for a destination change or the timeout. Drives an invoker conductor when needed.
                /// The handle retains its owning client. A timeout does not cancel the native operation.
                pub fn #blocking(&self, #argument_name: #argument_type, timeout: std::time::Duration)
                    -> Result<(), AeronCError>
                {
                    let mut idle = BackoffIdleStrategy::new();
                    let mut wait = RegistrationWait::new(timeout, &mut idle);
                    let client = self.inner.get_handle_dependency::<Aeron>()
                        .ok_or_else(|| AeronCError::with_message(-1, "handle has no owning Aeron client"))?;
                    wait.register(&client, || self.#asynchronous(#argument_name), AeronAsyncDestination::poll)
                }
            });
        }
    }
    if methods.is_empty() {
        quote! {}
    } else {
        quote! { impl #class { #methods } }
    }
}

// These pollers retain their reset callback between calls. Archive's internal pollers
// only borrow storage and can hold callbacks whose Rust owner has already returned.
pub(crate) fn is_descriptor_poller(wrapper: &CWrapper) -> bool {
    wrapper.type_name.ends_with("_descriptor_poller_t")
}

pub(crate) fn replaces_method(wrapper: &CWrapper, method: &Method) -> bool {
    (is_descriptor_poller(wrapper) && matches!(method.struct_method_name.as_str(), "reset" | "poll"))
        // C has one per type of parent, which all do the same. `AeronAsyncDestination::poll` is it
        || (method.fn_name.ends_with("_async_destination_poll")
            && method.arguments.len() == 1
            && method.return_type.is_c_raw_int())
        || optional_getter_pairs(wrapper).any(|(_, flag, value)| method == flag || method == value)
}

fn descriptor_poller_methods(wrapper: &CWrapper) -> TokenStream {
    if !is_descriptor_poller(wrapper) {
        return quote! {};
    }
    let class = format_ident!("{}", wrapper.class_name);
    let native = format_ident!("{}", wrapper.type_name);
    let stem = &wrapper.without_name;
    let create = format_ident!("{stem}_create");
    let close = format_ident!("{stem}_close");
    let reset = wrapper
        .methods
        .iter()
        .find(|method| method.struct_method_name == "reset")
        .expect("descriptor reset");
    let poll = format_ident!("{stem}_poll");
    let count = reset.arguments[2].as_ident();
    let consumer = reset
        .arguments
        .iter()
        .find(|arg| matches!(arg.processing, ArgProcessing::Handler(_)))
        .expect("descriptor consumer");
    let consumer_name = consumer.as_ident();
    let callback_type = format_ident!("{}", consumer.c_type);
    let callback_trait = format_ident!("{}Callback", crate::snake_to_pascal_case(&consumer.c_type));
    let trampoline = format_ident!("{}_callback_catch", consumer.c_type);
    let reset = format_ident!("{}", reset.fn_name);
    quote! {
        impl #class {
            /// Create a descriptor poller that keeps the Archive and its consumer alive.
            /// Send a request through the Archive proxy, then call `reset` with the request's
            /// correlation id and `poll` until `is_dispatch_complete`.
            /// It shares the Archive response stream. Do not use a blocking Archive call at the same time.
            pub fn new<H: #callback_trait + 'static>(archive: &AeronArchive, fragment_limit: i32,
                #consumer_name: &Handler<H>) -> Result<Self, AeronCError>
            {
                let context = archive.get_archive_context().get_inner();
                let subscription = archive.get_control_response_subscription().get_inner();
                let control_session_id = archive.control_session_id();
                let resource = ManagedCResource::<#native>::new(
                    move |poller| unsafe { #create(poller, context, subscription, control_session_id, fragment_limit) },
                    Some(Box::new(move |poller| unsafe { #close(*poller) })), false,
                )?;
                let poller = Self { inner: CResource::new(ResourceRef::new(resource)) };
                poller.inner.add_handle_dependency(archive);
                // No response carries the null correlation id, so the consumer waits for `reset`
                poller.reset(AERON_NULL_VALUE, 0, #consumer_name);
                Ok(poller)
            }

            /// Wait for the answer to the request sent with `correlation_id`, and pass each
            /// descriptor in it to this consumer. Call it before polling for a new request.
            /// It frees the consumer it replaces, so do not call it from inside that consumer.
            #[inline]
            pub fn reset<H: #callback_trait + 'static>(&self, correlation_id: i64, #count: i32,
                #consumer_name: &Handler<H>)
            {
                let callback: #callback_type = Some(#trampoline::<H, LocalCallback> as _);
                #[cfg(feature = "log-c-bindings")]
                log::info!("{}({correlation_id}, {})", stringify!(#reset), #count);
                // SAFETY: the poller is live, and the wrapper keeps the consumer until the next reset.
                unsafe {
                    #reset(self.get_inner(), correlation_id, #count, callback, #consumer_name.as_raw());
                    // C clears this only in `poll`, so a loop that checks it first would skip the
                    // new request. Aeron's Java client clears it here
                    (*self.get_inner()).is_dispatch_complete = false;
                }
                // C keeps only the latest consumer, so release the one this reset replaced
                self.inner.owner().replace_callback_dependency("descriptor_consumer", Some(#consumer_name.clone()));
            }

            /// Poll with the installed consumer. Resumes a consumer panic after C returns.
            #[inline]
            pub fn poll(&mut self) -> Result<i32, AeronCError> {
                let result = unsafe { #poll(self.get_inner()) };
                let outcome = AeronCError::check_status(result).map_err(|error| {
                    // SAFETY: the poller is live. C sets this when the answer itself failed.
                    if unsafe { (*self.get_inner()).error_on_fragment } {
                        AeronArchiveError::from_answer_number().into()
                    } else {
                        error
                    }
                });
                #[cfg(feature = "log-c-bindings")]
                log::info!("{}() -> {result}", stringify!(#poll));
                resume_caught_panic();
                outcome
            }
        }
    }
}

#[derive(Clone, Copy)]
enum UriValue {
    Text,
    Int32,
    Int64,
    Bool,
    Byte,
    /// An enum of names with an `as_c_str`
    Name(&'static str),
    /// An enum whose values carry settings. Its `Display` is the URI text
    Settings(&'static str),
    Nanos,
    /// One fixed value, so the setter is called by this name and takes none
    Spy,
}

/// The value type of each parameter that is not plain text, by its constant's name. The C type of
/// every key is a byte string, so these come from Aeron's URI definitions.
const URI_VALUES: &[(&str, UriValue)] = &[
    ("prefix", UriValue::Spy),
    ("media", UriValue::Name("Media")),
    ("control_mode", UriValue::Name("ControlMode")),
    ("cc", UriValue::Name("ChannelCongestionControl")),
    ("fc", UriValue::Settings("ChannelFlowControl")),
    ("session_id", UriValue::Settings("SessionId")),
    ("media_rcv_timestamp_offset", UriValue::Settings("TimestampOffset")),
    ("channel_rcv_timestamp_offset", UriValue::Settings("TimestampOffset")),
    ("channel_snd_timestamp_offset", UriValue::Settings("TimestampOffset")),
    ("sparse_term", UriValue::Bool),
    ("reliable", UriValue::Bool),
    ("eos", UriValue::Bool),
    ("tether", UriValue::Bool),
    ("group", UriValue::Bool),
    ("rejoin", UriValue::Bool),
    ("spies_simulate_connection", UriValue::Bool),
    ("ats", UriValue::Bool),
    ("initial_term_id", UriValue::Int32),
    ("term_id", UriValue::Int32),
    ("term_offset", UriValue::Int32),
    ("mtu_length", UriValue::Int32),
    ("ttl", UriValue::Int32),
    ("socket_sndbuf", UriValue::Int32),
    ("socket_rcvbuf", UriValue::Int32),
    ("receiver_window", UriValue::Int32),
    ("max_resend", UriValue::Int32),
    ("stream_id", UriValue::Int32),
    ("publication_window", UriValue::Int32),
    ("socket_tos", UriValue::Byte),
    ("gtag", UriValue::Int64),
    ("response_correlation_id", UriValue::Int64),
    ("linger_timeout", UriValue::Nanos),
    ("nak_delay", UriValue::Nanos),
    ("untethered_window_limit_timeout", UriValue::Nanos),
    ("untethered_resting_timeout", UriValue::Nanos),
    ("untethered_linger_timeout", UriValue::Nanos),
];

fn uri_value(name: &str) -> UriValue {
    URI_VALUES
        .iter()
        .find(|(parameter, _)| *parameter == name)
        .map_or(UriValue::Text, |(_, value)| *value)
}

fn uri_parameter_name(constant: &crate::Arg) -> Option<String> {
    let key = constant.name.strip_suffix("_KEY")?;
    let name = key
        .strip_prefix("AERON_URI_STRING_BUILDER_")
        .or_else(|| key.strip_prefix("AERON_URI_"))
        .or_else(|| key.strip_prefix("AERON_UDP_CHANNEL_"))?;
    // URI values and numeric limits are not parameter keys.
    let syn::Type::Reference(reference) = syn::parse_str(&constant.c_type).ok()? else {
        return None;
    };
    let syn::Type::Array(array) = *reference.elem else {
        return None;
    };
    let syn::Type::Path(element) = *array.elem else {
        return None;
    };
    if reference.mutability.is_some() || !element.path.is_ident("u8") || name.is_empty() {
        return None;
    }
    Some(name.to_ascii_lowercase())
}

fn uri_methods(wrapper: &CWrapper, constants: &[crate::Arg]) -> TokenStream {
    // A builder of channel URIs sets a parameter by its key: `put(builder, key, value)`
    let puts_text = |method: &Method| {
        method.struct_method_name == "put"
            && matches!(&method.arguments[..], [_, key, value] if key.is_c_string() && value.is_c_string())
    };
    if !wrapper.methods.iter().any(puts_text) {
        return quote! {};
    }
    let methods = constants
        .iter()
        .filter_map(|constant| uri_parameter_name(constant).map(|name| (name, constant.as_ident())))
        .map(|(name, key)| {
            let mut doc = format!("Set the URI parameter named by `{key}`.");
            let (ty, put, value) = match uri_value(&name) {
                UriValue::Text => (quote! { &str }, quote! { put_str }, quote! { value }),
                UriValue::Int32 => (quote! { i32 }, quote! { put_int32 }, quote! { value }),
                UriValue::Int64 => (quote! { i64 }, quote! { put_int64 }, quote! { value }),
                UriValue::Nanos => (quote! { i64 }, quote! { put_int64 }, quote! { value }),
                UriValue::Byte => (quote! { u8 }, quote! { put_int32 }, quote! { i32::from(value) }),
                UriValue::Bool => (
                    quote! { bool },
                    quote! { put },
                    quote! { if value { c"true" } else { c"false" } },
                ),
                UriValue::Name(ty) => {
                    let ty = format_ident!("{ty}");
                    (quote! { #ty }, quote! { put }, quote! { value.as_c_str() })
                }
                UriValue::Settings(ty) => {
                    let ty = format_ident!("{ty}");
                    (quote! { #ty }, quote! { put_str }, quote! { &value.to_string() })
                }
                UriValue::Spy => (quote! {}, quote! { put_str }, quote! { ChannelUri::SPY_QUALIFIER }),
            };
            let (name, argument) = if ty.is_empty() {
                doc = "Subscribe to what a publication on this host sends, without a network hop. Aeron \
                       calls this a spy: the channel starts with `aeron-spy:`."
                    .into();
                ("spy".to_owned(), quote! {})
            } else {
                (name, quote! { value: #ty })
            };
            // As for a context's time settings, the raw form ends in its unit
            let (name, duration) = if matches!(uri_value(&name), UriValue::Nanos) {
                doc += " The value is in nanoseconds.";
                let raw = format!("{name}_ns");
                let duration = (!has_method(wrapper, &name)).then(|| {
                    let (method, raw) = (format_ident!("{name}"), format_ident!("{raw}"));
                    let doc = format!(
                        "Set the URI parameter named by `{key}`. A duration above about 146 years is set as 146 years."
                    );
                    quote! {
                        #[doc = #doc]
                        pub fn #method(&self, value: std::time::Duration) -> Result<&Self, AeronCError> {
                            self.#raw(duration_to_nanos(value))
                        }
                    }
                });
                (raw, duration)
            } else {
                (name, None)
            };
            if has_method(wrapper, &name) {
                return quote! { #duration };
            }
            let method = format_ident!("{name}");
            quote! {
                #duration
                #[doc = #doc]
                pub fn #method(&self, #argument) -> Result<&Self, AeronCError> {
                    let key = std::ffi::CStr::from_bytes_until_nul(#key).map_err(|_| nul_in_text())?;
                    self.#put(key, #value)?;
                    Ok(self)
                }
            }
        });
    quote! { impl AeronUriStringBuilder { #(#methods)* } }
}
