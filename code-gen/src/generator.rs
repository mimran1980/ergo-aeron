use crate::c_facts::{Failure, FnFact, Need, TypeFact, can_be_null, family, type_has};
use crate::get_possible_wrappers;
#[allow(unused_imports)]
use crate::snake_to_pascal_case;
use crate::thread_safety::{
    handle_has_stable_pointer, handle_is_archive_context, handle_is_consumed_by_poll, handle_is_send_only,
    handle_is_shared, handle_is_single_owner, owner_is_shared,
};
use itertools::Itertools;
use proc_macro2::{Ident, TokenStream};
use quote::{ToTokens, format_ident, quote};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Deref;
use std::str::FromStr;
use syn::{ImplItem, Item, Type, parse_str};

// The macOS component bindings the regenerator reads, checked in under tools/regen, read by the snapshot tests.
#[cfg(test)]
pub const CLIENT_BINDINGS: &str = include_str!("../../tools/regen/bindings/aarch64-apple-darwin/client.rs");
#[cfg(test)]
pub const ARCHIVE_BINDINGS: &str = include_str!("../../tools/regen/bindings/aarch64-apple-darwin/archive.rs");
#[cfg(test)]
pub const MEDIA_DRIVER_BINDINGS: &str = include_str!("../../tools/regen/bindings/aarch64-apple-darwin/media_driver.rs");

#[derive(Debug, Clone, Default)]
pub struct CBinding {
    pub constants: Vec<Arg>,
    pub enums: Vec<NativeEnum>,
    pub wrappers: BTreeMap<String, CWrapper>,
    pub methods: Vec<Method>,
    pub handlers: Vec<CHandler>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct NativeEnum {
    pub name: String,
    pub repr: String,
    pub variants: Vec<String>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Method {
    pub fn_name: String,
    pub struct_method_name: String,
    pub return_type: Arg,
    pub arguments: Vec<Arg>,
    pub docs: BTreeSet<String>,
    /// The C function takes `...`, which the generated wrapper never passes
    pub variadic: bool,
}

/// Only a failing status owns the calling thread's diagnostic. Stream positions
/// have their own sentinel space, and signed values can be negative on success.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NativeReturn {
    Data,
    Status,
    PublicationPosition,
    /// An id, or `AERON_NULL_COUNTER_ID` when there is none, as the function's docs say
    NullableId,
}

impl Method {
    // Keep the exact call, error and logging sequence on the message and conductor paths.
    fn is_hot_call(&self) -> bool {
        let name = self.fn_name.as_str();
        self.failure() == Failure::Never
            || name.contains("_poll")
            || name.contains("_offer")
            || name.contains("_claim")
            || name.ends_with("_peek")
            || name.ends_with("_do_work")
    }

    /// Whether C's docs say this about the returned value
    fn returns(&self, text: &str) -> bool {
        self.docs
            .iter()
            .filter_map(|doc| doc.split_once("@return"))
            .any(|(_, documented)| documented.contains(text))
    }

    /// Whether a poll also counts work other than messages, so that it returns `WorkCount`
    fn counts_other_work(&self) -> bool {
        self.returns("done other work")
    }

    fn native_return(&self) -> NativeReturn {
        let documented_failure = self.returns("-1");
        // A search without an output returns what it found, or -1 for nothing
        let searches = self.return_type.is_c_raw_int()
            && self.fn_name.contains("_find")
            && !self.arguments.iter().skip(1).any(Arg::is_mut_pointer);
        if searches || self.returns("AERON_NULL_COUNTER_ID") {
            return NativeReturn::NullableId;
        }
        if self.return_type.c_type == "i64" && self.returns("a negative error value") && self.arguments.len() > 1 {
            // A publishing operation takes an input to append. Position and
            // channel-status queries only take the publication itself.
            NativeReturn::PublicationPosition
        } else if self.return_type.is_c_raw_int() {
            // The public nullary integer queries expose version components and
            // the signed TLS code. A context getter can also return signed data.
            if !documented_failure
                && ((self.arguments.is_empty() && !self.docs.is_empty())
                    || (self.arguments.len() == 1
                        && self.struct_method_name.starts_with("get_")
                        && family::is_context(self.arguments[0].base_type())))
            {
                NativeReturn::Data
            } else {
                NativeReturn::Status
            }
        } else if self.return_type.base_type() == "c_long" && documented_failure {
            NativeReturn::Status
        } else {
            NativeReturn::Data
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum ArgProcessing {
    Handler(Vec<Arg>),
    StringWithLength(Vec<Arg>),
    ByteArrayWithLength(Vec<Arg>),
    Default,
}

/// The closure form of a poll or peek is named after what the closure receives, read from its C
/// callback type and docs: `_fragments`, `_messages` or `_block`. `None` for any other call
fn closure_poll_name(method: &Method) -> Option<String> {
    let name = &method.struct_method_name;
    method.arguments.iter().find_map(|arg| {
        let ArgProcessing::Handler(parts) = &arg.processing else {
            return None;
        };
        let handler = &parts[0].c_type;
        if !type_has(handler, TypeFact::PanicsThrough) {
            return None;
        }
        if !family::is_fragment_handler(handler) {
            return Some(format!("{}_block", name.replace("block_", "")));
        }
        let assembled = method
            .docs
            .iter()
            .any(|doc| doc.contains("Delivers assembled messages"));
        let receives = if assembled { "messages" } else { "fragments" };
        Some(format!("{name}_{receives}"))
    })
}

/// Suffixes of native lifecycle calls (destroy, free, close, release, cancel). The owning handle
/// already makes these calls, so a generated raw form bypasses Rust ownership and is `unsafe`
const RAW_LIFECYCLE_SUFFIXES: &[&str] = &[
    "_delete", "_destroy", "_free", "_unmap", "_close", "_release", "_cancel",
];

/// The first line of a call that waits: until when, and what a loop calls instead
fn blocks_doc(until: &str, instead: &str) -> String {
    format!(" Blocks the thread until {until}. Call it at start-up. In a loop, call {instead} on each pass.")
}

/// C's docs do not say that a request to the Archive waits
const ARCHIVE_REQUEST: &str = "Blocks the thread until the Archive answers. It gives up after the message timeout of the Archive context, 10 seconds by default. Call it before your loop starts, or on a thread that may wait. A loop can send a request through [`AeronArchive::proxy`] instead, which does not wait for the answer.";

/// What C's docs leave out, as paragraphs after them
fn undocumented(method: &Method) -> impl Iterator<Item = TokenStream> {
    method.undocumented().map(|text| quote! { #[doc = ""] #[doc = #text] })
}

/// Returns an error when an argument is not as [`FnFact::Needs`] says
fn argument_check(method: &Method) -> Option<TokenStream> {
    let (name, need) = method.need()?;
    let argument = format_ident!("{name}");
    let (broken, message) = match need {
        Need::NotEmpty => (quote! { #argument.is_empty() }, "must not be empty"),
        Need::RoomForPath => (
            quote! { #argument.len() < 4096 },
            "must hold at least AERON_MAX_PATH (4096) bytes",
        ),
        Need::Callback => (quote! { #argument.is_none() }, "must be set"),
        Need::AddressWithPrefix => (
            quote! { !address_split_is_valid(#argument, true) },
            "has brackets, %, : or / out of order",
        ),
    };
    let message = format!("{name} {message}");
    Some(quote! {
        if #broken {
            return Err(AeronCError::with_message(-1, #message));
        }
    })
}

/// The check for a closure variant, whose callback is a closure rather than an `Option`, so a
/// callback check has nothing to test
fn closure_argument_check(method: &Method) -> Option<TokenStream> {
    let (_, need) = method.need()?;
    (need != Need::Callback).then(|| argument_check(method)).flatten()
}

/// A native operation whose preconditions the Rust signature cannot express.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnsafeReason {
    /// Driver-context suppliers expose raw callbacks without clientd arguments
    RawCallbackArgs,
    RawPointerArgs,
    /// A setter passes a value C frees later (see [`TypeFact::FreedByC`])
    CTakesOwnership,
    OutputHasPointers,
    RawLifecycle,
    /// A method of an output slot (see [`TypeFact::OutputSlot`])
    FollowsSlotPointers,
    /// The C function takes `...`: it reads one argument per conversion in `format`, and the
    /// wrapper passes none
    Variadic,
    /// A struct pointer followed by a count, such as `offerv`'s `iov` and `iovcnt`. The wrapper
    /// takes one struct by reference, and C reads or writes `count` of them
    StructArray,
    /// A pointer passed next to a separate `<name>_length`, `_len` or `_size` argument that the
    /// caller sets, such as `update_label(counter_id, label_length, label)`
    TrustedLength,
    /// See [`FnFact::Trusts`]
    TrustsCaller(&'static str),
    /// See [`mark_driver_internals`]
    DriverInternal,
}

impl UnsafeReason {
    fn safety_doc(self, method: &Method) -> &'static str {
        let name = method.fn_name.as_str();
        let own_text = match self {
            Self::RawLifecycle => method.ends_life(),
            Self::RawPointerArgs => method.raw_pointer(),
            _ => None,
        };
        if let Some(text) = own_text {
            return text;
        }
        match self {
            Self::RawCallbackArgs => {
                "Keep the supplier callable through driver shutdown and initialise its outputs before C uses them, without unwinding through C. Prefer the typed flow control, congestion control or name resolver setter."
            }
            Self::RawPointerArgs if method.arguments.iter().any(Arg::is_mut_c_string) => {
                "Pass an exclusively writable, NUL-terminated string because the parser scans to the terminator and overwrites separators in place."
            }
            Self::RawPointerArgs if name.ends_with("_idle") => {
                "Pass the live, exclusively held state initialised for this strategy because C reads it using the strategy's native layout. Use the Rust idle strategy for owned state."
            }
            Self::RawPointerArgs if name.contains("_mutex_") => {
                "Keep `mutex` in stable, aligned storage. Initialise it once before locking and unlock only from the owning thread."
            }
            Self::RawPointerArgs => {
                "Provide aligned storage for the full native count, with readable inputs and exclusively writable outputs."
            }
            Self::CTakesOwnership => {
                "C closes the counter during cleanup, so transfer it exactly once and keep its client alive to prevent a second close or a dangling pointer. Use the matching counter setter on `PersistentSubscriptionBuilder`."
            }
            Self::OutputHasPointers => {
                "Keep the queried handle open while using the output because its text and handle pointers dangle on close. Use `get_constants` to tie the result to the handle."
            }
            Self::RawLifecycle if name.ends_with("_init") && method.arguments.iter().any(Arg::is_byte_array) => {
                "Initialise unused storage with aligned buffers in the native record layout and keep them mapped until the last use, since C retains their addresses beyond the borrow."
            }
            Self::RawLifecycle if name.ends_with("_init") => {
                "Keep the supplied handles open until cleanup because reinitialising native state bypasses Rust's ownership tracking. Use `new` to retain the handles."
            }
            Self::RawLifecycle if name.ends_with("_release") => {
                "Release only a reference you retained separately, otherwise the owning image can access freed memory. Let the owning image drop to release its own reference."
            }
            Self::RawLifecycle
                if name.ends_with("_unmap")
                    || name.ends_with("_free")
                        && method.arguments.iter().any(|arg| family::is_mapping(arg.base_type())) =>
            {
                "Unmap a live mapping exactly once after all readers and writers finish, since every view into it immediately dangles."
            }
            Self::RawLifecycle if name.ends_with("_on_free") => {
                "Return only credentials allocated by this supplier, exactly once, since its callback releases their storage. Use `set_credentials_supplier_handler` to manage their lifetime."
            }
            Self::RawLifecycle if name.ends_with("_free") || name.ends_with("_delete") => {
                "Free only a live allocation from the matching native allocator, exactly once, after all users finish. Let an owning handle perform its own cleanup."
            }
            Self::RawLifecycle if name.ends_with("_destroy") => {
                "Destroy only an initialised, unlocked object with no users or waiters, since further access uses destroyed native state."
            }
            Self::RawLifecycle => {
                "This bypasses the owner, so prevent further access and a second cleanup through every alias, including `Drop`. Prefer the owning handle's close or cancel method."
            }
            Self::FollowsSlotPointers => {
                "Finish a successful claim exactly once with no outstanding views and its publication and client open, or C writes through a stale frame pointer. Use `try_claim` to enforce this."
            }
            Self::Variadic => {
                "Use a format with no conversions except `%%`. Other conversions read arguments this wrapper never passes."
            }
            Self::StructArray => {
                "C reads that many entries, starting at the one you pass. A record made with `new` is one entry, so its count is 1. For more, fill an array of the C struct and wrap its first entry with `from_ptr(array.as_mut_ptr())`. Keep the array and every buffer it names live and initialised for the call. The safe `offer_parts` does this for up to `MAX_OFFER_PARTS` message parts."
            }
            Self::TrustedLength => {
                "Keep the length non-negative and within the supplied storage because C accesses that many elements without checking the allocation."
            }
            Self::TrustsCaller(text) => text,
            Self::DriverInternal => {
                "Use driver-initialised objects on their owning thread and keep all command arguments alive until execution. The driver follows queued pointers after the call returns."
            }
        }
    }
}

/// One generated method of a wrapper
struct GeneratedMethod {
    tokens: TokenStream,
    /// Kept off handles lent to conductor callbacks, as it must not run on the conductor thread
    owner_thread_only: bool,
    /// Stores a callback, which only the owning handle can keep alive
    retains_callback: bool,
}

/// All matching rules, including overlaps between pointer and lifecycle calls.
struct MethodUnsafety(Vec<UnsafeReason>);

impl Method {
    /// Fills a caller's record, such as `aeron_image_constants`. The wrapper also has a
    /// lifetime-bound `get_*` form, which returns the record. Filling a caller's record needs a
    /// contract only if a safe operation can follow a pointer after the owner drops
    fn fills_record(&self) -> bool {
        let name = &*self.struct_method_name;
        matches!(
            name.strip_prefix("get_").unwrap_or(name),
            "constants" | "buffers" | "values"
        )
    }

    fn is_raw_lifecycle(&self) -> bool {
        let fn_name = self.fn_name.as_str();
        self.ends_life().is_some()
            // `..._on_close` says what a later close does
            || (RAW_LIFECYCLE_SUFFIXES.iter().any(|suffix| fn_name.ends_with(suffix))
                && !fn_name.ends_with("_on_close"))
            || fn_name.contains("_async_remove_")
            // `*_init` with arguments re-initialises live native state; the plain `new` is safe
            || (fn_name.ends_with("_init") && self.arguments.len() > 1)
    }

    /// Whether the call records a diagnostic: a printf format after the place in the source. The
    /// wrapper takes the text as `message` and passes it as the argument of `%s`, so a `%` in it is
    /// only text
    pub(crate) fn records_message(&self) -> bool {
        let names = self.arguments.windows(2).map(|pair| [&*pair[0].name, &*pair[1].name]);
        names.into_iter().any(|names| names == ["line_number", "format"])
    }
}

impl MethodUnsafety {
    fn new(
        type_name: &str,
        method: &Method,
        wrappers: &BTreeMap<String, CWrapper>,
        fn_arguments: &[TokenStream],
        callback_aliases: &BTreeSet<String>,
    ) -> Self {
        let fn_name = method.fn_name.as_str();
        let output_has_pointers = method.fills_record()
            && method
                .arguments
                .get(1)
                .and_then(|arg| wrappers.get(arg.base_type()))
                .is_some_and(|w| w.requires_live_targets(wrappers));
        let c_takes_ownership = fn_name.contains("_set_")
            && method
                .arguments
                .iter()
                .skip(1)
                .any(|arg| type_has(arg.base_type(), TypeFact::FreedByC));
        let raw_pointer_args = !method.has(FnFact::IgnoresPointer)
            && fn_arguments.iter().any(|arg| {
                matches!(syn::parse2::<syn::FnArg>(arg.clone()),
                Ok(syn::FnArg::Typed(arg)) if matches!(*arg.ty, Type::Ptr(_)))
            });
        // Driver-context suppliers expose raw callbacks without clientd arguments
        let raw_callback_args = fn_name.ends_with("_supplier")
            && !method.arguments.iter().any(Arg::is_c_void)
            && fn_arguments.iter().any(|arg| {
                matches!(syn::parse2::<syn::FnArg>(arg.clone()),
                    Ok(syn::FnArg::Typed(arg)) if matches!(*arg.ty, Type::Path(ref path)
                        if path.path.segments.last().is_some_and(|segment|
                            callback_aliases.contains(&segment.ident.to_string()))))
            });
        let follows_slot_pointers = type_has(type_name, TypeFact::OutputSlot);
        let variadic = method.variadic && !method.records_message();
        let struct_array = method
            .arguments
            .iter()
            .any(|arg| crate::arg_classifier::starts_struct_array(method, arg, wrappers));
        // Pairs the parser folded into a slice or `&str` carry their own length, so only
        // lengths still passed through as plain arguments count
        let trusted_length = method.arguments.iter().any(|length| {
            matches!(length.processing, ArgProcessing::Default)
                && (["_length", "_len", "_size"]
                    .iter()
                    .find_map(|suffix| length.name.strip_suffix(suffix))
                    .is_some_and(|base| {
                        method
                            .arguments
                            .iter()
                            .any(|arg| arg.name == base && arg.is_any_pointer())
                    })
                    // A bare length such as `append_to_label(counter_id, length, value)` sizes the
                    // string or byte pointer beside it. Other pointers are not sized by it, as in
                    // `try_claim(publication, length, buffer_claim)` or `on_nak`'s `resend_clientd`
                    || (["length", "len", "size"].contains(&length.name.as_str())
                        && method
                            .arguments
                            .iter()
                            .any(|arg| arg.is_c_string_any() || (arg.is_any_pointer() && arg.base_type() == "u8"))))
        });
        // The wrapper checks the argument these rules are about
        let checked = method.need().is_some();
        let struct_array = struct_array && !checked;
        let trusted_length = trusted_length && !checked;
        Self(
            [
                (raw_callback_args, UnsafeReason::RawCallbackArgs),
                (raw_pointer_args, UnsafeReason::RawPointerArgs),
                (c_takes_ownership, UnsafeReason::CTakesOwnership),
                (output_has_pointers, UnsafeReason::OutputHasPointers),
                (method.is_raw_lifecycle(), UnsafeReason::RawLifecycle),
                (follows_slot_pointers, UnsafeReason::FollowsSlotPointers),
                (variadic, UnsafeReason::Variadic),
                (struct_array, UnsafeReason::StructArray),
                (trusted_length, UnsafeReason::TrustedLength),
                (
                    wrappers.get(type_name).is_some_and(|wrapper| wrapper.driver_internal),
                    UnsafeReason::DriverInternal,
                ),
            ]
            .into_iter()
            .filter_map(|(applies, reason)| applies.then_some(reason))
            .chain(method.trusts().map(UnsafeReason::TrustsCaller))
            .collect(),
        )
    }

    fn any(&self) -> bool {
        !self.0.is_empty()
    }

    fn docs(&self, method: &Method) -> TokenStream {
        if !self.any() {
            return quote! {};
        }
        // Rules can describe the same obligation, e.g. the pointer and lifecycle of `aeron_free`.
        let contracts = self.0.iter().map(|reason| reason.safety_doc(method)).unique();
        quote! { #[doc = ""] #[doc = "# Safety"] #(#[doc = #contracts])* }
    }
}

pub fn is_sync_handler_type(c_type: &str) -> bool {
    type_has(c_type, TypeFact::CalledInside)
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Arg {
    pub name: String,
    pub c_type: String,
    pub processing: ArgProcessing,
}

impl Arg {
    pub fn is_primitive(&self) -> bool {
        static PRIMITIVE_TYPES: &[&str] = &[
            "i64", "u64", "f32", "f64", "i32", "i16", "u32", "u16", "bool", "usize", "isize", "c_int",
        ];
        PRIMITIVE_TYPES.iter().any(|&f| self.c_type.ends_with(f))
    }
}

impl Arg {
    const C_INT_RETURN_TYPE_STR: &'static str = ":: std :: os :: raw :: c_int";
    const C_CHAR_STR: &'static str = "* const :: std :: os :: raw :: c_char";
    const C_MUT_CHAR_STR: &'static str = "* mut :: std :: os :: raw :: c_char";
    const C_BYTE_ARRAY: &'static str = "* const u8";
    const C_BYTE_MUT_ARRAY: &'static str = "* mut u8";
    const STAR_MUT: &'static str = "* mut";
    const DOUBLE_STAR_MUT: &'static str = "* mut * mut";
    const C_VOID: &'static str = "* mut :: std :: os :: raw :: c_void";

    pub fn is_any_pointer(&self) -> bool {
        self.c_type.starts_with("* const") || self.c_type.starts_with("* mut")
    }

    pub fn is_c_string(&self) -> bool {
        self.c_type == Self::C_CHAR_STR
    }

    pub fn is_c_string_any(&self) -> bool {
        self.is_c_string() || self.is_mut_c_string()
    }

    pub fn is_mut_c_string(&self) -> bool {
        self.c_type == Self::C_MUT_CHAR_STR
    }

    pub fn is_usize(&self) -> bool {
        self.c_type == "usize"
    }

    pub fn is_byte_array(&self) -> bool {
        self.c_type == Self::C_BYTE_ARRAY || self.c_type == Self::C_BYTE_MUT_ARRAY
    }

    pub fn is_mut_byte_array(&self) -> bool {
        self.c_type == Self::C_BYTE_MUT_ARRAY
    }

    pub fn is_c_raw_int(&self) -> bool {
        self.c_type == Self::C_INT_RETURN_TYPE_STR
    }

    pub fn is_mut_pointer(&self) -> bool {
        self.c_type.starts_with(Self::STAR_MUT)
    }

    pub fn is_double_mut_pointer(&self) -> bool {
        self.c_type.starts_with(Self::DOUBLE_STAR_MUT)
    }

    pub fn is_single_mut_pointer(&self) -> bool {
        self.is_mut_pointer() && !self.is_double_mut_pointer()
    }

    pub fn is_c_void(&self) -> bool {
        self.c_type == Self::C_VOID
    }

    /// The type without pointers or qualifiers, e.g. `aeron_header_t` for `* mut aeron_header_t`
    pub fn base_type(&self) -> &str {
        self.c_type.split_whitespace().last().unwrap_or(&self.c_type)
    }
}

impl Deref for Arg {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.c_type
    }
}

impl Arg {
    pub fn as_ident(&self) -> Ident {
        Ident::new(&self.name, proc_macro2::Span::call_site())
    }

    pub fn as_type(&self) -> Type {
        parse_str(&self.c_type).expect("Invalid argument type")
    }
}

#[derive(Debug, Clone)]
pub struct CHandler {
    pub type_name: String,
    pub args: Vec<Arg>,
    pub return_type: Arg,
    pub docs: BTreeSet<String>,
    pub fn_mut_signature: TokenStream,
}

impl CHandler {
    /// C asks it for a value to put in the message. A send does so for each fragment, so it is
    /// always a closure. A `Handler` would take a lock each time
    pub(crate) fn supplies_value(&self) -> bool {
        self.return_type.c_type == "i64"
    }

    /// It gets the code and the text of an error. The client conductor calls it, and must not wait
    /// for a lock
    fn reports_errors(&self) -> bool {
        let names = self.args.windows(2).map(|pair| [&*pair[0].name, &*pair[1].name]);
        names.into_iter().any(|names| names == ["errcode", "message"])
    }
}

#[derive(Debug, Clone)]
pub struct ReturnType<'a> {
    original: &'a Arg,
    local_callbacks: bool,
    owned_strings: bool,
    wrappers: &'a BTreeMap<String, CWrapper>,
}

impl<'a> ReturnType<'a> {
    pub fn new(original_c_type: &'a Arg, wrappers: &'a BTreeMap<String, CWrapper>) -> Self {
        ReturnType {
            original: original_c_type,
            local_callbacks: false,
            owned_strings: false,
            wrappers,
        }
    }

    pub fn with_local_callbacks(mut self, enabled: bool) -> Self {
        self.local_callbacks = enabled;
        self
    }

    /// Getters must return a copy because another `&self` method can replace C's buffer.
    pub fn with_owned_strings(mut self) -> Self {
        self.owned_strings = true;
        self
    }
    fn callback_policy(&self, handler: &Type) -> TokenStream {
        if self.local_callbacks {
            let p = format_ident!("{}Policy", handler.to_token_stream().to_string());
            quote! { #p }
        } else {
            quote! { SharedCallback }
        }
    }

    pub fn get_new_return_type(&self, use_ref_for_cwrapper: bool) -> TokenStream {
        if let ArgProcessing::Handler(_) = self.original.processing {
            if self.original.name.len() > 0 {
                if !self.original.is_mut_pointer() {
                    let new_type =
                        parse_str::<Type>(&format!("{}HandlerImpl", snake_to_pascal_case(&self.original.c_type)))
                            .expect("Invalid class name in wrapper");
                    let policy = self.callback_policy(&new_type);
                    return quote! { Option<&Handler<#new_type, #policy>> };
                } else {
                    return quote! {};
                }
            }
        } else if let ArgProcessing::StringWithLength(_) = self.original.processing {
            if self.original.name.len() > 0 {
                if self.original.is_c_string() {
                    return if self.owned_strings {
                        quote! { String }
                    } else {
                        quote! { &str }
                    };
                } else if self.original.is_mut_c_string() {
                    // snprintf-style fill buffer: `&mut [u8]` as arg, `&str` as field.
                    if use_ref_for_cwrapper {
                        return quote! { &mut [u8] };
                    } else {
                        return if self.owned_strings {
                            quote! { String }
                        } else {
                            quote! { &str }
                        };
                    }
                } else {
                    return quote! {};
                }
            }
        } else if let ArgProcessing::ByteArrayWithLength(_) = self.original.processing {
            if self.original.name.len() > 0 {
                if self.original.is_byte_array() {
                    if self.original.is_mut_byte_array() {
                        return quote! { &mut [u8] };
                    } else {
                        return quote! { &[u8] };
                    }
                } else {
                    return quote! {};
                }
            }
        }

        if let Some(wrapper) = self.pointee_wrapper() {
            let new_type = parse_str::<Type>(&wrapper.class_name).expect("Invalid class name in wrapper");
            if use_ref_for_cwrapper {
                return quote! { &#new_type };
            } else {
                return quote! { #new_type };
            }
        }
        if let Some(wrapper) = self.wrappers.get(&self.original.c_type) {
            let new_type = parse_str::<Type>(&wrapper.class_name).expect("Invalid wrapper");
            let native = format_ident!("{}", wrapper.type_name);
            return quote! { #new_type<Inline<#native>> };
        }
        if self.original.is_c_string() {
            if self.owned_strings {
                return quote! { String };
            }
            // if incoming argument use &CString
            if use_ref_for_cwrapper {
                return quote! { &std::ffi::CStr };
            } else {
                return quote! { &str };
            }
        }
        let return_type = self.original.as_type();
        if use_ref_for_cwrapper && self.original.is_single_mut_pointer() && self.original.is_primitive() {
            let mut_type: Type =
                parse_str(&return_type.to_token_stream().to_string().replace("* mut ", "&mut ")).unwrap();
            return quote! { #mut_type };
        }
        quote! { #return_type }
    }

    /// If this is a pointer to a C struct we have a Rust wrapper for, returns that wrapper, e.g.
    /// `aeron_header_t *header` gives `AeronHeader`. Anything else, such as an `int64_t` or a
    /// `const char *`, gives `None`
    fn pointee_wrapper(&self) -> Option<&CWrapper> {
        if !self.original.is_single_mut_pointer() {
            return None;
        }
        self.wrappers.get(self.original.base_type())
    }

    /// [`Self::pointee_wrapper`] for a callback argument, skipping handler and string/buffer args
    fn callback_wrapper(&self) -> Option<&CWrapper> {
        if !matches!(self.original.processing, ArgProcessing::Default) {
            return None;
        }
        self.pointee_wrapper()
    }

    /// Borrow a native struct only for the callback. Aeron can free its fields as
    /// soon as the callback returns (see `aeron_archive_recording_descriptor_poller.c`).
    /// Copy the fields you need, e.g. `d.recording_id()` or `d.original_channel().to_owned()`.
    /// The Archive ownership doctests check that a descriptor cannot escape.
    ///
    /// A type that C lends to callbacks on the conductor thread comes in as `Lent` storage
    /// (see `lent_to_conductor_callbacks`)
    ///
    /// A `nullable` struct argument (see `TypeFact::CanBeNull`) comes in as an `Option`
    pub fn get_callback_arg_type(&self, handlers: &[CHandler], nullable: bool) -> TokenStream {
        if let Some(wrapper) = self.callback_wrapper() {
            let class = format_ident!("{}", wrapper.class_name);
            let native = format_ident!("{}", wrapper.type_name);
            if lent_to_conductor_callbacks(wrapper, handlers) {
                return quote! { &#class<Lent<'_, #native>> };
            }
            if nullable {
                return quote! { Option<&#class<Borrowed<#native>>> };
            }
            return quote! { &#class<Borrowed<#native>> };
        }
        self.get_new_return_type(false)
    }

    /// Turns the raw C argument into the type from [`Self::get_callback_arg_type`]. For a struct
    /// pointer `header` this gives `&AeronHeader::from_ptr(header)` when `is_callback_only` (no
    /// safe `From` there) and `&AeronImage::from(image)` otherwise
    pub fn handle_c_to_rs_callback_arg(&self, arg: TokenStream, handlers: &[CHandler], nullable: bool) -> TokenStream {
        let Some(wrapper) = self.callback_wrapper() else {
            // The error handler's message and the error log's text
            if self.original.is_c_string_any() && matches!(self.original.name.as_str(), "message" | "error") {
                let length = match &self.original.processing {
                    ArgProcessing::StringWithLength(args) => {
                        let length = args[1].as_ident();
                        quote! { Some(#length as usize) }
                    }
                    _ => quote! { None },
                };
                return quote! { &unsafe { native_text::decoded_text(#arg, #length) } };
            }
            return self.handle_c_to_rs_return(arg, false);
        };
        let class = parse_str::<Type>(&wrapper.class_name).expect("Invalid class name in wrapper");
        // SAFETY: Aeron supplies a live, non-null object for this callback.
        // Borrowed storage owns nothing, and the reference cannot escape the call.
        if lent_to_conductor_callbacks(wrapper, handlers) {
            return quote! { &#class::from_resource(unsafe { Lent::new(#arg as *mut _) }) };
        }
        if nullable {
            // The temporary `Option` lives until the handler call returns
            return quote! {
                (if #arg.is_null() { None } else { Some(unsafe { #class::from_ptr(#arg as *mut _) }) }).as_ref()
            };
        }
        quote! { &unsafe { #class::from_ptr(#arg as *mut _) } }
    }

    pub fn handle_c_to_rs_return(&self, result: TokenStream, use_self: bool) -> TokenStream {
        if let ArgProcessing::StringWithLength(args) = &self.original.processing {
            if !self.original.is_c_string_any() {
                return quote! {};
            }
            // Field read: text + stored length (buffer need not be NUL-terminated).
            let string_ptr = &args[0].as_ident();
            let length = &args[1].as_ident();
            let me = if use_self {
                quote! {unsafe { self.get_inner_ref() }.}
            } else {
                quote! {}
            };
            if self.owned_strings {
                return quote! {
                    if #me #string_ptr.is_null() { String::new() } else {
                        unsafe { std::str::from_utf8(std::slice::from_raw_parts(#me #string_ptr as *const u8, #me #length.try_into().unwrap())).unwrap_or("").to_owned() }
                    }
                };
            }
            return quote! {
                if #me #string_ptr.is_null() { "" } else { unsafe { std::str::from_utf8(std::slice::from_raw_parts(#me #string_ptr as *const u8, #me #length.try_into().unwrap())).unwrap_or("") } }
            };
        }
        if let ArgProcessing::ByteArrayWithLength(args) = &self.original.processing {
            if !self.original.is_byte_array() {
                return quote! {};
            } else {
                let star_const = &args[0].as_ident();
                let length = &args[1].as_ident();
                let me = if use_self {
                    quote! {unsafe { self.get_inner_ref() }.}
                } else {
                    quote! {}
                };
                if self.original.is_mut_byte_array() {
                    return quote! {
                        unsafe { if #me #star_const.is_null() { &mut [] as &mut [_]  } else {std::slice::from_raw_parts_mut(#me #star_const, #me #length.try_into().unwrap()) } }
                    };
                } else {
                    return quote! {
                        if #me #star_const.is_null() { &[] as &[_]  } else { std::slice::from_raw_parts(#me #star_const, #me #length.try_into().unwrap()) }
                    };
                }
            }
        }

        if self.original.is_c_string() {
            if self.owned_strings {
                return quote! { if #result.is_null() { String::new() } else { unsafe { std::ffi::CStr::from_ptr(#result).to_str().unwrap_or("").to_owned() } } };
            }
            return quote! { if #result.is_null() { ""} else { unsafe { std::ffi::CStr::from_ptr(#result).to_str().unwrap_or("") } } };
        } else if self.original.is_single_mut_pointer() && self.original.is_primitive() {
            return result;
        } else if let Some(wrapper) = self.pointee_wrapper() {
            let class = format_ident!("{}", wrapper.class_name);
            quote! { unsafe { #class::from_ptr(std::ptr::NonNull::new(#result as *mut _).expect("native getter returned null").as_ptr()) } }
        } else if let Some(wrapper) = self.wrappers.get(&self.original.c_type) {
            let class = format_ident!("{}", wrapper.class_name);
            quote! { unsafe { #class::from_native(#result) } }
        } else {
            quote! { #result.into() }
        }
    }

    /// Generic bounds for a handler argument. `force_static` is used by constructors,
    /// where the handler is always cloned into the created resource's dependencies
    /// (requiring `'static` for the `dyn Any` storage). For plain methods, only
    /// *retained* handlers (see `TypeFact::CalledInside`) get the `'static` bound.
    /// Synchronous handlers may borrow local state, and their `_fn` closure variants
    /// rely on that.
    pub fn method_generics_for_where(&self, force_static: bool, shared_owner: bool) -> Option<TokenStream> {
        if let ArgProcessing::Handler(handler_client) = &self.original.processing {
            if !self.original.is_mut_pointer() {
                let handler = handler_client.get(0).unwrap();
                let new_type = parse_str::<Type>(&format!("{}HandlerImpl", snake_to_pascal_case(&handler.c_type)))
                    .expect("Invalid class name in wrapper");
                let new_handler = parse_str::<Type>(&format!("{}Callback", snake_to_pascal_case(&handler.c_type)))
                    .expect("Invalid class name in wrapper");
                let policy = self.callback_policy(&new_type);
                let policy_generic = if self.local_callbacks {
                    quote! { , #policy: CallbackPolicy }
                } else {
                    quote! {}
                };
                let needs_static = force_static || !is_sync_handler_type(&handler.c_type);
                let send = if shared_owner {
                    quote! { + Send }
                } else {
                    quote! {}
                };
                return if needs_static {
                    Some(quote! {
                        #new_type: #new_handler #send + 'static #policy_generic
                    })
                } else {
                    Some(quote! {
                        #new_type: #new_handler #policy_generic
                    })
                };
            }
        }
        None
    }

    pub fn handle_rs_to_c_return(&self, result: TokenStream, include_field_name: bool) -> TokenStream {
        if let ArgProcessing::Handler(handler_client) = &self.original.processing {
            if !self.original.is_mut_pointer() {
                let handler = handler_client.get(0).unwrap();
                let handler_name = handler.as_ident();
                let handler_type = handler.as_type();
                let clientd_name = handler_client.get(1).unwrap().as_ident();
                // constructors keep the handler: a poll-path handler panic is caught and raised by
                // the poll above, anything else C fires later is logged (as in arg_classifier)
                let suffix = if type_has(&handler.c_type, TypeFact::PanicsThrough) {
                    "_catch"
                } else {
                    ""
                };
                let method_name = format_ident!("{}_callback{}", handler.c_type, suffix);
                let new_type =
                    parse_str::<Type>(&format!("{}HandlerImpl", snake_to_pascal_case(&self.original.c_type)))
                        .expect("Invalid class name in wrapper");
                let policy = self.callback_policy(&new_type);
                if include_field_name {
                    return quote! {
                        #handler_name: { let callback: #handler_type = if #handler_name.is_none() { None } else { Some(#method_name::<#new_type, #policy>) }; callback },
                        #clientd_name: #handler_name.map(|m|m.as_raw()).unwrap_or_else(|| std::ptr::null_mut())
                    };
                } else {
                    return quote! {
                        { let callback: #handler_type = if #handler_name.is_none() { None } else { Some(#method_name::<#new_type, #policy>) }; callback },
                        #handler_name.map(|m|m.as_raw()).unwrap_or_else(|| std::ptr::null_mut())
                    };
                }
            } else {
                return quote! {};
            }
        }
        // Slice lengths are cast with `as _` because the C length is `usize` or `int32_t` (see
        // `process_types`); a slice over `i32::MAX` bytes would wrap for the `int32_t` case
        if let ArgProcessing::StringWithLength(handler_client) = &self.original.processing {
            // Emit the (pointer, length) pair once, on the length argument.
            if !self.original.is_c_string_any() {
                let array = handler_client.get(0).unwrap();
                let array_name = array.as_ident();
                let length_name = handler_client.get(1).unwrap().as_ident();
                // `&str` in-param for const buffers; `&mut [u8]` fill-buffer for mut ones.
                let ptr = if array.is_mut_c_string() {
                    quote! { #array_name.as_mut_ptr() as *mut _ }
                } else {
                    quote! { #array_name.as_ptr() as *const _ }
                };
                if include_field_name {
                    return quote! {
                        #array_name: #ptr,
                        #length_name: #array_name.len() as _
                    };
                } else {
                    return quote! {
                        #ptr,
                        #array_name.len() as _
                    };
                }
            } else {
                return quote! {};
            }
        }
        if let ArgProcessing::ByteArrayWithLength(handler_client) = &self.original.processing {
            if !self.original.is_byte_array() {
                let array = handler_client.get(0).unwrap();
                let array_name = array.as_ident();
                let length_name = handler_client.get(1).unwrap().as_ident();
                // C may write through a `*mut u8`: its pointer must come from the `&mut` slice
                let pointer = if array.is_mut_byte_array() {
                    quote! { #array_name.as_mut_ptr() }
                } else {
                    quote! { #array_name.as_ptr() as *mut _ }
                };
                if include_field_name {
                    return quote! {
                        #array_name: #pointer,
                        #length_name: #array_name.len() as _
                    };
                } else {
                    return quote! {
                        #pointer,
                        #array_name.len() as _
                    };
                }
            } else {
                return quote! {};
            }
        }

        if include_field_name {
            let arg_name = self.original.as_ident();
            return if self.original.is_c_string() {
                quote! {
                    #arg_name: #result.as_ptr()
                }
            } else {
                if self.original.is_single_mut_pointer() && self.original.is_primitive() {
                    return quote! {
                        #arg_name: #result as *mut _
                    };
                }

                quote! { #arg_name: #result.into() }
            };
        }

        if self.original.is_single_mut_pointer() && self.original.is_primitive() {
            return quote! {
                #result as *mut _
            };
        }

        if self.original.is_c_string() {
            quote! {
                #result.as_ptr()
            }
        } else {
            quote! { #result.into() }
        }
    }
}

#[derive(Debug, Clone, Default, Eq, PartialEq)]
pub struct CWrapper {
    /// Alias, enum and aggregate definitions shared by the parsed bindings.
    pub native_types: std::sync::Arc<crate::NativeTypeMetadata>,
    /// Unsafe C callback aliases, including aliases without a clientd argument.
    pub unsafe_callback_aliases: std::sync::Arc<BTreeSet<String>>,
    pub class_name: String,
    pub type_name: String,
    /// Canonical bindgen struct, used to share one policy across C typedef aliases.
    pub native_type: String,
    pub without_name: String,
    pub fields: Vec<Arg>,
    pub methods: Vec<Method>,
    pub docs: BTreeSet<String>,
    /// Rust method names replaced by handwritten code or explicit override metadata.
    pub skipped_methods: BTreeSet<String>,
    /// C functions that a hand-written method with another name replaces
    pub replaced_functions: BTreeSet<String>,
    /// Those of its functions that Aeron keeps to itself (see `internals.rs`)
    pub internal_functions: BTreeSet<String>,
    /// The media driver runs it (see `mark_driver_internals`)
    pub driver_internal: bool,
    /// The C struct is forward-declared only (bindgen's `_unused: [u8; 0]`), directly or via a
    /// typedef. bindgen derives no `Copy`/`Clone` for it, and copying one by value copies nothing
    pub opaque: bool,
}

/// The C functions that methods in hand-written code replace. The method names each of them in
/// `#[doc(alias = "aeron_...")]`, so a search of the docs for the C name finds it too
pub fn parse_replaced_functions(src: &str) -> BTreeSet<String> {
    let file = syn::parse_file(src).expect("the hand-written code parses");
    let methods = file.items.iter().filter_map(|item| match item {
        Item::Impl(item) => Some(&item.items),
        _ => None,
    });
    let attributes = methods.flatten().filter_map(|item| match item {
        ImplItem::Fn(method) => Some(&method.attrs),
        _ => None,
    });
    attributes
        .flatten()
        .filter(|attribute| attribute.path().is_ident("doc"))
        .filter_map(|attribute| attribute.parse_args::<syn::MetaNameValue>().ok())
        .filter(|argument| argument.path.is_ident("alias"))
        .filter_map(|argument| match argument.value {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(name),
                ..
            }) => Some(name.value()),
            _ => None,
        })
        .collect()
}

/// Parse `aeron_custom.rs` source and return a map of `ClassName -> {method_names}`
/// for every `impl ClassName { fn method_name ... }` block found.
/// This lets the generator skip auto-generating methods that have hand-written overrides.
pub fn parse_custom_methods(src: &str) -> HashMap<String, BTreeSet<String>> {
    let mut result: HashMap<String, BTreeSet<String>> = HashMap::new();
    let file = syn::parse_file(src).unwrap_or_else(|e| {
        panic!(
            "ergo-aeron codegen: failed to parse aeron_custom.rs while extracting custom method \
             names (this would silently empty the generator skip-list and emit duplicate \
             methods): {e}"
        )
    });
    for item in &file.items {
        if let Item::Impl(impl_block) = item {
            // Only plain `impl TypeName { ... }`, no trait impls
            if impl_block.trait_.is_some() {
                continue;
            }
            let syn::Type::Path(path) = impl_block.self_ty.as_ref() else {
                continue;
            };
            let type_name = path.path.segments.last().unwrap().ident.to_string();
            let entry = result.entry(type_name).or_default();
            for impl_item in &impl_block.items {
                if let ImplItem::Fn(method) = impl_item {
                    entry.insert(method.sig.ident.to_string());
                }
            }
        }
    }
    result
}

impl CWrapper {
    /// Unknown value types can hide pointers in unions, aliases or arrays.
    /// Only recognise scalar types and aggregates that we can inspect.
    fn type_borrows_native_storage(&self, ty: &Type, wrappers: &BTreeMap<String, CWrapper>) -> bool {
        match ty {
            Type::Array(array) => self.type_borrows_native_storage(&array.elem, wrappers),
            Type::Path(path) => {
                let name = path.to_token_stream().to_string();
                if self.native_types.contains(&name) {
                    return self.native_types.facts(ty).borrows_storage;
                }
                if let Some(nested) = wrappers.get(&name) {
                    return nested.borrows_native_storage(wrappers);
                }
                self.native_types.facts(ty).borrows_storage
            }
            _ => self.native_types.facts(ty).borrows_storage,
        }
    }

    fn field_borrows_native_storage(&self, field: &Arg, wrappers: &BTreeMap<String, CWrapper>) -> bool {
        self.type_borrows_native_storage(&field.as_type(), wrappers)
    }

    // C structs cannot contain themselves by value, so embedded value types
    // form an acyclic graph. Pointers stop the traversal here.
    pub(crate) fn borrows_native_storage(&self, wrappers: &BTreeMap<String, CWrapper>) -> bool {
        self.fields
            .iter()
            .any(|field| self.field_borrows_native_storage(field, wrappers))
    }

    /// No callable operation consumes this record or its fields as native inputs.
    /// An output method writes the record without following its previous pointers.
    fn is_read_only_record(&self, wrappers: &BTreeMap<String, CWrapper>) -> bool {
        // Include this wrapper itself. Static helpers associated by name do
        // not consume a record unless it actually occurs in their arguments.
        !wrappers.values().any(|other| {
            !other.driver_internal
                && (other.fields.iter().any(|field| field.base_type() == self.type_name)
                    || other.methods.iter().any(|method| {
                        method.arguments.iter().enumerate().any(|(index, arg)| {
                            arg.base_type() == self.type_name && !(index == 1 && method.fills_record())
                        })
                    }))
        })
    }

    /// An empty output record can also hold arbitrary raw addresses if its getters
    /// only copy them and every native input use already requires unsafe.
    fn has_output_only_addresses(&self, wrappers: &BTreeMap<String, CWrapper>) -> bool {
        if !self.fields.iter().any(Arg::is_c_void)
            || self.has_invalid_zero()
            || self.zeroed_requires_initialisation(wrappers)
            || self.fields.iter().any(|field| {
                self.field_borrows_native_storage(field, wrappers)
                    && !(field.processing == ArgProcessing::Default && field.is_c_void())
            })
        {
            return false;
        }

        let mut filled = false;
        for owner in wrappers.values() {
            for method in &owner.methods {
                for arg in &method.arguments {
                    if arg.base_type() != self.type_name {
                        continue;
                    }
                    if method.has(FnFact::SetsAddresses) && family::is_mapping(&self.type_name) {
                        filled = true;
                    } else if !method.is_raw_lifecycle() && method.trusts().is_none() {
                        return false;
                    }
                }
            }
        }
        filled
    }

    /// A record of scalar addresses can be copied without vouching for their targets.
    /// An uncalled function address also needs no owner. Paired slices, text,
    /// nested records and callback state require live storage.
    fn requires_live_targets(&self, wrappers: &BTreeMap<String, CWrapper>) -> bool {
        self.borrows_native_storage(wrappers)
            && !self.has_output_only_addresses(wrappers)
            && (self.fields.iter().any(|field| {
                self.field_borrows_native_storage(field, wrappers)
                    && !(field.processing == ArgProcessing::Default
                        && (self.unsafe_callback_aliases.contains(&field.c_type)
                            || field.is_single_mut_pointer() && (field.is_primitive() || field.is_byte_array())))
            }) || !self.is_read_only_record(wrappers))
    }

    /// Field constructors and inline imports both copy native pointers without
    /// acquiring their targets.
    fn pointer_contract(&self, wrappers: &BTreeMap<String, CWrapper>) -> &'static str {
        if self.has(TypeFact::OutputSlot) {
            "Use only the header and payload of the same live, unfinished claim because finishing writes directly to the frame. Prefer `try_claim`."
        } else if self.is_native_object() {
            "Supply fully initialised state, keep its dependencies alive and exclude concurrent writes because the copy shares native pointers with the original. Use the owning constructor for independent state."
        } else if self
            .fields
            .iter()
            .any(|field| self.unsafe_callback_aliases.contains(&field.c_type) || field.c_type.contains("unsafe extern"))
            && !self.is_read_only_record(wrappers)
        {
            "Keep callbacks, their matching state and all pointed-to storage valid through cleanup because C can call them after construction. Prefer a typed handler or strategy setter."
        } else if self
            .fields
            .iter()
            .any(|field| matches!(field.processing, ArgProcessing::ByteArrayWithLength(_)))
        {
            "Keep the full buffer live and exclusively accessible during writes because the stored pointer can outlive the original slice."
        } else if self.fields.iter().any(|field| field.is_c_string_any()) {
            "Keep all targets live and text unchanged through its declared length or NUL terminator because getters read the original bytes. Copy the text into Rust strings to retain it."
        } else {
            "Keep every pointer target live, aligned and valid for its full declared length through cleanup because the struct stores addresses without retaining their owners."
        }
    }

    /// Zero must be a valid Rust value and need no native initialization.
    /// Method-free text records also accept null pointers as empty strings.
    pub(crate) fn zeroed_is_valid(&self, wrappers: &BTreeMap<String, CWrapper>) -> bool {
        (!self.opaque || self.methods.is_empty())
            && self
                .fields
                .iter()
                .all(|field| self.native_types.facts(&field.as_type()).zero_valid == Some(true))
            && (self.methods.is_empty() || !self.borrows_native_storage(wrappers))
            && self
                .fields
                .iter()
                .all(|field| field.is_c_string_any() || !self.field_borrows_native_storage(field, wrappers))
    }

    /// How a field constructor keeps one pointer field's target alive: the statements before the
    /// struct is built and after the resource exists. Text is copied into a `CString` the
    /// resource owns, checked against a length field beside it. A handle is kept open as a
    /// dependency, unless the struct has a count field, which would make the pointer the
    /// start of an array. `None` for anything else, such as a caller's buffer or a raw pointer
    fn kept_field(&self, field: &Arg, wrappers: &BTreeMap<String, CWrapper>) -> Option<(TokenStream, TokenStream)> {
        if field.processing != ArgProcessing::Default {
            return None;
        }
        // A callback address read back as a function pointer needs no keepalive.
        // This excludes suppliers and listeners that C actually invokes.
        if self.unsafe_callback_aliases.contains(&field.c_type) && self.is_read_only_record(wrappers) {
            return Some((quote! {}, quote! {}));
        }
        let name = field.as_ident();
        // A `char *` field stays a raw pointer argument, so only `const char *` text is copied
        if field.is_c_string() {
            let keep = format_ident!("__keep_{}", field.name);
            let length = match crate::string_views::field(self, &field.name) {
                crate::string_views::StringView::BorrowedWithLength(length) => Some(length.to_string()),
                _ => ["_length", "_len"]
                    .iter()
                    .map(|suffix| format!("{}{suffix}", field.name))
                    .find(|length| self.fields.iter().any(|f| &f.name == length && f.is_primitive())),
            };
            let length_check = length.map(|length| {
                let length = format_ident!("{}", length);
                let message = format!("{length} is longer than {}", field.name);
                quote! {
                    if #length as usize > #name.to_bytes().len() {
                        return Err(AeronCError::with_message(-1, #message));
                    }
                }
            });
            return Some((
                quote! {
                    #length_check
                    let #keep = std::ffi::CString::from(#name);
                    let #name: &std::ffi::CStr = &#keep;
                },
                quote! {
                    if let Some(__inner) = result.inner.as_owned() {
                        __inner.add_dependency(#keep);
                    }
                },
            ));
        }
        let counted = self.fields.iter().any(|f| {
            f.is_primitive()
                && (["length", "capacity", "size"].contains(&f.name.as_str())
                    || f.name.starts_with("num_")
                    || f.name.ends_with("_count"))
        });
        if field.is_any_pointer()
            && !field.is_double_mut_pointer()
            && wrappers.contains_key(field.base_type())
            && !counted
        {
            // A field may be called `result`, the name of the built value
            let handle = format_ident!("__handle_{}", field.name);
            return Some((
                quote! { let #handle = #name; },
                quote! { result.inner.add_handle_dependency(#handle); },
            ));
        }
        None
    }

    /// Plain data with no native methods whose every field is valid as zero: its pointer fields
    /// start null, which its getters read as empty or refuse, so zeroed storage is safe
    pub(crate) fn zeroed_is_plain_data(&self) -> bool {
        self.methods.is_empty()
            && self
                .fields
                .iter()
                .all(|field| self.native_types.facts(&field.as_type()).zero_valid == Some(true))
    }

    /// A value that a handle lent to the conductor thread can fill through one of its safe
    /// methods, such as an image's constants
    fn filled_by_lent_handle(&self, wrappers: &BTreeMap<String, CWrapper>, handlers: &[CHandler]) -> bool {
        wrappers
            .values()
            .filter(|wrapper| lent_to_conductor_callbacks(wrapper, handlers))
            .flat_map(|wrapper| &wrapper.methods)
            .filter(|method| method.has(FnFact::ConductorSafe))
            .any(|method| {
                method
                    .arguments
                    .iter()
                    .skip(1)
                    .any(|arg| arg.is_single_mut_pointer() && arg.base_type() == self.type_name)
            })
    }

    /// A live object that C allocates and closes, such as the client, the driver or a context,
    /// rather than a value
    pub(crate) fn is_native_object(&self) -> bool {
        self.native_constructors().next().is_some()
    }

    fn native_constructors(&self) -> impl Iterator<Item = &Method> {
        self.methods.iter().filter(|method| {
            method.arguments.iter().any(Arg::is_double_mut_pointer) && self.find_close_method(method).is_some()
        })
    }

    /// Whether a member of a client or driver context sets or reads an idle strategy. None gets a
    /// wrapper, whatever its role: a running thread keeps a pointer to its strategy, which C frees
    /// when a setter replaces it, and C's name for a strategy can be wrong. The hand-written API takes
    /// `NativeIdleStrategy` when it creates the context, and reads it back
    fn is_idle_strategy_api(&self, member: &str) -> bool {
        family::is_context(&self.type_name) && self.has(TypeFact::RunsThreads) && member.contains("idle_strategy")
    }

    fn has_invalid_zero(&self) -> bool {
        self.fields
            .iter()
            .any(|field| self.native_types.facts(&field.as_type()).zero_valid == Some(false))
    }

    fn get_close_method(&self) -> Option<&Method> {
        self.methods
            .iter()
            .filter(|m| m.struct_method_name == "close")
            .exactly_one()
            .ok()
    }

    /// Generate logging expressions for method arguments
    fn generate_arg_logging(arguments: &[Arg], arg_names: &[TokenStream]) -> TokenStream {
        let mut arg_names_idx = 0;
        let mut arg_names_for_logging = vec![];

        for (arg_idx, arg) in arguments.iter().enumerate() {
            if arg_names_idx >= arg_names.len() {
                break;
            }

            let arg_name_str = &arg.name;
            let arg_type = arg.as_type();
            let arg_ident = arg.as_ident();

            // Determine how to log this argument
            match &arg.processing {
                ArgProcessing::Handler(_) if !arg.is_mut_pointer() => {
                    // Show the type for handlers.
                    arg_names_for_logging.push(quote! {
                        concat!(#arg_name_str, ": ", stringify!(#arg_type)).to_string()
                    });
                    arg_names_idx += 2; // Skip BOTH expanded values (callback + clientd)
                }
                ArgProcessing::StringWithLength(_args) => {
                    // Check if this is the length argument (second in pair) - skip it
                    if arg_idx > 0 && arguments[arg_idx - 1].processing == arg.processing {
                        continue;
                    }
                    // This is the string argument - show the actual string value
                    arg_names_for_logging.push(quote! {
                        format!("{} = {:?}", #arg_name_str, #arg_ident)
                    });
                    arg_names_idx += 2;
                }
                ArgProcessing::ByteArrayWithLength(_args) => {
                    // Check if this is the length argument (second in pair) - skip it
                    if arg_idx > 0 && arguments[arg_idx - 1].processing == arg.processing {
                        continue;
                    }
                    // This is the byte array argument - show name, type, and length
                    arg_names_for_logging.push(quote! {
                        format!("{}: {} (len={})", #arg_name_str, stringify!(#arg_type), #arg_ident.len())
                    });
                    arg_names_idx += 2;
                }
                _ => {
                    // For primitive types, show value. For pointers and structs, show name:type
                    if arg.is_primitive() && !arg.is_any_pointer() {
                        arg_names_for_logging.push(quote! {
                            format!("{} = {:?}", #arg_name_str, #arg_ident)
                        });
                    } else {
                        arg_names_for_logging.push(quote! {
                            concat!(#arg_name_str, ": ", stringify!(#arg_type)).to_string()
                        });
                    }
                    arg_names_idx += 1;
                }
            }
        }

        // For logging - need explicit type when array is empty
        if arg_names_for_logging.is_empty() {
            quote! { [""; 0].join(", ") }
        } else {
            quote! { [#(#arg_names_for_logging),*].join(", ") }
        }
    }

    /// Names and native types alone form a constant message. Let rustc spell the
    /// types with the same `stringify!` as the dynamic form.
    fn call_log(method: &Method, calls: &[TokenStream], ffi: &Ident) -> TokenStream {
        let args = &method.arguments[..method.arguments.len().min(calls.len())];
        if !method.is_hot_call()
            && args
                .iter()
                .all(|arg| arg.processing == ArgProcessing::Default && (!arg.is_primitive() || arg.is_any_pointer()))
        {
            let mut prefix = format!("{ffi}(");
            let mut parts = Vec::new();
            for arg in args {
                let label = format!("{prefix}{}: ", arg.name);
                let ty = arg.as_type();
                parts.push(quote! { #label, stringify!(#ty) });
                prefix = ", ".to_owned();
            }
            if parts.is_empty() {
                let message = format!("{ffi}()");
                quote! { log::info!(#message); }
            } else {
                quote! { log::info!(concat!(#(#parts),*, ")")); }
            }
        } else {
            let args = Self::generate_arg_logging(&method.arguments, calls);
            quote! { log::info!("{}({})", stringify!(#ffi), #args); }
        }
    }

    /// The error of its methods. That of an Archive request has the Archive's own code to match on
    fn error_type(&self) -> Ident {
        if self.has(TypeFact::ArchiveRequests) {
            format_ident!("AeronArchiveError")
        } else {
            format_ident!("AeronCError")
        }
    }

    /// Turns C's status, `result`, into `__outcome`, the `Result` that the wrapper returns
    fn status_outcome(&self, method: &Method) -> TokenStream {
        let error_type = self.error_type();
        let failure = method.failure();
        let error = match failure {
            _ if method.has(FnFact::SetsAnswerNumber) => quote! { self.answer_error(result as i32) },
            Failure::SetsError if self.has(TypeFact::ArchiveRequests) => {
                quote! { #error_type::from_code(result as i32) }
            }
            Failure::SetsError if method.return_type.is_c_raw_int() && !method.is_hot_call() => {
                return quote! { let __outcome = #error_type::check_status(result); };
            }
            Failure::SetsError => quote! { #error_type::from_status(result as i32) },
            Failure::Silent if method.arguments.iter().any(|argument| argument.name == "counter_id") => {
                quote! { counter_id_out_of_range(counter_id) }
            }
            Failure::Silent => quote! { #error_type::with_message(-1, "Aeron cannot parse this text") },
            Failure::Never => quote! { #error_type::from_code(result as i32) },
        };
        // Without it, LLVM takes a loop that leaves on an error for a short one, and
        // cross-language LTO does not inline the poll into it.
        let unlikely = (failure == Failure::Never).then(|| quote! { std::hint::cold_path(); });
        let success = if method.counts_other_work() {
            quote! { WorkCount::new(result) }
        } else {
            quote! { result }
        };
        quote! {
            let __outcome = if result < 0 {
                #unlikely
                Err(#error)
            } else {
                Ok(#success)
            };
        }
    }

    /// Generate methods for the struct
    fn generate_methods(
        &self,
        wrappers: &BTreeMap<String, CWrapper>,
        closure_handlers: &Vec<CHandler>,
        ref_getters: &mut Vec<TokenStream>,
    ) -> Vec<GeneratedMethod> {
        let lent_to_conductor = lent_to_conductor_callbacks(self, closure_handlers);
        let error_type = self.error_type();
        self.methods
            .iter()
            .filter(|m| !m.arguments.iter().any(|arg| arg.is_double_mut_pointer()))
            .filter(|m| !self.skipped_methods.contains(&m.struct_method_name))
            .filter(|m| !self.replaced_functions.contains(&m.fn_name))
            .filter(|m| !self.is_idle_strategy_api(&m.struct_method_name))
            .filter(|m| !crate::convenience::replaces_method(self, m))
            .filter(|m| m.struct_method_name != "close")
            // These change C's cleanup owner. Returning a borrowed wrapper cannot
            // represent that transfer; expose it only through an audited custom API.
            .filter(|m| !m.fn_name.contains("_get_and_own_"))
            .map(|method| {

                let return_type_helper = ReturnType::new(&method.return_type, wrappers);
                let contract = method.native_return();
                let status = contract == NativeReturn::Status;
                let mut return_type = if status && method.return_type.is_c_raw_int() {
                    quote! { Result<i32, #error_type> }
                } else {
                    return_type_helper.get_new_return_type(false)
                };
                let returns_text = return_type.to_string() == "& str";
                let string_view = crate::string_views::method(method);
                // Copy mutable text before a setter, poll or close can replace it.
                let owned_text = returns_text && string_view == crate::string_views::StringView::Unchecked;
                let named_copy = owned_text && crate::string_views::has_owned_method(&self.type_name, method);
                if returns_text && string_view == crate::string_views::StringView::Static {
                    return_type = quote! { &'static str };
                }
                let ffi_call = Ident::new(&method.fn_name, proc_macro2::Span::call_site());

                // One classification pass: every argument becomes a ClassifiedArg carrying its
                // signature/call/generic/registration/_once fragments (see arg_classifier.rs). All
                // emitters below consume the plan, so there are no parallel loops to keep in sync.
                let classified = crate::arg_classifier::classify_method_args(method, &self.type_name, wrappers, closure_handlers);
                let exclusive_poll = classified.exclusive_poll(method);
                let fn_name = match &*method.struct_method_name {
                    // The form that returns the record has this name
                    name if method.fills_record() && name.starts_with("get_") => format_ident!("{name}_into"),
                    "copy" if method.fn_name.ends_with("_copy") => format_ident!("copy_from"),
                    name => format_ident!("{name}"),
                };
                // Text looked up by a key is null when there is no such key
                let keyed_text = owned_text && method.arguments.iter().any(|arg| arg.name == "key" && arg.is_c_string());
                let uses_self = classified.uses_self;
                let owned_retained_handler = classified.owned_retained.clone();

                let mut generic_types: Vec<TokenStream> = classified.generics();
                let mut fn_arguments: Vec<TokenStream> = classified.signatures();

                if let crate::string_views::StringView::Argument(name) = string_view {
                    generic_types.insert(0, quote! { 'text });
                    return_type = quote! { &'text str };
                    let argument = fn_arguments.iter_mut().find(|argument| {
                        matches!(syn::parse2::<syn::FnArg>((*argument).clone()),
                            Ok(syn::FnArg::Typed(arg)) if matches!(&*arg.pat,
                                syn::Pat::Ident(ident) if ident.ident == name))
                    }).expect("borrowed text requires its source argument");
                    let syn::FnArg::Typed(mut parsed) = syn::parse2(argument.clone()).unwrap() else { unreachable!() };
                    let Type::Reference(reference) = &mut *parsed.ty else {
                        panic!("borrowed text requires a reference argument: {name}");
                    };
                    reference.lifetime = Some(syn::parse_quote!('text));
                    *argument = quote! { #parsed };
                }
                let where_clause = if generic_types.is_empty() {
                    quote! {}
                } else {
                    quote! { <#(#generic_types),*> }
                };

                let mut arg_names: Vec<TokenStream> = classified.calls();
                let retained_handler_registrations: Vec<TokenStream> = classified.registrations();
                let preludes: Vec<TokenStream> = classified.preludes();
                let resumes: Vec<TokenStream> = classified.resumes();

                let mut converter = return_type_helper.handle_c_to_rs_return(quote! { result }, false);
                // Snapshot before dependency drops or logging hooks can call C and
                // replace this thread's diagnostic.
                let capture = match contract {
                    NativeReturn::Data if method.fn_name.ends_with("_channel_status") => {
                        return_type = quote! { ChannelStatus };
                        converter = quote! { ChannelStatus::from_code(result) };
                        quote! {}
                    }
                    NativeReturn::Data => quote! {},
                    NativeReturn::NullableId => {
                        // The Archive also returns this counter sentinel for a missing 64-bit recording ID.
                        let none = if method.return_type.c_type == "i64" {
                            quote! { i64::from(AERON_NULL_COUNTER_ID) }
                        } else {
                            quote! { AERON_NULL_COUNTER_ID }
                        };
                        converter = quote! { (result != #none).then_some(result) };
                        return_type = quote! { Option<#return_type> };
                        quote! {}
                    }
                    NativeReturn::PublicationPosition => {
                        return_type = quote! { Result<i64, AeronOfferError> };
                        converter = quote! { __outcome };
                        // A message given as an array of buffers and their count
                        if let [_, vectors, count, ..] = &method.arguments[..]
                            && crate::arg_classifier::starts_struct_array(method, vectors, wrappers)
                        {
                            let [vectors, count] = [vectors.as_ident(), count.as_ident()];
                            quote! {
                                // The caller keeps that many entries readable for this call
                                let __outcome = self.sent(
                                    result,
                                    move || std::slice::from_raw_parts(#vectors.get_inner(), #count)
                                        .iter()
                                        .map(|part| part.iov_len)
                                        .sum(),
                                    |constants| constants.max_message_length,
                                );
                            }
                        } else {
                            quote! { let __outcome = AeronOfferError::from_native_position(result); }
                        }
                    }
                    NativeReturn::Status => {
                        converter = quote! { __outcome };
                        if method.counts_other_work() {
                            return_type = quote! { Result<WorkCount, #error_type> };
                        } else if !method.return_type.is_c_raw_int() {
                            return_type = quote! { Result<#return_type, #error_type> };
                        }
                        self.status_outcome(method)
                    }
                };
                if owned_text {
                    return_type = quote! { String };
                    converter = ReturnType::new(&method.return_type, wrappers)
                        .with_owned_strings()
                        .handle_c_to_rs_return(quote! { result }, false);
                }
                if keyed_text {
                    return_type = quote! { Option<String> };
                    converter = quote! { if result.is_null() { None } else { Some(#converter) } };
                }
                let argument_check = argument_check(method);
                // The prefix-length check and the argument checks return an error, so the plain
                // C value is wrapped
                if method.arguments.iter().any(|a| crate::arg_classifier::prefix_limit(&method.fn_name, &a.name).is_some())
                    || (argument_check.is_some() && !return_type.to_string().starts_with("Result <"))
                {
                    return_type = quote! { Result<#return_type, #error_type> };
                    converter = quote! { Ok(#converter) };
                }

                // Heap-allocate the owned callback and capture its raw clientd before the
                // FFI call, so the Handler itself stays available for registration/return.
                let handler_prelude = if let Some(arg) = &owned_retained_handler {
                    let name = arg.as_ident();
                    let raw_name = format_ident!("{}_raw", arg.name);
                    quote! {
                        let #name = #name.map(SharedHandler::new_shared);
                        let #raw_name = #name
                            .as_ref()
                            .map(|m| m.as_raw())
                            .unwrap_or_else(|| std::ptr::null_mut());
                    }
                } else {
                    quote! {}
                };

                if let Some(arg) = &owned_retained_handler {
                    let name = arg.as_ident();
                    let new_type = parse_str::<Type>(&format!(
                        "{}HandlerImpl",
                        snake_to_pascal_case(&arg.c_type)
                    ))
                    .expect("Invalid class name in wrapper");
                    return_type = quote! { Result<Option<SharedHandler<#new_type>>, #error_type> };
                    converter = quote! {
                        __outcome.map(|_| #name)
                    };
                }

                // A C object reached through `self` belongs to `self`'s owner, so the lifetime stops
                // it outliving that owner without a reference count on the hot path
                let borrowed_child = if uses_self && owned_retained_handler.is_none() {
                    return_type_helper.pointee_wrapper().map(|w| format_ident!("{}", w.class_name))
                } else {
                    None
                };
                let nullable_child = type_has(method.return_type.base_type(), TypeFact::FreedByC)
                    || method.has(FnFact::NullResult);
                if let Some(child) = &borrowed_child {
                    if nullable_child {
                        return_type = quote! { Option<Ref<'_, #child>> };
                        converter = quote! { if result.is_null() { None } else { Some(Ref::new(#converter)) } };
                    } else {
                        return_type = quote! { Ref<'_, #child> };
                        converter = quote! { Ref::new(#converter) };
                    }
                }

                let mut method_docs: Vec<TokenStream> = get_docs(
                    &method.docs,
                    wrappers,
                    Some(&fn_arguments),
                    ["Result <", "Option <"].iter().any(|checked| return_type.to_string().starts_with(checked)),
                );
                if self.waits_for_archive(method) {
                    // After what the call does, and before its parameters
                    let description = method_docs
                        .iter()
                        .take_while(|doc| !["# Return", "# Parameters"].iter().any(|part| doc.to_string().contains(part)))
                        .count();
                    method_docs.insert(description, quote! { #[doc = ""] #[doc = #ARCHIVE_REQUEST] #[doc = ""] });
                }
                let unsafety = MethodUnsafety::new(&self.type_name, method, wrappers, &fn_arguments, &self.unsafe_callback_aliases);
                let method_unsafety = if unsafety.any() { quote! { unsafe } } else { quote! {} };
                if owned_text {
                    method_docs.push(quote! { #[doc = "Copies native text into a String. Nonempty text allocates."] });
                }
                method_docs.extend(undocumented(method));

                if owned_retained_handler.is_some() {
                    method_docs.push(quote! { #[doc = ""] });
                    if handle_is_archive_context(&self.type_name) {
                        method_docs.push(quote! { #[doc = "Replaces this context's handler after a successful registration. Existing connections keep the handler they copied when connecting. Do not call this from the handler it replaces, because that frees the running handler."] });
                    } else {
                        method_docs.push(quote! { #[doc = "This handle keeps the callback alive until C cleanup finishes. Borrowed handles cannot, so they do not have this method."] });
                    }
                    method_docs.push(quote! { #[doc = "Dropping the handler does not unregister the callback."] });
                    method_docs.push(quote! { #[doc = "Returns the [`SharedHandler`] so you can access its state. You can pass a closure with a matching signature."] });
                }
                let safety_docs = unsafety.docs(method);

                if let Some(child) = &borrowed_child
                    && fn_arguments.is_empty()
                    && generic_types.is_empty()
                {
                    let panics = !Self::track_caller_if_panics(&[&converter]).is_empty();
                    let getter = Self::ref_getter(&fn_name, child, &method_docs, nullable_child, panics);
                    ref_getters.push(self.gate_method(method, getter));
                }

                let call_log = Self::call_log(method, &arg_names, &ffi_call);

                let possible_self = if uses_self {
                    quote! { &self, }
                } else {
                    quote! {}
                };



                let register_handlers = if uses_self && !retained_handler_registrations.is_empty() {
                    quote! { #(#retained_handler_registrations)* }
                } else {
                    quote! {}
                };

                let mut additional_methods = vec![];
                if named_copy && uses_self && !unsafety.any() {
                    additional_methods.push(crate::string_views::getter_variants(
                        self,
                        &fn_name,
                        &fn_arguments,
                        if keyed_text {
                            quote! { native_text::native_text_if_any(#ffi_call(#(#arg_names),*)) }
                        } else {
                            quote! { native_text_from_ptr(#ffi_call(#(#arg_names),*)) }
                        },
                        false,
                    ));
                }
                let fn_name = if named_copy { format_ident!("{}_owned", fn_name) } else { fn_name };
                let closure_argument_check = closure_argument_check(method);
                if let Some(direct) = &exclusive_poll {
                    let name = format_ident!("{}", method.struct_method_name);
                    let generics = direct.generics();
                    let arguments = direct.signatures();
                    let calls = direct.calls();
                    let preludes = direct.preludes();
                    let resumes = direct.resumes();
                    let direct_log_expr = Self::generate_arg_logging(&method.arguments, &calls);
                    additional_methods.push(quote! {
                        #[inline]
                        #(#method_docs)*
                        ///
                        /// Borrows the callback exclusively until this call returns.
                        /// This method uses no callback allocation, reference count,
                        /// runtime borrow check or mutex. The callback can borrow local state.
                        #safety_docs
                        pub #method_unsafety fn #name<#(#generics),*>(#possible_self #(#arguments),*) -> #return_type {
                            #closure_argument_check
                            #(#preludes)*
                            #[cfg(feature = "log-c-bindings")]
                            log::info!("{}({})", stringify!(#ffi_call), #direct_log_expr);
                            // SAFETY: the callback is exclusively borrowed and remains
                            // alive until this synchronous native call returns.
                            let result = unsafe { #ffi_call(#(#calls),*) };
                            #(#resumes)*
                            #capture
                            #[cfg(feature = "log-c-bindings")]
                            log::info!("  -> {:?}", result);
                            unsafe { #converter }
                        }
                    });
                }
                let finish_async_poll = handle_is_consumed_by_poll(&self.type_name) && method.fn_name.ends_with("_poll");
                let mark_poll_complete = if finish_async_poll {
                    quote! { if result != 0 { if let Some(owner) = self.inner.as_owned() { owner.mark_resource_released(); } } }
                } else { quote! {} };
                self.add_mut_string_methods_if_applicable(method, &fn_name, uses_self, &unsafety, &method_docs, &mut additional_methods);

                // getter methods
                self.add_getter_instead_of_mut_arg_if_applicable(wrappers, method, &where_clause, &possible_self, &method_docs, &mut additional_methods);
                self.add_constants_forwarders(wrappers, method, &mut additional_methods);

                let mut_primitivies = method.arguments.iter()
                    .filter(|a| a.is_mut_pointer() && a.is_primitive())
                    .collect_vec();
                let single_mut_field = status && method.return_type.is_c_raw_int() && mut_primitivies.len() == 1;

                // Stack-closure variant, emitted straight from the plan (sync-only: a stack
                // closure handed to a retained callback would dangle). It is `<name>_fn`, or
                // for a poll the name from `closure_poll_name`. Skipped when aeron_custom.rs
                // hand-writes a method of that name, so custom code can override it.
                let poll_name = closure_poll_name(method);
                let skipped_name = poll_name
                    .clone()
                    .unwrap_or_else(|| format!("{}_fn", method.struct_method_name));
                if classified.once_capable && !self.skipped_methods.contains(&skipped_name) {
                    let once_fn_name = match &poll_name {
                        Some(name) => format_ident!("{}", name),
                        None => format_ident!("{}_fn", fn_name),
                    };
                    let once_generics = classified.once_generics();
                    let once_where = if once_generics.is_empty() {
                        quote! {}
                    } else {
                        quote! { <#(#once_generics),*> }
                    };
                    let mut once_args = classified.once_signatures();
                    let mut once_calls = classified.once_calls();
                    let once_preludes = classified.once_preludes();
                    // The closure form returns an output as the other form does
                    let (once_docs, once_return_type, once_output, once_result) = if single_mut_field {
                        let rt: Type = parse_str(mut_primitivies[0].c_type.trim_start_matches("* mut").trim()).unwrap();
                        once_args.retain(|arg| !arg.to_string().contains("& mut "));
                        let output = once_calls.iter_mut().find(|call| call.to_string().ends_with("* mut _"));
                        *output.expect("the output argument") = quote! { &mut mut_result };
                        (
                            Self::output_docs(&method_docs),
                            quote! { Result<#rt, #error_type> },
                            quote! { let mut mut_result: #rt = Default::default(); },
                            quote! { __outcome.map(|_| mut_result) },
                        )
                    } else {
                        (method_docs.clone(), return_type.clone(), quote! {}, converter.clone())
                    };
                    let once_resumes = classified.once_resumes();
                    let once_log_expr = Self::generate_arg_logging(&method.arguments, &once_calls);
                    let panics_doc = if method.has(FnFact::Unwinds) {
                        quote! {
                            /// # Panics
                            ///
                            /// A panic in the closure is passed to the caller. Fragments since the poll
                            /// started (or the last `COMMIT`) are delivered again on the next poll
                        }
                    } else {
                        quote! {
                            /// # Panics
                            ///
                            /// A panic in the closure is caught so the C call can finish, then passed to
                            /// the caller once it returns
                        }
                    };
                    // Polls and sends have no `Handler` form to compare with
                    let takes_handler = exclusive_poll.is_none()
                        && fn_arguments.iter().any(|arg| arg.to_string().contains("Handler <"));
                    let handler_form_doc = takes_handler.then(|| quote! {
                        /// The [`Handler`] form locks its handler for every call of the callback.
                    });
                    additional_methods.push(quote! {
                        #[inline]
                        #(#once_docs)*
                        ///
                        /// The closure stays on your stack and is borrowed for this call only. It is
                        /// neither boxed nor kept, and it can borrow local state.
                        #handler_form_doc
                        ///
                        #panics_doc
                        #safety_docs
                        pub #method_unsafety fn #once_fn_name #once_where(#possible_self #(#once_args),*) -> #once_return_type {
                            #closure_argument_check
                            #(#once_preludes)*
                            unsafe {
                                #once_output
                                #[cfg(feature = "log-c-bindings")]
                                log::info!(
                                    "{}({})",
                                    stringify!(#ffi_call),
                                    #once_log_expr
                                );

                                let result = #ffi_call(#(#once_calls),*);
                                #(#once_resumes)*
                                #capture

                                #[cfg(feature = "log-c-bindings")]
                                log::info!("  -> {:?}", result);

                                #once_result
                            }
                        }
                    });
                }

                // Some Aeron methods return an error code and write a result through `&mut primitive`.
                // Return that primitive instead of making the caller pass it in
                let forms = if single_mut_field {
                    let mut_field = mut_primitivies.first().unwrap();
                    // keep the qualified path (`c_int` is only valid qualified), not only its last segment
                    let rt: Type = parse_str(mut_field.c_type.trim_start_matches("* mut").trim()).unwrap();
                    // A URI lookup writes a default for a missing parameter, which looks like a value.
                    // Not every lookup says so in its result, so first ask for the parameter's text
                    let text_lookup = self.methods.iter().find(|m| {
                        m.return_type.is_c_string() && matches!(&m.arguments[..], [_, key] if key.is_c_string())
                    });
                    let key = method.arguments.iter().find(|arg| arg.is_c_string());
                    let missing_key = text_lookup.zip(key).map(|(lookup, key)| {
                        let (lookup, key) = (format_ident!("{}", lookup.fn_name), key.as_ident());
                        quote! {
                            // SAFETY: the handle keeps the parameters alive.
                            if unsafe { #lookup(self.get_inner(), #key.as_ptr()) }.is_null() {
                                return Ok(None);
                            }
                        }
                    });
                    if missing_key.is_some() {
                        method_docs.push(quote! {
                            #[doc = "\nThe value of the parameter, or `None` when the URI does not have it."]
                        });
                    }
                    let (return_type, output) = if finish_async_poll {
                        (quote! { Result<Option<#rt>, #error_type> }, quote! { (result != 0).then_some(mut_result) })
                    } else if missing_key.is_some() {
                        (quote! { Result<Option<#rt>, #error_type> }, quote! { Some(mut_result) })
                    } else if let Some(none) = method.null_output() {
                        let none = format_ident!("{none}");
                        (quote! { Result<Option<#rt>, #error_type> }, quote! { (mut_result != #none).then_some(mut_result) })
                    } else if let Some(typed) = crate::arg_classifier::typed_value(
                        &method.fn_name,
                        mut_field.name.trim_end_matches("_p"),
                        &rt.to_token_stream().to_string(),
                    ) {
                        let ty = format_ident!("{}", typed.rust_type);
                        (quote! { Result<#ty, #error_type> }, quote! { #ty::from(mut_result) })
                    } else {
                        (quote! { Result<#rt, #error_type> }, quote! { mut_result })
                    };

                    let fn_arguments= fn_arguments.into_iter().filter(|arg| {!arg.to_string().contains("& mut ")})
                        .collect_vec();

                    let idx = arg_names.iter().enumerate()
                        .filter(|(_, arg)| arg.to_string().ends_with("* mut _"))
                        .map(|(i, _)| i)
                        .next().unwrap();

                    // Other calls can return success without writing, for example a missing URI
                    // timeout parameter.
                    let writes_output_on_success = method.has(FnFact::WritesOutput);
                    let output_init = if writes_output_on_success {
                        arg_names[idx] = quote! { mut_result.as_mut_ptr() };
                        quote! { let mut mut_result = std::mem::MaybeUninit::<#rt>::uninit(); }
                    } else {
                        arg_names[idx] = quote! { &mut mut_result };
                        quote! { let mut mut_result: #rt = Default::default(); }
                    };
                    let output_read = if writes_output_on_success {
                        quote! {
                            // SAFETY: the audited native function wrote the output.
                            // The error path above neither reads nor logs its value.
                            let mut_result = mut_result.assume_init();
                        }
                    } else {
                        quote! {}
                    };

                    let mut method_docs = Self::output_docs(&method_docs);

                    let fn_name = if finish_async_poll {
                        method_docs = vec![quote! {
                            /// Poll until the result is ready. `Ok(None)` means the request is still pending.
                            /// Stop polling all clones after `Ok(Some(_))` or an error. C consumes the request.
                        }];
                        format_ident!("poll")
                    } else {
                        fn_name
                    };

                    quote! {
                        #[inline]
                        #(#method_docs)*
                        #safety_docs
                        pub #method_unsafety fn #fn_name #where_clause(#possible_self #(#fn_arguments),*) -> #return_type {
                            #argument_check
                            #missing_key
                            #(#preludes)*
                            unsafe {
                                #output_init

                                #[cfg(feature = "log-c-bindings")]
                                #call_log

                                let result = #ffi_call(#(#arg_names),*);
                                #capture
                                #mark_poll_complete
                                #register_handlers
                                #(#resumes)*

                                __outcome?;
                                #output_read
                                #[cfg(feature = "log-c-bindings")]
                                log::info!("  -> err_code = {:?}, result = {:?}", result, mut_result);
                                Ok(#output)
                            }
                        }

                        #(#additional_methods)*
                    }
                } else if exclusive_poll.is_some() {
                    // A poll calls its callback before C returns, so the `&mut` form covers every
                    // caller. A `Handler` form would only add a borrow check or mutex per poll
                    quote! { #(#additional_methods)* }
                } else {
                    let must_use = Self::getter_must_use(&fn_name, uses_self && fn_arguments.is_empty(), &return_type);
                    let track_caller = Self::track_caller_if_panics(&[&converter]);
                    quote! {
                        #[inline]
                        #must_use
                        #track_caller
                        #(#method_docs)*
                        #safety_docs
                        pub #method_unsafety fn #fn_name #where_clause(#possible_self #(#fn_arguments),*) -> #return_type {
                            #argument_check
                            #(#preludes)*
                            #handler_prelude
                            unsafe {
                                #[cfg(feature = "log-c-bindings")]
                                #call_log

                                let result = #ffi_call(#(#arg_names),*);
                                #capture
                                #mark_poll_complete
                                #register_handlers
                                #(#resumes)*

                                #[cfg(feature = "log-c-bindings")]
                                log::info!("  -> {:?}", result);

                                #converter
                            }
                        }

                        #(#additional_methods)*
                    }
                };

                let tokens = self.gate_method(method, forms);
                // Unsafe methods state their own contract; the rest must not run on the
                // conductor thread through a handle lent to a callback
                let owner_thread_only = lent_to_conductor
                    && uses_self
                    && !unsafety.any()
                    && !method.has(FnFact::ConductorSafe);
                GeneratedMethod { tokens, owner_thread_only, retains_callback: owned_retained_handler.is_some() }
            })
            .collect()
    }

    /// Puts every form of this method behind the `internals` feature if its function is one of
    /// Aeron's internals
    fn gate_method(&self, method: &Method, forms: TokenStream) -> TokenStream {
        if !self.internal_functions.contains(&method.fn_name) {
            return forms;
        }
        let methods: syn::ItemImpl = syn::parse_quote! { impl Placeholder { #forms } };
        crate::internals::gate(methods.items)
    }

    /// Whether the call waits for an answer of the Archive. A call that returns no status only reads a
    /// field, and one that does not take the client cannot ask
    fn waits_for_archive(&self, method: &Method) -> bool {
        self.has(TypeFact::ArchiveRequests)
            && method.native_return() == NativeReturn::Status
            && method
                .arguments
                .iter()
                .any(|argument| argument.base_type() == self.type_name)
            && !method.has(FnFact::SendsNothing)
    }

    /// C's docs for a call whose output argument the wrapper returns: the output moves from the
    /// parameters to the return value
    fn output_docs(method_docs: &[TokenStream]) -> Vec<TokenStream> {
        let mut first = true;
        let docs = method_docs
            .iter()
            .filter(|d| !d.to_string().contains("# Return"))
            .map(|d| {
                let mut string = d.to_string();
                string = string.replace("# Parameters", "");
                if string.contains("out param") {
                    // "- `count_p` out param set to the number" becomes "the number"
                    let output = regex::Regex::new(
                        r"- `\w+` out param(?: that)?(?: set to| indicating| indicates| for)? ?(?:true if)?",
                    )
                    .unwrap();
                    let kept = if string.contains("true if") { "true if" } else { "" };
                    let returned = output.replace(&string, format!("\\n# Return\\n{kept}"));
                    TokenStream::from_str(&returned).unwrap()
                } else {
                    if string.contains("- `") && first {
                        first = false;
                        string = string.replacen("- `", "# Parameters\n- `", 1);
                    }
                    TokenStream::from_str(&string).unwrap()
                }
            })
            .collect_vec();
        if docs.iter().any(|d| d.to_string().contains("- `")) {
            return docs;
        }
        docs.into_iter()
            .map(|s| TokenStream::from_str(s.to_string().replace("# Parameters\n", "").as_str()).unwrap())
            .collect_vec()
    }

    /// `#[must_use]` for a no-argument `get_*` or `is_*` read. `Result` is already must-use, and
    /// clippy rejects marking it twice
    fn getter_must_use(fn_name: &Ident, no_arguments: bool, return_type: &TokenStream) -> TokenStream {
        let name = fn_name.to_string();
        let return_type = return_type.to_string();
        if no_arguments
            && (name.starts_with("get_") || name.starts_with("is_"))
            && !return_type.is_empty()
            && return_type != "()"
            && !return_type.starts_with("Result <")
        {
            quote! { #[must_use] }
        } else {
            quote! {}
        }
    }

    /// `#[track_caller]` when the generated body can panic through `expect`, so the panic
    /// reports the caller's line instead of the generated file
    fn track_caller_if_panics(bodies: &[&TokenStream]) -> TokenStream {
        if bodies.iter().any(|body| body.to_string().contains(". expect (")) {
            quote! { #[track_caller] }
        } else {
            quote! {}
        }
    }

    /// Registration statements that clone each `Handler` argument into `result`'s
    /// dependencies. Used by constructors: the created C struct stores the callback and
    /// clientd pointers, so the Handler must stay alive until the C resource is closed.
    fn handler_dependency_registrations(arguments: &[Arg]) -> Vec<TokenStream> {
        arguments
            .iter()
            .filter_map(|arg| {
                if let ArgProcessing::Handler(_) = &arg.processing {
                    if !arg.is_mut_pointer() {
                        let name = arg.as_ident();
                        return Some(quote! {
                            if let Some(__handler) = #name {
                                if let Some(__inner) = result.inner.as_owned() {
                                    __inner.add_dependency(__handler.clone());
                                }
                            }
                        });
                    }
                }
                None
            })
            .collect()
    }

    /// The same getter for `impl<'a> Ref<'a, Parent>`, returning `Ref<'a, Child>`. Through `Deref`
    /// the child would borrow the `Ref` itself, so `archive.get_archive_context().get_aeron()`
    /// would be tied to a temporary and fail with E0716
    fn ref_getter(fn_name: &Ident, child: &Ident, docs: &[TokenStream], nullable: bool, panics: bool) -> TokenStream {
        let track_caller = if panics {
            quote! { #[track_caller] }
        } else {
            quote! {}
        };
        if nullable {
            return quote! {
                #[inline]
                #[must_use]
                #track_caller
                #(#docs)*
                pub fn #fn_name(&self) -> Option<Ref<'a, #child>> {
                    self.value.#fn_name().map(|view| Ref::new(view.value))
                }
            };
        }
        quote! {
            #[inline]
            #[must_use]
            #track_caller
            #(#docs)*
            pub fn #fn_name(&self) -> Ref<'a, #child> {
                // `self` is valid for `'a`, so its child is too
                Ref::new(self.value.#fn_name().value)
            }
        }
    }

    /// `publication.stream_id()` for `publication.get_constants()?.stream_id()`, one per scalar
    /// constants field. Text and pointer fields borrow the constants copy, so they are left out.
    /// A name the wrapper already has, from C or `aeron_custom.rs`, wins
    fn add_constants_forwarders(
        &self,
        wrappers: &BTreeMap<String, CWrapper>,
        method: &Method,
        additional_methods: &mut Vec<TokenStream>,
    ) {
        if method.struct_method_name != "constants" || method.arguments.len() != 2 {
            return;
        }
        let constants_arg = ReturnType::new(&method.arguments[1], wrappers);
        let Some(constants) = constants_arg.pointee_wrapper() else {
            return;
        };
        let error_type = self.error_type();
        for field in constants.fields.iter().filter(|f| {
            !f.name.starts_with('_')
                && f.is_primitive()
                && !f.is_any_pointer()
                && !self.skipped_methods.contains(&f.name)
                && !self.methods.iter().any(|m| m.struct_method_name == f.name)
                && !self.fields.iter().any(|own| own.name == f.name)
        }) {
            let name = format_ident!("{}", field.name);
            let value_type = ReturnType::new(field, wrappers).get_new_return_type(false);
            let doc = format!(
                "`get_constants()?.{}()`. Call `get_constants()` once to read several fields",
                field.name
            );
            additional_methods.push(quote! {
                #[inline]
                #[doc = #doc]
                pub fn #name(&self) -> Result<#value_type, #error_type> {
                    Ok(self.get_constants()?.#name())
                }
            });
        }
    }

    fn add_getter_instead_of_mut_arg_if_applicable(
        &self,
        wrappers: &BTreeMap<String, CWrapper>,
        method: &Method,
        where_clause: &TokenStream,
        possible_self: &TokenStream,
        method_docs: &Vec<TokenStream>,
        additional_methods: &mut Vec<TokenStream>,
    ) {
        if method.fills_record() && method.arguments.len() == 2 {
            let rt = ReturnType::new(&method.arguments[1], wrappers);
            let class = format_ident!("{}", rt.pointee_wrapper().expect("native constants output").class_name);
            let native = format_ident!("{}", rt.pointee_wrapper().unwrap().type_name);
            let borrows_parent = rt.pointee_wrapper().unwrap().borrows_native_storage(wrappers);
            let (return_type, output_storage) = if borrows_parent {
                (
                    quote! { #class<ScopedInline<'_, #native>> },
                    quote! { ScopedInline {
                        value: Inline::new(unsafe { value.assume_init() }), _owner: std::marker::PhantomData,
                    } },
                )
            } else {
                (
                    quote! { #class<Inline<#native>> },
                    quote! { Inline::new(unsafe { value.assume_init() }) },
                )
            };
            let name = &*method.struct_method_name;
            let getter_method = format_ident!("get_{}", name.strip_prefix("get_").unwrap_or(name));
            let c_fn = format_ident!("{}", method.fn_name);
            let method_docs = method_docs
                .iter()
                .cloned()
                .take_while(|t| !t.to_string().contains(" Parameter"))
                .collect_vec();
            let error_type = self.error_type();
            let failure = if method.failure() == Failure::Never {
                quote! { #error_type::from_code }
            } else {
                quote! { #error_type::from_status }
            };
            // A handle in the constants that can be null is gone once the object has closed, but C
            // clears it only some time later
            let output = rt.pointee_wrapper().unwrap();
            let closed = output
                .fields
                .iter()
                .filter(|field| field.is_any_pointer() && can_be_null(&output.type_name, &field.name))
                .map(|field| {
                    let is_closed = format_ident!("{}", method.fn_name.replace("_constants", "_is_closed"));
                    let field = field.as_ident();
                    quote! {
                        // SAFETY: the object is live, and C has filled the value.
                        unsafe {
                            if #is_closed(self.get_inner()) {
                                (*value.as_mut_ptr()).#field = std::ptr::null_mut();
                            }
                        }
                    }
                });
            additional_methods.push(quote! {
                #[inline]
                #(#method_docs)*
                pub fn #getter_method #where_clause(#possible_self) -> Result<#return_type, #error_type> {
                    let mut value = std::mem::MaybeUninit::uninit();
                    // SAFETY: Aeron's constants/values functions fill every field when they
                    // return 0 and write nothing otherwise, so no zeroing is needed
                    let code = unsafe { #c_fn(self.get_inner(), value.as_mut_ptr()) };
                    if code < 0 {
                        return Err(#failure(code));
                    }
                    #(#closed)*
                    Ok(#class::from_resource(#output_storage))
                }
            });
        }
    }

    /// The helpers inherit the base method's contract because an empty `String`
    /// passes an empty buffer.
    fn add_mut_string_methods_if_applicable(
        &self,
        method: &Method,
        fn_name: &Ident,
        uses_self: bool,
        unsafety: &MethodUnsafety,
        method_docs: &Vec<TokenStream>,
        additional_methods: &mut Vec<TokenStream>,
    ) {
        if method.arguments.len() == 3 && uses_self && !method.has(FnFact::CutsText) {
            let method_docs = method_docs.clone();
            let into_method = format_ident!("{}_into", fn_name);
            if method.arguments[1].is_mut_c_string() && method.arguments[2].is_usize() {
                let unsafe_base = unsafety.any();
                let safety_docs = unsafety.docs(method);
                let string_method = format_ident!("{}_as_string", fn_name);
                let error_type = self.error_type();
                let unsafe_fn = unsafe_base.then(|| quote! { unsafe });
                // The base's Safety text talks about its `buffer`: here that is the `String`'s capacity
                let capacity_note = if unsafe_base {
                    "NOTE: allocation friendly method: the text is truncated to the string's capacity, which never grows. The capacity (or `max_length`) is the buffer the Safety section describes, so it must not be 0."
                } else {
                    "NOTE: allocation friendly method, the string capacity must be set as it will truncate string to capacity it will never grow the string. So if you pass String::new() it will write 0 chars"
                };
                // Inside an `unsafe fn` the caller has taken on the base method's contract
                let (fill, call_into) = if unsafe_base {
                    (
                        quote! { unsafe { self.#fn_name(&mut vec[..]) } },
                        quote! { unsafe { self.#into_method(&mut result)? } },
                    )
                } else {
                    (
                        quote! { self.#fn_name(&mut vec[..]) },
                        quote! { self.#into_method(&mut result)? },
                    )
                };
                // `max_length` becomes the buffer, so the unsafe base's capacity rule applies here too
                let string_note = unsafe_base.then(|| quote! { #[doc = #capacity_note] });
                additional_methods.push(quote! {
                #[inline]
                #(#method_docs)*
                #string_note
                #safety_docs
                pub #unsafe_fn fn #string_method(
                    &self,
                    max_length: usize,
                ) -> Result<String, #error_type> {
                    let mut result = String::with_capacity(max_length);
                    #call_into;
                    Ok(result)
                }

                #[inline]
                #(#method_docs)*
                #[doc = #capacity_note]
                #safety_docs
                pub #unsafe_fn fn #into_method(
                    &self,
                    dst_truncate_to_capacity: &mut String,
                ) -> Result<i32, #error_type> {
                    let capacity = dst_truncate_to_capacity.capacity();
                    // SAFETY: the bytes are zeros (valid UTF-8) until truncated to a checked UTF-8 prefix.
                    let vec = unsafe { dst_truncate_to_capacity.as_mut_vec() };
                    // Zeroed so C never leaves uninitialised bytes behind, including when it fails without writing.
                    vec.clear();
                    vec.resize(capacity, 0);
                    let result = #fill;
                    let len = match result {
                        Ok(_) => {
                            let len = vec.iter().position(|&b| b == 0).unwrap_or(capacity);
                            // C truncation can split a multi-byte character.
                            std::str::from_utf8(&vec[..len]).map_or_else(|e| e.valid_up_to(), |s| s.len())
                        }
                        Err(_) => 0,
                    };
                    vec.truncate(len);
                    result
                }
                                    });
            }
        }
    }

    /// Generate the fields / getters
    fn generate_fields(
        &self,
        cwrappers: &BTreeMap<String, CWrapper>,
        handlers: &[CHandler],
        ref_getters: &mut Vec<TokenStream>,
    ) -> Vec<TokenStream> {
        if self.has(TypeFact::PrivateFields) {
            return vec![];
        }
        self.fields
            .iter()
            .filter(|arg| {
                !arg.name.starts_with("_")
                    && !self.methods.iter().any(|m| m.struct_method_name.as_str() == arg.name)
                    && !self.is_idle_strategy_api(&arg.name)
                    // A hand-written method of the same name reads the field better
                    && !self.skipped_methods.contains(&arg.name)
            })
            .map(|arg| {
                let field_name = &arg.name;
                let fn_name = Ident::new(field_name, proc_macro2::Span::call_site());

                let mut arg = arg.clone();
                // Read through a const pointer, then apply the field’s text ownership rule.
                if arg.is_mut_c_string() {
                    arg.c_type = arg.c_type.replace(" mut ", " const ");
                }
                let mut rt = ReturnType::new(&arg, cwrappers);
                let mut return_type = rt.get_new_return_type(false);
                let handler = if let ArgProcessing::Handler(_) = &arg.processing {
                    true
                } else {
                    false
                };
                let plain;
                if return_type.is_empty() || handler {
                    plain = Arg {
                        processing: ArgProcessing::Default,
                        ..arg.clone()
                    };
                    rt = ReturnType::new(&plain, cwrappers);
                    return_type = rt.get_new_return_type(false);
                }
                let mut converter = rt.handle_c_to_rs_return(quote! { unsafe { self.get_inner_ref() }.#fn_name }, true);
                if let crate::string_views::StringView::BorrowedWithLength(length) =
                    crate::string_views::field(self, field_name)
                {
                    let length = format_ident!("{}", length);
                    converter = quote! {
                        {
                            let value = unsafe { self.get_inner_ref() };
                            if value.#fn_name.is_null() { "" } else {
                                // SAFETY: this field's native length bounds its live bytes.
                                let bytes = unsafe {
                                    std::slice::from_raw_parts(value.#fn_name.cast::<u8>(), value.#length as usize)
                                };
                                std::str::from_utf8(bytes).unwrap_or("")
                            }
                        }
                    };
                }
                if let Some(child) = cwrappers
                    .get(&rt.original.c_type)
                    .filter(|w| w.borrows_native_storage(cwrappers))
                {
                    let class = format_ident!("{}", child.class_name);
                    let native = format_ident!("{}", child.type_name);
                    return_type = quote! { #class<ScopedInline<'_, #native>> };
                    converter = quote! { #class::from_resource(ScopedInline {
                        value: Inline::new(unsafe { self.get_inner_ref() }.#fn_name),
                        _owner: std::marker::PhantomData,
                    }) };
                }
                if let Some(typed) = crate::arg_classifier::typed_value(&self.type_name, field_name, &arg.c_type) {
                    let ty = format_ident!("{}", typed.rust_type);
                    return_type = quote! { #ty };
                    converter = quote! { #ty::from(unsafe { self.get_inner_ref() }.#fn_name) };
                }
                let nullable = can_be_null(&self.type_name, field_name);
                if nullable && !arg.is_any_pointer() {
                    return_type = quote! { Option<#return_type> };
                    converter = quote! {
                        (unsafe { self.get_inner_ref() }.#fn_name != AERON_NULL_VALUE).then(|| #converter)
                    };
                }
                let unchecked_text_field = return_type.to_string() == "& str"
                    && crate::string_views::field(self, field_name) == crate::string_views::StringView::Unchecked;
                let mut text_variants = quote! {};
                let bytes_field = match crate::string_views::field(self, field_name) {
                    crate::string_views::StringView::Bytes(length) if return_type.to_string() == "& str" => {
                        Some(length.parse::<TokenStream>().expect("length field path"))
                    }
                    _ => None,
                };
                if let Some(length) = &bytes_field {
                    return_type = quote! { Vec<u8> };
                    let with_name = format_ident!("with_{fn_name}");
                    converter = quote! { self.#with_name(<[u8]>::to_vec) };
                    // C keeps the buffer and the byte count in step and writes a NUL after the bytes.
                    text_variants = crate::string_views::bytes_variants(
                        self,
                        &fn_name,
                        quote! {{
                            let value = &*self.get_inner();
                            if value.#fn_name.is_null() {
                                <&[u8]>::default()
                            } else {
                                std::slice::from_raw_parts(value.#fn_name.cast::<u8>(), value.#length as usize)
                            }
                        }},
                    );
                }
                if unchecked_text_field {
                    return_type = quote! { String };
                    // A stored buffer length can include a trailing NUL. When C also
                    // provides a string getter, let it define the text boundary.
                    // Keep explicit lengths for buffers with no such getter.
                    let getter = format!("get_{field_name}");
                    let method_getter = self.methods.iter().find(|method| {
                        method.struct_method_name == getter
                            && method.arguments.len() == 1
                            && method.return_type.is_c_string_any()
                            && crate::string_views::has_owned_method(&self.type_name, method)
                    });
                    let length_paired = matches!(arg.processing, ArgProcessing::StringWithLength(_));
                    let uses_method = length_paired && method_getter.is_some();
                    converter = if uses_method {
                        let owned = format_ident!("{getter}_owned");
                        quote! { self.#owned() }
                    } else {
                        ReturnType::new(&arg, cwrappers)
                            .with_owned_strings()
                            .handle_c_to_rs_return(quote! { unsafe { self.get_inner_ref() }.#fn_name }, true)
                    };
                    if !length_paired || uses_method {
                        let text = if uses_method {
                            let getter = format_ident!("{getter}");
                            quote! { self.#getter() }
                        } else {
                            quote! { native_text_from_ptr((*self.get_inner()).#fn_name) }
                        };
                        // A field and get_<field> share the same with_<field> spelling.
                        let shared_closure = method_getter
                            .is_some_and(|method| !self.skipped_methods.contains(&method.struct_method_name));
                        text_variants = crate::string_views::getter_variants(self, &fn_name, &[], text, shared_closure);
                    }
                }
                let (field_unsafety, field_safety_docs) = match return_type.to_string().as_str() {
                    "& mut [u8]" => (
                        quote! { unsafe },
                        quote! {
                            /// # Safety
                            /// Keep the entire buffer mapped and exclusively borrowed for the slice's
                            /// lifetime because this view cannot prevent reuse or unmapping.
                        },
                    ),
                    "& [u8]" => (
                        quote! { unsafe },
                        quote! {
                            /// # Safety
                            /// Keep the entire buffer allocated and unchanged while reading the slice
                            /// because this view cannot prevent reuse or unmapping.
                        },
                    ),
                    _ => (quote! {}, quote! {}),
                };
                let fn_name = if unchecked_text_field || bytes_field.is_some() {
                    format_ident!("{}_owned", fn_name)
                } else {
                    fn_name
                };
                if let Some(lent) = rt.pointee_wrapper().filter(|child| {
                    lent_to_conductor_callbacks(child, handlers) && self.filled_by_lent_handle(cwrappers, handlers)
                }) {
                    // A lent handle can fill this value, such as a lent image its constants, so
                    // the handle it points to may be on the conductor thread too
                    let class = format_ident!("{}", lent.class_name);
                    let native = format_ident!("{}", lent.type_name);
                    return_type = quote! { #class<Lent<'_, #native>> };
                    converter = quote! {
                        // SAFETY: the value keeps the pointer it holds live while it is borrowed
                        #class::from_resource(unsafe { Lent::new(self.get_inner_ref().#fn_name) })
                    };
                    if nullable {
                        return_type = quote! { Option<#return_type> };
                        converter = quote! {
                            if self.get_inner_ref().#fn_name.is_null() { return None; }
                            Some(#converter)
                        };
                    }
                } else if let Some(child) = rt.pointee_wrapper().map(|w| format_ident!("{}", w.class_name)) {
                    if nullable {
                        return_type = quote! { Option<Ref<'_, #child>> };
                        converter = quote! {
                            if self.get_inner_ref().#fn_name.is_null() { None } else { Some(Ref::new(#converter)) }
                        };
                    } else {
                        return_type = quote! { Ref<'_, #child> };
                        converter = quote! { Ref::new(#converter) };
                    }
                    let panics = !Self::track_caller_if_panics(&[&converter]).is_empty();
                    // An unsafe getter states its own contract; `Ref` reaches it through `Deref`
                    if field_unsafety.is_empty() {
                        ref_getters.push(Self::ref_getter(&fn_name, &child, &[], nullable, panics));
                    }
                }

                let track_caller = Self::track_caller_if_panics(&[&converter]);
                quote! {
                    #[inline]
                    #[must_use]
                    #track_caller
                    #field_safety_docs
                    pub #field_unsafety fn #fn_name(&self) -> #return_type {
                        #converter
                    }
                    #text_variants
                }
            })
            .filter(|t| !t.is_empty())
            .collect()
    }

    fn zeroed_requires_initialisation(&self, wrappers: &BTreeMap<String, CWrapper>) -> bool {
        !self.zeroed_is_valid(wrappers)
            && !self.has(TypeFact::OutputSlot)
            && !self.zeroed_is_plain_data()
            && !self.has(TypeFact::EmptyIsValid)
    }

    fn zeroed_constructors(&self, wrappers: &BTreeMap<String, CWrapper>, internal: bool) -> TokenStream {
        let type_name = format_ident!("{}", self.type_name);
        let class_name = format_ident!("{}", self.class_name);
        let visibility = (!internal).then(|| quote! { pub });
        let (zeroed_unsafety, zeroed_safety_docs) = if self.zeroed_requires_initialisation(wrappers) {
            let contract = if self.opaque {
                "Never call a method on this placeholder or pass it to a native operation, because it lacks the opaque object's storage. Obtain a live handle from its owner."
            } else if self
                .fields
                .iter()
                .any(|field| self.unsafe_callback_aliases.contains(&field.c_type))
            {
                "Install valid callbacks and matching state before use because native code can call through a null entry. Prefer the owning constructor or a typed handler."
            } else {
                "Initialise the native state before use because C follows the stored pointers without checking for null. Prefer the normal constructor or obtain a live handle from its owner."
            };
            (
                quote! { unsafe },
                quote! {
                    /// # Safety
                    #[doc = #contract]
                },
            )
        } else {
            (quote! {}, quote! {})
        };
        if self.has_invalid_zero() {
            quote! {}
        } else {
            let heap = (!internal || self.has_default_method() && self.zeroed_is_valid(wrappers)).then(|| {
                quote! {
                    #[inline]
                    /// Creates zeroed native storage on the heap.
                    #zeroed_safety_docs
                    #visibility #zeroed_unsafety fn new_zeroed_on_heap() -> Self {
                        #[cfg(feature = "extra-logging")]
                        log::info!("creating zeroed empty resource on heap {}", stringify!(#type_name));
                        // SAFETY: has_invalid_zero excludes types with invalid zero values.
                        let value: #type_name = unsafe { std::mem::zeroed() };
                        Self {
                            inner: CResource::owned_value(value).into(),
                        }
                    }

                }
            });
            quote! {
                #heap
                #[inline]
                /// Creates zeroed native storage inline.
                #zeroed_safety_docs
                #visibility #zeroed_unsafety fn new_zeroed_on_stack() -> #class_name<Inline<#type_name>> {
                    #[cfg(feature = "extra-logging")]
                    log::debug!("creating zeroed empty resource on stack {}", stringify!(#type_name));

                    #class_name {
                        inner: Inline::new(unsafe { std::mem::zeroed() }),
                    }
                }
            }
        }
    }

    /// Generate the constructor for the struct
    fn generate_constructor(&self, wrappers: &BTreeMap<String, CWrapper>) -> Vec<TokenStream> {
        let native_type = format_ident!("{}", self.type_name);
        let methods = self
            .methods
            .iter()
            .filter(|m| m.arguments.iter().any(|arg| arg.is_double_mut_pointer()))
            .collect_vec();
        let constructors = methods
            .iter()
            .copied()
            .map(|method| {
                let init_fn = format_ident!("{}", method.fn_name);
                // A program creates a context before anything else of Aeron
                let log_build = family::is_context(&self.type_name).then(|| quote! { crate::log_build(); });

                // `_add_destination` and `_remove_destination[_by_id]` are constructor-style
                // (double-mut-pointer output) with no C close counterpart. Each is a standalone
                // async op polled to completion via `..._destination_poll` and must not invoke
                // its sibling on drop. Treat them as having a close method (themselves, unused,
                // as `cleanup_tokens` forces `None` for `_destination` methods) so they still
                // get a constructor
                let is_destination_add_or_remove = method.fn_name.contains("_async_add_destination")
                    || method.fn_name.contains("_async_remove_destination");
                let close_method = self.find_close_method(method).or(if is_destination_add_or_remove {
                    Some(method)
                } else {
                    None
                });
                let found_close = is_destination_add_or_remove
                    || (close_method.is_some()
                        && close_method.unwrap().return_type.is_c_raw_int()
                        && close_method.unwrap() != method
                        && close_method
                            .unwrap()
                            .arguments
                            .iter()
                            .skip(1)
                            .all(|a| method.arguments.iter().any(|a2| a.name == a2.name)));
                if found_close {
                    let close_fn = format_ident!("{}", close_method.unwrap().fn_name);
                    let init_args: Vec<TokenStream> = method
                        .arguments
                        .iter()
                        .enumerate()
                        .map(|(idx, arg)| {
                            if idx == 0 {
                                quote! { ctx_field }
                            } else {
                                let arg_name = arg.as_ident();
                                quote! { #arg_name }
                            }
                        })
                        .filter(|t| !t.is_empty())
                        .collect();
                    let close_args: Vec<TokenStream> = close_method
                        .unwrap_or(method)
                        .arguments
                        .iter()
                        .enumerate()
                        .map(|(idx, arg)| {
                            if idx == 0 {
                                if arg.is_double_mut_pointer() {
                                    quote! { ctx_field }
                                } else {
                                    quote! { *ctx_field }
                                }
                            } else {
                                let arg_name = arg.as_ident();
                                quote! { #arg_name.into() }
                            }
                        })
                        .filter(|t| !t.is_empty())
                        .collect();
                    let lets = Self::lets_for_copying_arguments(wrappers, &method.arguments, !owner_is_shared(&self.type_name));
                    let parent_deps: Vec<TokenStream> = method.arguments.iter()
                        .filter(|arg| arg.is_single_mut_pointer() && wrappers.contains_key(arg.base_type()))
                        .map(|arg| { let copy = format_ident!("{}_copy", arg.name);
                            quote! { result.inner.add_handle_dependency(#copy); }
                        }).collect();
                    // A driver keeps its context, so the context serves only one of them
                    let keeps_context = self.has(TypeFact::RunsThreads) && method.arguments.len() > 1;
                    let freeze_context = keeps_context.then(|| quote! {
                        let __context_use = context.inner.as_owned().ok_or_else(|| AeronCError::with_message(-1, "client requires an owned context"))?.reserve_context()?;
                    });
                    let commit_context = keeps_context.then(|| quote! { __context_use.commit(); });
                    // Parent ownership lives in ManagedCResource's dependencies. Keeping
                    // another parent wrapper here duplicates ownership and enlarges views.

                    let new_args: Vec<TokenStream> = method
                        .arguments
                        .iter()
                        .enumerate()
                        .filter_map(|(_idx, arg)| {
                            if arg.is_double_mut_pointer() {
                                None
                            } else {
                                let arg_name = arg.as_ident();
                                let arg_type =
                                    ReturnType::new(arg, wrappers).with_local_callbacks(!owner_is_shared(&self.type_name)).get_new_return_type(true);
                                if arg_type.clone().into_token_stream().is_empty() {
                                    None
                                } else {
                                    Some(quote! { #arg_name: #arg_type })
                                }
                            }
                        })
                        .filter(|t| !t.is_empty())
                        .collect();
                    let (constructor_unsafety, constructor_safety_docs) = if new_args.iter().any(|arg| {
                        matches!(syn::parse2::<syn::FnArg>(arg.clone()),
                            Ok(syn::FnArg::Typed(arg)) if matches!(*arg.ty, Type::Ptr(_)))
                    }) {
                        (quote! { unsafe }, quote! {
                            /// # Safety
                            /// Keep all supplied pointers valid through cleanup because C
                            /// retains their addresses after construction.
                        })
                    } else {
                        (quote! {}, quote! {})
                    };

                    let fn_name = format_ident!(
                        "{}",
                        method
                            .struct_method_name
                            .replace("init", "new")
                            .replace("create", "new")
                    );
                    // A hand-written constructor of the same name wraps this one, so keep it crate-private
                    let (fn_name, visibility) = if self.skipped_methods.contains(&fn_name.to_string()) {
                        (format_ident!("{}_native", fn_name), quote! { pub(crate) })
                    } else if is_destination_add_or_remove {
                        // The publication or subscription has the public form
                        (fn_name, quote! { pub(crate) })
                    } else {
                        (fn_name, quote! { pub })
                    };

                    let generic_types: Vec<TokenStream> = method
                        .arguments
                        .iter()
                        .flat_map(|arg| {
                            ReturnType::new(arg, wrappers).with_local_callbacks(!owner_is_shared(&self.type_name))
                                .method_generics_for_where(true, owner_is_shared(&self.type_name))
                                .into_iter()
                        })
                        .collect_vec();
                    let where_clause = if generic_types.is_empty() {
                        quote! {}
                    } else {
                        quote! { <#(#generic_types),*> }
                    };

                    let mut method_docs: Vec<TokenStream> = get_docs(&method.docs, wrappers, Some(&new_args), true);
                    method_docs.extend(undocumented(method));

                    // The C struct created here stores every callback/clientd pair it is
                    // given, so clone each
                    // Handler into the new resource's dependencies to keep it alive until
                    // the C resource is closed. `lets` shadows each Handler argument with
                    // its C callback pointer, so take the Handler under a fresh name first.
                    let (handler_keeps, handler_deps): (Vec<TokenStream>, Vec<TokenStream>) = method
                        .arguments
                        .iter()
                        .filter(|arg| matches!(arg.processing, ArgProcessing::Handler(_)) && !arg.is_mut_pointer())
                        .map(|arg| {
                            let name = arg.as_ident();
                            let keep = format_ident!("__handler_{}", arg.name);
                            (
                                quote! { let #keep = #name; },
                                quote! {
                                    if let Some(__handler) = #keep {
                                        if let Some(__inner) = result.inner.as_owned() {
                                            __inner.add_dependency(Handler::clone(__handler));
                                        }
                                    }
                                },
                            )
                        })
                        .unzip();

                    // Generate logging expression token stream (will be evaluated in closure)
                    let init_log_expr_tokens = Self::generate_arg_logging(&method.arguments, &init_args);
                    // Generate logging for close method arguments
                    let close_log_expr_tokens = if let Some(close_m) = close_method {
                        Self::generate_arg_logging(&close_m.arguments, &close_args)
                    } else {
                        quote! { "" }
                    };

                    // `async_add_destination` handles must not run `async_remove_destination` on
                    // drop. Removing a destination is a separate, destructive operation, and the C
                    // client frees the async struct itself once its poll completes
                    let cleanup_tokens = if method.fn_name.contains("_destination") {
                        quote! { None }
                    } else {
                        quote! {
                            Some(Box::new(move |ctx_field| unsafe {
                                #[cfg(feature = "log-c-bindings")]
                                {
                                    let log_args = #close_log_expr_tokens;
                                    log::info!("{}({})", stringify!(#close_fn), log_args);
                                }
                                #close_fn(#(#close_args),*)
                            }))
                        }
                    };

                    quote! {
                        #[inline]
                        #(#method_docs)*
                        #constructor_safety_docs
                        #visibility #constructor_unsafety fn #fn_name #where_clause(#(#new_args),*) -> Result<Self, AeronCError> {
                            #log_build
                            #freeze_context
                            #(#handler_keeps)*
                            #(#lets)*
                            let resource_constructor = ManagedCResource::<#native_type>::new(
                                move |ctx_field| unsafe {
                                    #[cfg(feature = "log-c-bindings")]
                                    {
                                        let log_args = #init_log_expr_tokens;
                                        log::info!("{}({})", stringify!(#init_fn), log_args);
                                    }
                                    #init_fn(#(#init_args),*)
                                },
                                #cleanup_tokens,
                                false,
                            )?;

                            #commit_context
                            let result = Self {
                                inner: CResource::new(ResourceRef::new(resource_constructor)).into(),
                            };
                            #(#parent_deps)*
                            #(#handler_deps)*
                            Ok(result)
                        }
                    }
                } else {
                    quote! {}
                }
            })
            .collect_vec();

        let class_name = format_ident!("{}", self.class_name);
        let no_constructor = constructors.iter().all(TokenStream::is_empty);
        if no_constructor && handle_has_stable_pointer(&self.type_name) {
            return constructors;
        }
        if no_constructor {
            let type_name = format_ident!("{}", self.type_name);
            let zeroed_impl = self.zeroed_constructors(wrappers, false);
            if self.has_default_method() {
                let type_name = format_ident!("{}", self.type_name);
                let new_args: Vec<TokenStream> = self
                    .fields
                    .iter()
                    .filter_map(|arg| {
                        let arg_name = arg.as_ident();
                        let arg_type = ReturnType::new(arg, wrappers)
                            .with_local_callbacks(!owner_is_shared(&self.type_name))
                            .get_new_return_type(true);
                        if arg_type.is_empty() {
                            None
                        } else {
                            Some(quote! { #arg_name: #arg_type })
                        }
                    })
                    .filter(|t| !t.is_empty())
                    .collect();
                let init_args: Vec<TokenStream> = self
                    .fields
                    .iter()
                    .map(|arg| {
                        let arg_name = arg.as_ident();
                        let value = ReturnType::new(arg, wrappers)
                            .with_local_callbacks(!owner_is_shared(&self.type_name))
                            .handle_rs_to_c_return(quote! { #arg_name }, true);
                        quote! { #value }
                    })
                    .filter(|t| !t.is_empty())
                    .collect();

                let generic_types: Vec<TokenStream> = self
                    .fields
                    .iter()
                    .flat_map(|arg| {
                        ReturnType::new(arg, wrappers)
                            .with_local_callbacks(!owner_is_shared(&self.type_name))
                            .method_generics_for_where(true, owner_is_shared(&self.type_name))
                            .into_iter()
                    })
                    .collect_vec();
                let where_clause = if generic_types.is_empty() {
                    quote! {}
                } else {
                    quote! { <#(#generic_types),*> }
                };

                // The C struct stores these callback/clientd fields directly, so keep the
                // Handler values alive alongside the resource.
                let field_handler_deps: Vec<TokenStream> = Self::handler_dependency_registrations(&self.fields);
                let pointer_fields = self
                    .fields
                    .iter()
                    .filter(|field| {
                        !matches!(field.processing, ArgProcessing::Handler(_))
                            && self.field_borrows_native_storage(field, wrappers)
                    })
                    .collect_vec();
                let keeps = pointer_fields
                    .iter()
                    .map(|field| self.kept_field(field, wrappers))
                    .collect::<Option<Vec<_>>>();
                let pointer_contract = self.pointer_contract(wrappers);
                let (constructor_unsafety, constructor_safety_docs, keep_before, keep_after) = match keeps {
                    _ if pointer_fields.is_empty() || !self.requires_live_targets(wrappers) => {
                        (quote! {}, quote! {}, vec![], vec![])
                    }
                    // Every pointer field is text, copied here, or a handle, kept open here, so
                    // the stored pointers stay valid as long as this value
                    Some(keeps) => {
                        let (before, after): (Vec<_>, Vec<_>) = keeps.into_iter().unzip();
                        (
                            quote! {},
                            quote! {
                                /// Copies each text argument and keeps each handle argument open for
                                /// as long as this value, so the pointers it stores stay valid.
                            },
                            before,
                            after,
                        )
                    }
                    None => (
                        quote! { unsafe },
                        quote! {
                            /// # Safety
                            #[doc = #pointer_contract]
                        },
                        vec![],
                        vec![],
                    ),
                };

                if self.skipped_methods.contains("new") {
                    return vec![zeroed_impl];
                }
                vec![quote! {
                    #[inline]
                    #constructor_safety_docs
                    pub #constructor_unsafety fn new #where_clause(#(#new_args),*) -> Result<Self, AeronCError> {
                        #(#keep_before)*
                        let value = #type_name { #(#init_args),* };
                        let result = Self {
                            inner: CResource::owned_value(value).into(),
                        };
                        #(#field_handler_deps)*
                        #(#keep_after)*
                        Ok(result)
                    }

                    #zeroed_impl
                }]
            } else {
                vec![zeroed_impl]
            }
        } else {
            let hand_written = |method: &Method| self.replaced_functions.contains(&method.fn_name);
            let generated = constructors.into_iter().zip(methods);
            generated
                .filter(|(_, method)| !hand_written(method))
                .map(|(tokens, _)| tokens)
                .collect()
        }
    }

    fn lets_for_copying_arguments(
        wrappers: &BTreeMap<String, CWrapper>,
        arguments: &[Arg],
        local_callbacks: bool,
    ) -> Vec<TokenStream> {
        arguments
            .iter()
            .filter_map(|arg| {
                if arg.is_double_mut_pointer()
                    || matches!(
                        arg.processing,
                        ArgProcessing::StringWithLength(_) | ArgProcessing::ByteArrayWithLength(_)
                    )
                {
                    return None;
                }
                let name = arg.as_ident();
                let value = ReturnType::new(arg, wrappers)
                    .with_local_callbacks(local_callbacks)
                    .handle_rs_to_c_return(quote! { #name }, false);
                if value.is_empty() {
                    return None;
                }
                let keep = wrappers
                    .get(arg.base_type())
                    .filter(|_| arg.is_single_mut_pointer())
                    .map(|wrapper| {
                        let copy = format_ident!("{}_copy", arg.name);
                        if handle_is_archive_context(arg.base_type()) {
                            let class = format_ident!("{}", wrapper.class_name);
                            quote! { let #copy = &#class::from_resource(#name.resource().clone()); }
                        } else {
                            quote! { let #copy = #name; }
                        }
                    });
                if let ArgProcessing::Handler(args) = &arg.processing {
                    let callback = args[0].as_ident();
                    let clientd = args[1].as_ident();
                    Some(quote! { #keep let (#callback, #clientd) = (#value); })
                } else {
                    let ty = arg.as_type();
                    Some(quote! { #keep let #name: #ty = #value; })
                }
            })
            .collect()
    }

    fn find_close_method(&self, method: &Method) -> Option<&Method> {
        let mut close_method = None;

        // must have init, create, add or remove method name. `_remove` is needed so
        // that e.g. `aeron_publication_async_remove_destination`
        if ["_init", "_create", "_add", "_remove"]
            .iter()
            .all(|find| !method.fn_name.contains(find))
        {
            return None;
        }

        for name in ["_destroy", "_delete"] {
            let mut candidate = method.fn_name.replace("_init", "_close").replace("_create", name);
            if method.fn_name.contains("_remove_") {
                // A `_remove_` method (e.g. `..._async_remove_destination`) looks for its paired
                // `_add_` method so `found_close` is satisfied too. `..._remove_destination_by_id`
                // has no `_add_..._by_id` counterpart, so drop the `_by_id` suffix before pairing.
                // This only gates eligibility. `cleanup_tokens` forces `None` for every
                // `_destination` method whatever this resolves to
                candidate = candidate.trim_end_matches("_by_id").replace("_remove_", "_add_");
            } else {
                candidate = candidate.replace("_add_", "_remove_");
            }
            let close_fn = format_ident!("{}", candidate);
            let method = self.methods.iter().find(|m| close_fn.to_string().contains(&m.fn_name));
            if method.is_some() {
                close_method = method;
                break;
            }
        }
        close_method
    }

    fn has_default_method(&self) -> bool {
        // A type with a C constructor has no `Default`. Most constructors return through a double
        // pointer, but `aeron_uri_string_builder_init_*` fill a single pointer instead
        let no_init_method = !self.methods.iter().any(|m| {
            m.arguments
                .iter()
                .any(|arg| arg.is_double_mut_pointer() || (arg.is_single_mut_pointer() && m.fn_name.contains("_init_")))
        });

        no_init_method && !self.fields.iter().any(|arg| arg.name.starts_with("_")) && !self.fields.is_empty()
    }

    /// Only generated Rust allocations qualify. Native constructors, cleanup,
    /// and consuming polls must continue observing the owner's shared pointer.
    fn caches_owned_value_pointer(&self) -> bool {
        !self.opaque
            && self.has_default_method()
            && !self.methods.iter().any(|method| {
                method.fn_name.contains("_init")
                    || ["_close", "_delete", "_destroy", "_free"]
                        .iter()
                        .any(|suffix| method.fn_name.ends_with(suffix))
            })
            && !handle_is_consumed_by_poll(&self.type_name)
            && !handle_has_stable_pointer(&self.type_name)
    }

    fn generate_allocation_test(&self, wrappers: &BTreeMap<String, CWrapper>) -> TokenStream {
        let class_name = format_ident!("{}", self.class_name);

        let has_c_constructor = self
            .methods
            .iter()
            .any(|m| m.arguments.iter().any(|arg| arg.is_double_mut_pointer()));

        let mut tests = vec![];

        if !has_c_constructor && !handle_has_stable_pointer(&self.type_name) && !self.has_invalid_zero() {
            let constructor = if self.zeroed_requires_initialisation(wrappers) {
                // The test drops the empty storage without passing it to C.
                quote! { unsafe { #class_name::new_zeroed_on_stack() } }
            } else {
                quote! { #class_name::new_zeroed_on_stack() }
            };
            tests.push(quote! {
                #[test]
                #[file_serial(global)]
                fn test_new_on_stack() {
                    crate::test_alloc::check_constructor(|| #constructor);
                }
            });
        }

        if self.has_default_method() && (self.zeroed_is_valid(wrappers) || self.has(TypeFact::OutputSlot)) {
            tests.push(quote! {
                #[test]
                #[file_serial(global)]
                fn test_default() {
                    crate::test_alloc::check_constructor(#class_name::default);
                }
            });
        }

        let mod_name = format_ident!("{}_allocation_tests", self.type_name);

        if tests.is_empty() {
            quote! {}
        } else {
            quote! {
                #[cfg(test)]
                mod #mod_name {
                    use super::*;
                    use serial_test::file_serial;
                    #(#tests)*
                }
            }
        }
    }
}

#[cfg(test)]
mod safety_tests;

#[cfg(test)]
mod pointer_storage_tests {
    use super::*;

    #[test]
    fn only_rust_owned_values_cache_their_pointer() {
        let bindings = crate::test_bindings::client();
        assert!(bindings.wrappers["aeron_buffer_claim_t"].caches_owned_value_pointer());
        for name in [
            "aeron_context_t",
            "aeron_t",
            "aeron_async_add_publication_t",
            "aeron_publication_t",
        ] {
            assert!(!bindings.wrappers[name].caches_owned_value_pointer(), "{name}");
        }
        // An upstream constructor or destructor must automatically turn caching off.
        for name in [
            "aeron_value_init",
            "aeron_value_close",
            "aeron_value_delete",
            "aeron_value_destroy",
            "aeron_value_free",
        ] {
            let mut value = bindings.wrappers["aeron_buffer_claim_t"].clone();
            value.methods.push(Method {
                fn_name: name.into(),
                struct_method_name: name.into(),
                return_type: Arg {
                    name: String::new(),
                    c_type: "i32".into(),
                    processing: ArgProcessing::Default,
                },
                arguments: vec![],
                docs: BTreeSet::new(),
                variadic: false,
            });
            assert!(!value.caches_owned_value_pointer(), "{name}");
        }
    }
}

#[cfg(test)]
mod parse_custom_methods_tests {
    use super::parse_custom_methods;
    use std::collections::BTreeSet;

    #[test]
    fn extracts_method_names_from_inherent_impls() {
        let src = r#"
            impl AeronPublication {
                pub fn offer_result(&self) -> i64 { 0 }
                pub fn status(&self) -> u8 { 0 }
            }
            impl AeronSubscription {
                pub fn status(&self) -> u8 { 0 }
            }
        "#;
        let map = parse_custom_methods(src);
        assert_eq!(
            map.get("AeronPublication"),
            Some(
                &["offer_result", "status"]
                    .iter()
                    .map(|s| s.to_string())
                    .collect::<BTreeSet<_>>()
            )
        );
        assert!(map.get("AeronSubscription").map_or(false, |s| s.contains("status")));
    }

    #[test]
    fn ignores_trait_impls() {
        // `impl Display for X` and `impl<T> Trait for Y` must not be treated as
        // inherent method sources (they'd add bogus skip entries).
        let src = r#"
            impl std::fmt::Display for AeronCError {
                fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { Ok(()) }
            }
        "#;
        let map = parse_custom_methods(src);
        assert!(
            !map.contains_key("AeronCError"),
            "trait impls must not appear in the skip-list"
        );
    }

    #[test]
    #[should_panic(expected = "failed to parse aeron_custom.rs")]
    fn panics_loudly_on_malformed_input() {
        // An empty skip-list would let the generator emit duplicate methods.
        let _ = parse_custom_methods("impl { not valid rust }}}");
    }

    #[test]
    fn empty_input_yields_empty_map() {
        assert!(parse_custom_methods("").is_empty());
    }

    #[test]
    fn self_type_keyed_by_plain_token_stream() {
        let src = r#"
            impl AeronPublication { pub fn offer_result(&self) -> i64 { 0 } }
        "#;
        let map = parse_custom_methods(src);
        // Exact plain-name key. No surrounding whitespace, no path qualifiers.
        assert_eq!(map.len(), 1);
        assert!(map.contains_key("AeronPublication"));
    }
}

#[cfg(test)]
mod arg_classification_tests {
    use super::{Arg, ArgProcessing};

    fn arg(c_type: &str) -> Arg {
        Arg {
            name: "x".to_string(),
            c_type: c_type.to_string(),
            processing: ArgProcessing::Default,
        }
    }

    #[test]
    fn classifies_c_strings() {
        assert!(arg("* const :: std :: os :: raw :: c_char").is_c_string());
        assert!(arg("* const :: std :: os :: raw :: c_char").is_c_string_any());
        assert!(arg("* mut :: std :: os :: raw :: c_char").is_mut_c_string());
        assert!(arg("* mut :: std :: os :: raw :: c_char").is_c_string_any());
        // Not a C string:
        assert!(!arg("* const u8").is_c_string());
        assert!(!arg("i32").is_c_string_any());
    }

    #[test]
    fn classifies_byte_arrays() {
        assert!(arg("* const u8").is_byte_array());
        assert!(arg("* mut u8").is_byte_array());
        assert!(arg("* mut u8").is_mut_byte_array());
        assert!(!arg("* const u8").is_mut_byte_array());
        assert!(!arg("* const :: std :: os :: raw :: c_char").is_byte_array());
    }

    #[test]
    fn classifies_raw_int_return() {
        assert!(arg(":: std :: os :: raw :: c_int").is_c_raw_int());
        assert!(!arg("i32").is_c_raw_int());
    }

    #[test]
    fn classifies_void_pointer() {
        assert!(arg("* mut :: std :: os :: raw :: c_void").is_c_void());
        assert!(!arg("* mut u8").is_c_void());
    }

    #[test]
    fn classifies_mut_pointers_single_vs_double() {
        // Single `*mut`:
        assert!(arg("* mut i32").is_mut_pointer());
        assert!(arg("* mut i32").is_single_mut_pointer());
        assert!(!arg("* mut i32").is_double_mut_pointer());
        // Double `*mut *mut` (output param / handle out):
        assert!(arg("* mut * mut aeron_foo_t").is_mut_pointer());
        assert!(arg("* mut * mut aeron_foo_t").is_double_mut_pointer());
        assert!(!arg("* mut * mut aeron_foo_t").is_single_mut_pointer());
        // `*const` is not a mut pointer:
        assert!(!arg("* const i32").is_mut_pointer());
    }

    #[test]
    fn classifies_primitives() {
        for ty in [
            "i64", "u64", "f32", "f64", "i32", "i16", "u32", "u16", "bool", "usize", "isize",
        ] {
            assert!(arg(ty).is_primitive(), "{ty} should be primitive");
        }
        // `is_primitive` is a suffix match, so a pointer to a primitive such as `* mut i32`
        // also returns true. The generator combines it with `is_single_mut_pointer`
        assert!(arg("* mut i32").is_primitive());
        // But a pointer to a non-primitive (a C struct) is not primitive:
        assert!(!arg("* mut aeron_foo_t").is_primitive());
    }

    #[test]
    fn classifies_any_pointer() {
        assert!(arg("* const i32").is_any_pointer());
        assert!(arg("* mut i32").is_any_pointer());
        assert!(!arg("i32").is_any_pointer());
    }
}

/// C's `@return` text for a wrapper that returns `Result` or `Option`, without the C values that
/// mean failure or nothing. `None` when nothing else is left to say
fn returned_value(text: &str) -> Option<String> {
    use regex::Regex;
    let failure = r"(?:-1|NULL|AERON_NULL_COUNTER_ID|a negative error value)";
    let cause = r"(?: (?:for|on|if)(?: there is)?(?: an)? (?:error|failure|issue))?";
    let patterns = [
        // "0 for success, -1 for failure"
        (r"^0 (?:for|on) success\b.*$".to_owned(), ""),
        // "-1 on failure, max counter id on success"
        (
            r"^-1 (?:for|on) (?:error|failure)(?:, | or )(?:0 on success\.?$)?".to_owned(),
            "",
        ),
        (r" on success\b".to_owned(), ""),
        // "the number of fragments or -1 for error."
        (format!(r"(?:[,.]? (?:or|Or|otherwise))+ {failure}{cause}"), ""),
        (format!(r", {failure}{cause}"), ""),
    ];
    let text = patterns
        .iter()
        .fold(text.trim().to_owned(), |text, (pattern, replacement)| {
            Regex::new(pattern)
                .unwrap()
                .replace_all(&text, *replacement)
                .into_owned()
        });
    let text = text.trim();
    (!text.trim_end_matches('.').is_empty()).then(|| text.to_owned())
}

fn get_docs(
    docs: &BTreeSet<String>,
    wrappers: &BTreeMap<String, CWrapper>,
    arguments: Option<&Vec<TokenStream>>,
    // The wrapper returns `Result` or `Option`
    checked: bool,
) -> Vec<TokenStream> {
    let mut first_param = true;
    let param_name = regex::Regex::new(r"@param\s+([A-Za-z0-9_]+)").unwrap();
    // A wrapper can drop C arguments (`clientd`, out pointers), so drop their `@param` lines
    // too. Continuation lines follow the decision for the `@param` above them
    let mut keep_param = true;
    docs.iter()
        .flat_map(|d| d.lines())
        .filter(|s| {
            let Some(arguments) = arguments else { return true };
            if let Some(name) = param_name.captures(s) {
                keep_param = arguments
                    .iter()
                    .any(|a| a.to_string().split_whitespace().find(|token| *token != "mut") == Some(&name[1]));
            } else if s.contains('@') {
                keep_param = true;
            }
            keep_param
        })
        .filter_map(|doc| match doc.split_once("@return") {
            Some((before, text)) if checked => returned_value(text).map(|text| format!("{before}@return {text}")),
            _ => Some(doc.to_string()),
        })
        .map(|mut doc| {
            if first_param && doc.contains("@param") {
                doc = format!("# Parameters\n{}", doc);
                first_param = false;
            }

            if doc.contains("@param") {
                doc = regex::Regex::new("@param\\s+([^ ]+)")
                    .unwrap()
                    .replace(doc.as_str(), "\n - `$1`")
                    .to_string();
            }

            doc = doc
                .replace("@return", "\n# Return\n")
                .replace("<p>", "\n")
                .replace("</p>", "\n");

            // Bracketed IPv6 endpoints are examples, so rustdoc must not resolve them as links.
            if doc.contains('[') && doc.contains(':') {
                doc = regex::Regex::new(r"\[([0-9a-fA-F]*:[0-9a-fA-F:.]+)\](?::[0-9]+)?")
                    .unwrap()
                    .replace_all(&doc, "`$0`")
                    .into_owned();
            }

            for wrapper in wrappers.values() {
                if doc.contains(&wrapper.type_name) {
                    doc = doc.replace(&wrapper.type_name, &format!("`{}`", wrapper.class_name));
                }
            }

            if doc.contains("@deprecated") {
                quote! {
                    #[deprecated]
                    #[doc = #doc]
                }
            } else {
                quote! {
                    #[doc = #doc]
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod documentation_tests {
    use super::*;

    #[test]
    fn param_docs_for_dropped_c_arguments_are_removed_with_their_continuation_lines() {
        let docs = BTreeSet::from([[
            "Poll for messages.",
            "@param handler to which fragments are delivered.",
            "@param clientd to pass to the handler.",
            " continued clientd text.",
            "@param fragment_limit for one poll.",
            "@return the number of fragments.",
        ]
        .join("\n")]);
        let arguments = vec![
            quote! { handler: Option<&Handler<T>> },
            quote! { fragment_limit: usize },
        ];
        let rendered = get_docs(&docs, &BTreeMap::new(), Some(&arguments), true)
            .iter()
            .map(|doc| doc.to_string())
            .collect::<String>();
        assert!(rendered.contains("handler"));
        assert!(rendered.contains("fragment_limit"));
        assert!(rendered.contains("Return"));
        assert!(!rendered.contains("clientd"), "{rendered}");
    }

    /// `Result` and `Option` say these things, so the docs keep only what the value is
    #[test]
    fn return_docs_lose_the_values_that_c_uses_for_failure() {
        for (c, rust) in [
            ("0 for success and -1 for error.", None),
            ("0 for success, -1 for failure", None),
            ("-1 on failure, 0 on success.", None),
            ("-1 on failure, max counter id on success.", Some("max counter id.")),
            (
                "the number of fragments that have been consumed or -1 for error.",
                Some("the number of fragments that have been consumed."),
            ),
            ("id value or -1 for an error.", Some("id value.")),
            (
                "the new stream position otherwise a negative error value.",
                Some("the new stream position."),
            ),
            (
                "the counter id if found, otherwise AERON_NULL_COUNTER_ID. Never sets any errors.",
                Some("the counter id if found. Never sets any errors."),
            ),
            ("0 if no error is found", Some("0 if no error is found")),
        ] {
            assert_eq!(returned_value(c).as_deref(), rust, "{c}");
        }
    }

    #[test]
    fn ipv6_examples_render_as_code_and_rust_links_remain_links() {
        for (input, expected) in [
            (
                "E.g. [fe80::7552:c06e:6bf4:4160]:12345.",
                "E.g. `[fe80::7552:c06e:6bf4:4160]:12345`.",
            ),
            (
                "Connect to [::1]:9000 or [::ffff:127.0.0.1]:8000.",
                "Connect to `[::1]:9000` or `[::ffff:127.0.0.1]:8000`.",
            ),
            (
                "See [`Self::new`] and [Aeron::new].",
                "See [`Self::new`] and [Aeron::new].",
            ),
        ] {
            let docs = BTreeSet::from([input.to_string()]);
            let rendered = get_docs(&docs, &BTreeMap::new(), None, false);
            assert_eq!(rendered.len(), 1);
            assert_eq!(rendered[0].to_string(), quote!(#[doc = #expected]).to_string());
        }
    }
}

/// Whether a ready-made logger can stand in for the callback. Only the application knows what a
/// callback that returns a value must answer
fn returns_nothing(handler: &CHandler) -> bool {
    handler.return_type.as_type().to_token_stream().to_string() == "()"
}

pub fn generate_handlers(handler: &mut CHandler, bindings: &CBinding) -> TokenStream {
    if handler
        .args
        .iter()
        .any(|arg| arg.is_primitive() && arg.is_mut_pointer())
    {
        return quote! {};
    }

    // Only typedefs with a client data pointer pass is_handler_typedef.
    let Some(closure) = handler.args.iter().find(|arg| arg.is_c_void()) else {
        return quote! {};
    };
    let closure_name = closure.as_ident();

    let fn_name = format_ident!("{}_callback", handler.type_name);
    let closure_fn_name = format_ident!("{}_callback_for_once_closure", handler.type_name);
    let doc_comments: Vec<TokenStream> = handler
        .docs
        .iter()
        .flat_map(|doc| doc.lines())
        .map(|line| quote! { #[doc = #line] })
        .collect();

    let closure_type_name = format_ident!("{}Callback", snake_to_pascal_case(&handler.type_name));
    let closure_return_type = handler.return_type.as_type();

    let logger_type_name = format_ident!("{}Logger", snake_to_pascal_case(&handler.type_name));

    let handle_method_name = format_ident!("handle_{}", &handler.type_name[..handler.type_name.len() - 2]);

    let args: Vec<TokenStream> = handler
        .args
        .iter()
        .map(|arg| {
            let arg_name = arg.as_ident();
            // Raw C types, as this signature belongs to the trampoline C calls
            let arg_type: Type = arg.as_type();
            quote! { #arg_name: #arg_type }
        })
        .filter(|t| !t.is_empty())
        .collect();

    let arg_names_for_logging: Vec<TokenStream> = handler
        .args
        .iter()
        .map(|arg| {
            let arg_name = arg.as_ident();
            quote! { format!("{} = {:?}", stringify!(#arg_name), #arg_name) }
        })
        .collect();

    let unwind = handler.has(TypeFact::PanicsThrough);
    // A send takes its supplier as a closure only, so it gets one trampoline and no `Handler` form
    let supplier = handler.supplies_value();
    let per_message = unwind || supplier;
    let converted_args: Vec<TokenStream> = handler
        .args
        .iter()
        .filter_map(|arg| {
            let name = &arg.name;
            let arg_name = arg.as_ident();
            // Skip closure argument - it's only used to get the closure reference
            // All other args (including other c_void args) are passed to the handler
            if name == &closure.name {
                None
            } else if let (true, true, ArgProcessing::ByteArrayWithLength(parts)) =
                (per_message, arg.is_byte_array(), &arg.processing)
            {
                // Aeron passes these handlers a term buffer or an assembled message, never null
                let length = parts[1].as_ident();
                Some(if supplier {
                    quote! { std::slice::from_raw_parts_mut(#arg_name, #length) }
                } else {
                    quote! { std::slice::from_raw_parts(#arg_name, #length) }
                })
            } else {
                let return_type = ReturnType::new(arg, &bindings.wrappers);
                Some(return_type.handle_c_to_rs_callback_arg(
                    quote! {#arg_name},
                    &bindings.handlers,
                    can_be_null(&handler.type_name, &arg.name),
                ))
            }
        })
        .filter(|t| !t.is_empty())
        .collect();

    let (wrapper_closure_args, fn_mut_args): (Vec<_>, Vec<_>) = handler
        .args
        .iter()
        .filter(|arg| arg.name != closure.name)
        .filter_map(|arg| {
            let return_type = ReturnType::new(arg, &bindings.wrappers);
            let nullable = can_be_null(&handler.type_name, &arg.name);
            let type_name = return_type.get_callback_arg_type(&bindings.handlers, nullable);
            (!type_name.is_empty()).then(|| (arg.as_ident(), type_name))
        })
        .unzip();
    let closure_args: Vec<_> = wrapper_closure_args
        .iter()
        .zip(&fn_mut_args)
        .map(|(name, ty)| quote! { #name: #ty })
        .collect();
    let mut log_field_names: Vec<_> = wrapper_closure_args
        .iter()
        .map(|name| quote! { format!("{} : {:?}", stringify!(#name), #name) })
        .collect();

    if log_field_names.is_empty() {
        log_field_names.push(quote! { "" });
    }

    handler.fn_mut_signature = quote! {
       FnMut(#(#fn_mut_args),*) -> #closure_return_type
    };

    let logger = returns_nothing(handler).then(|| {
        quote! {
            pub struct #logger_type_name;
            impl #closure_type_name for #logger_type_name {
                fn #handle_method_name(&mut self, #(#closure_args),*) {
                    log::info!("{}({}\n)",
                        stringify!(#handle_method_name),
                        [#(#log_field_names),*].join(", "),
                    );
                }
            }
        }
    });

    // Trampolines per handler, picked by arg_classifier:
    // - plain name: logs a panic and carries on (callbacks retained by C, e.g. on the conductor thread)
    // - `_catch`: stores the panic for the Rust wrapper to raise once C returns
    // - `_unwind` (`TypeFact::PanicsThrough` only): a plain call that lets the panic through at no cost
    // Both catching kinds return `fallback` to C after a panic
    let abi = if unwind {
        quote! { "C-unwind" }
    } else {
        quote! { "C" }
    };
    let return_type_str = closure_return_type.to_token_stream().to_string();
    // An action enum has a value that makes C deliver the message again
    let abort = bindings
        .enums
        .iter()
        .filter(|item| item.name.rsplit_once('_').map(|(name, _)| name) == return_type_str.strip_suffix("_t"))
        .flat_map(|item| &item.variants)
        .find(|variant| variant.ends_with("_ABORT"))
        .map(|variant| format_ident!("{variant}"));
    let fallback = match return_type_str.as_str() {
        _ if abort.is_some() => quote! { #closure_return_type::#abort },
        "()" => quote! { () },
        s if s.starts_with("* mut") => quote! { std::ptr::null_mut() },
        s if s.starts_with("* const") => quote! { std::ptr::null() },
        // ints and bools; a new enum return type fails to compile here and needs its own arm
        _ => quote! { Default::default() },
    };
    #[derive(Clone, Copy)]
    enum OnPanic {
        Log,
        Catch,
        Unwind,
    }
    let trampoline = |name: &Ident, bound: TokenStream, call: TokenStream, on_panic: OnPanic| {
        let once = name.to_string().contains("for_once_closure") || name.to_string().contains("for_borrowed_handler");
        let policy_generic = if once {
            quote! {}
        } else {
            quote! { , P: CallbackPolicy }
        };
        let (callback_access, access_doc) = if once {
            (
                quote! { let closure = unsafe { &mut *(#closure_name as *mut F) }; },
                quote! {
                    /// Borrowed callback: `clientd` is the caller's `&mut F` for this call only.
                    /// No `lock()`, `RefCell`, mutex or reference count. `poll`, `poll_fragments`
                    /// and other `_fn` methods use this form
                },
            )
        } else {
            (
                quote! { let mut state = unsafe { Handler::<F, P>::lock_raw(#closure_name) }; let closure: &mut F = &mut *state; },
                quote! {
                    /// `Handler` callback: every call takes `Handler::lock_raw`, a `RefCell` borrow
                    /// check or a `SharedHandler` mutex. Used by retained setters, close
                    /// notifications and non-poll methods that take a `Handler`. Polls never use it
                },
            )
        };
        // Inside the catch body, so a null `clientd` is logged instead of aborting the process
        let callback_access = quote! {
            #[cfg(debug_assertions)]
            if #closure_name.is_null() {
                panic!("closure should not be null")
            }
            #callback_access
        };
        let body = match on_panic {
            OnPanic::Log => quote! { log_panic(stringify!(#name), #fallback, || { #callback_access #call }) },
            OnPanic::Catch => quote! { catch_panic(#fallback, || { #callback_access #call }) },
            OnPanic::Unwind => quote! { #callback_access #call },
        };
        quote! {
            #[allow(dead_code)]
            #(#doc_comments)*
            ///
            #access_doc
            unsafe extern #abi fn #name<F: #bound #policy_generic>(
                #(#args),*
            ) -> #closure_return_type
            {
                #[cfg(feature = "extra-logging")]
                {
                    log::debug!("calling {}", stringify!(#name));
                }
                #[cfg(feature = "log-c-bindings")]
                log::debug!(
                    "{}({}\n)",
                    stringify!(#name),
                    [#(#arg_names_for_logging),*].join(", ")
                );
                #body
            }
        }
    };
    let handle_call = quote! { closure.#handle_method_name(#(#converted_args),*) };
    let once_call = quote! { closure(#(#converted_args),*) };
    let once_bound = quote! { FnMut(#(#fn_mut_args),*) -> #closure_return_type };
    let handle_bound = quote! { #closure_type_name };
    let mut trampolines = vec![];
    if !supplier {
        trampolines.push(trampoline(
            &fn_name,
            handle_bound.clone(),
            handle_call.clone(),
            OnPanic::Log,
        ));
    }
    let mut kinds = Vec::new();
    if unwind || is_sync_handler_type(&handler.type_name) {
        kinds.push(("_catch", OnPanic::Catch));
    }
    if unwind {
        kinds.push(("_unwind", OnPanic::Unwind));
    }
    for (suffix, on_panic) in kinds {
        let name = format_ident!("{}{}", fn_name, suffix);
        let once_name = format_ident!("{}{}", closure_fn_name, suffix);
        if !supplier {
            trampolines.push(trampoline(&name, handle_bound.clone(), handle_call.clone(), on_panic));
        }
        trampolines.push(trampoline(&once_name, once_bound.clone(), once_call.clone(), on_panic));
        if unwind {
            let direct_name = format_ident!("{}_callback_for_borrowed_handler{}", handler.type_name, suffix);
            trampolines.push(trampoline(
                &direct_name,
                handle_bound.clone(),
                handle_call.clone(),
                on_panic,
            ));
        }
    }
    let trampolines = quote! { #(#trampolines)* };

    // Lets a poll wrapper raise a panic its handler caught one level down (the fragment
    // assemblers catch their delegate's panic), at no cost to handlers that leave it false
    let native_poll_callback = if family::is_fragment_handler(&handler.type_name) {
        let native_type = format_ident!("{}", handler.type_name);
        quote! {
            #[doc(hidden)]
            fn native_poll_callback(&mut self) -> Option<NativePollCallback<'_, #native_type>> { None }
        }
    } else {
        quote! {}
    };
    let resume_const = if unwind {
        quote! {
            #[doc(hidden)]
            const RESUMES_CAUGHT_PANIC: bool = false;
        }
    } else {
        quote! {}
    };
    let resume_const_forward = if unwind {
        quote! { const RESUMES_CAUGHT_PANIC: bool = T::RESUMES_CAUGHT_PANIC; }
    } else {
        quote! {}
    };

    // The same callback trait serves the Archive. Only the client conductor
    // needs nonblocking dispatch through shared handlers.
    let client_error = handler.reports_errors();
    let client_dispatch = client_error.then(|| {
        quote! {
            #[doc(hidden)]
            fn on_client_error(&mut self, code: i32, message: &str) {
                self.#handle_method_name(code, message);
            }
        }
    });
    let shared_dispatch = client_error.then(|| {
        quote! {
            fn on_client_error(&mut self, code: i32, message: &str) {
                if let Some(mut inner) = P::try_lock::<T>(&self.inner) {
                    inner.on_client_error(code, message);
                }
            }
        }
    });
    // Polls borrow their callback and sends borrow their supplier. These traits get no `Handler`
    // impl, so no RefCell or Mutex can reach a per-message call
    let shared_handler_impl = if per_message {
        quote! {}
    } else {
        quote! {
            /// Pass a [`Handler`] clone to share a callback across registrations.
            impl<T: #closure_type_name, P: CallbackPolicy> #closure_type_name for Handler<T, P> {
                #resume_const_forward
                #shared_dispatch
                #[inline]
                fn #handle_method_name(&mut self, #(#closure_args),*) -> #closure_return_type {
                    let mut inner = self.lock();
                    inner.#handle_method_name(#(#wrapper_closure_args),*)
                }
            }
        }
    };

    quote! {
        #(#doc_comments)*
        ///
        ///
        /// _(note wrapper arguments are borrowed for the call only; copy out any fields, including strings, you use afterwards)_
        pub trait #closure_type_name {
            #resume_const
            #native_poll_callback
            #client_dispatch
            fn #handle_method_name(&mut self, #(#closure_args),*) -> #closure_return_type;
        }

        #logger

        /// Any closure with the matching signature can be a callback.
        /// Retained-callback methods allocate it in a [`SharedHandler`].
        /// The registering resource keeps that handler alive.
        impl<F: FnMut(#(#fn_mut_args),*) -> #closure_return_type> #closure_type_name for F {
            #[inline]
            fn #handle_method_name(&mut self, #(#closure_args),*) -> #closure_return_type {
                self(#(#wrapper_closure_args),*)
            }
        }

        #shared_handler_impl

        // `NoHandler` implements every generated callback trait so that
        // `Handlers::NONE` (= `None::<&Handler<NoHandler>>`) can pin the callback
        // generic at any call site. Its body is unreachable: the C side receives a
        // null callback + null clientd, so this method can never be invoked.
        impl #closure_type_name for NoHandler {
            fn #handle_method_name(&mut self, #(#closure_args),*) -> #closure_return_type {
                unreachable!("NoHandler is a None sentinel; its callback must never be invoked")
            }
        }

        #trampolines
    }
}

/// True if the only way to get this struct is as a callback argument. Such wrappers get no
/// `Clone` and no safe `From` from a pointer or struct value
///
/// Cloning a callback argument would copy its pointers and let the caller read
/// freed native storage. Only the reference may be cloned, so its lifetime
/// stays bounded by the callback. Safe conversions from raw pointers or copied
/// structs would defeat that restriction too.
///
/// A struct counts as callback only when all of these hold:
/// - some callback takes a pointer to it, e.g. `aeron_archive_recording_descriptor_t *`
/// - no C function hands one out, by return value or `**` out-param. Copy functions that need an
///   existing one as input, e.g. `aeron_publication_error_values_copy(dst, src)`, do not count
/// - no other struct keeps a pointer to it. Constructors such as
///   `AeronArchiveReplicationParams::new` call `.clone()` on those to keep them alive, and that
///   must stay a real `Clone`
fn is_callback_only(type_name: &str, wrappers: &BTreeMap<String, CWrapper>, handlers: &[CHandler]) -> bool {
    let points_to = |a: &Arg| a.is_any_pointer() && a.base_type() == type_name;
    let takes_existing = |a: &Arg| points_to(a) && !a.is_double_mut_pointer();
    let in_callback = handlers.iter().flat_map(|h| &h.args).any(takes_existing);
    let produced = wrappers.values().flat_map(|w| &w.methods).any(|m| {
        let outputs =
            points_to(&m.return_type) || m.arguments.iter().any(|a| points_to(a) && a.is_double_mut_pointer());
        outputs && !m.arguments.iter().any(takes_existing)
    });
    let held = wrappers.values().flat_map(|w| &w.fields).any(points_to);
    in_callback && !produced && !held
}

/// An opaque native object, reachable only through handles, that C passes to a retained
/// callback, which runs later on the conductor thread while the object's owning handle may be
/// in use on another thread. Shared handles are safe there; any other such handle may only use
/// [`FnFact::ConductorSafe`] functions when borrowed. Plain structs passed to callbacks are data
/// for the call, with no owning handle elsewhere
fn lent_to_conductor_callbacks(wrapper: &CWrapper, handlers: &[CHandler]) -> bool {
    let type_name = wrapper.type_name.as_str();
    wrapper.opaque
        && !handle_is_shared(type_name)
        && handlers
            .iter()
            .filter(|handler| !is_sync_handler_type(&handler.type_name))
            .flat_map(|handler| &handler.args)
            .any(|arg| arg.is_any_pointer() && !arg.is_double_mut_pointer() && arg.base_type() == type_name)
}

#[cfg(test)]
mod is_callback_only_tests {
    use super::*;

    fn arg(c_type: &str) -> Arg {
        Arg {
            name: "a".into(),
            c_type: c_type.into(),
            processing: ArgProcessing::Default,
        }
    }

    fn method(return_type: &str, arguments: &[&str]) -> Method {
        Method {
            fn_name: String::new(),
            struct_method_name: String::new(),
            return_type: arg(return_type),
            arguments: arguments.iter().map(|a| arg(a)).collect(),
            docs: BTreeSet::new(),
            variadic: false,
        }
    }

    fn handler(args: &[&str]) -> CHandler {
        CHandler {
            type_name: String::new(),
            args: args.iter().map(|a| arg(a)).collect(),
            return_type: arg("()"),
            docs: BTreeSet::new(),
            fn_mut_signature: quote! {},
        }
    }

    // one case per rule, modelled on the real Aeron structs
    #[test]
    fn applies_each_rule() {
        let wrapper = |fields: &[&str], methods: Vec<Method>| CWrapper {
            fields: fields.iter().map(|f| arg(f)).collect(),
            methods,
            ..Default::default()
        };
        let wrappers = BTreeMap::from([
            ("aeron_header_t".into(), wrapper(&[], vec![])),
            // a copy needs an existing value, so it does not hand out a new one
            (
                "aeron_publication_error_values_t".into(),
                wrapper(
                    &[],
                    vec![method(
                        "i32",
                        &[
                            "* mut * mut aeron_publication_error_values_t",
                            "* mut aeron_publication_error_values_t",
                        ],
                    )],
                ),
            ),
            (
                "aeron_image_t".into(),
                wrapper(&[], vec![method("* mut aeron_image_t", &["* mut aeron_t"])]),
            ),
            (
                "aeron_counter_t".into(),
                wrapper(&[], vec![method("i32", &["* mut * mut aeron_counter_t"])]),
            ),
            ("aeron_archive_encoded_credentials_t".into(), wrapper(&[], vec![])),
            (
                "aeron_archive_replication_params_t".into(),
                wrapper(&["* mut aeron_archive_encoded_credentials_t"], vec![]),
            ),
        ]);
        let handlers = [
            handler(&[
                "* mut aeron_header_t",
                "* mut aeron_publication_error_values_t",
                "* mut aeron_image_t",
            ]),
            handler(&["* mut aeron_counter_t", "* mut aeron_archive_encoded_credentials_t"]),
        ];
        let callback_only = |t| is_callback_only(t, &wrappers, &handlers);

        assert!(callback_only("aeron_header_t"));
        assert!(callback_only("aeron_publication_error_values_t"));
        assert!(!callback_only("aeron_image_t"), "returned by a function");
        assert!(!callback_only("aeron_counter_t"), "written to a `**` out-param");
        assert!(
            !callback_only("aeron_archive_encoded_credentials_t"),
            "held by another struct"
        );
        assert!(
            !callback_only("aeron_archive_replication_params_t"),
            "not a callback argument"
        );
    }
}

fn generate_debug_fields(
    wrapper: &CWrapper,
    wrappers: &BTreeMap<String, CWrapper>,
    fields: &[TokenStream],
    methods: &[ImplItem],
) -> Vec<TokenStream> {
    // A terminal native poll can free the allocation before Rust drops its wrapper.
    if handle_is_consumed_by_poll(&wrapper.type_name) {
        return vec![];
    }

    // Only inspect mutable native text on a local handle, within this formatting call.
    let local = !handle_is_shared(&wrapper.type_name);
    let field_impl: syn::ItemImpl = syn::parse2(quote! { impl Placeholder { #(#fields)* } }).expect("generated fields");
    let getters: BTreeMap<_, _> = field_impl
        .items
        .iter()
        .chain(methods)
        .filter_map(|item| match item {
            // Not there without the `internals` feature
            ImplItem::Fn(method) if method.attrs.iter().any(|attr| attr.path().is_ident("cfg")) => None,
            ImplItem::Fn(method) if method.sig.inputs.len() == 1 && method.sig.receiver().is_some() => {
                let ident = &method.sig.ident;
                if matches!(method.sig.safety, syn::Safety::Default) {
                    Some((ident.to_string(), quote! { self.#ident() }))
                } else {
                    None
                }
            }
            _ => None,
        })
        .collect();
    let mut result = vec![];
    // Debug output ends up in logs, so text and bytes that can hold secrets are never read
    let is_secret = |name: &str| {
        ["credential", "password", "secret", "challenge"]
            .iter()
            .any(|word| wrapper.type_name.contains(word) || name.contains(word))
    };
    // The text is that of the last response, which any other call can replace
    let polls = wrapper.methods.iter().any(|method| method.struct_method_name == "poll");
    for field in &wrapper.fields {
        let text = field.is_c_string_any();
        let value = !field.is_any_pointer()
            && (field.is_primitive() || field.is_byte_array() || wrappers.contains_key(&field.c_type));
        let name = &field.name;
        if (text || field.is_byte_array()) && is_secret(name) {
            result.push(quote! { .field(#name, &"<redacted>") });
        } else if (text || value)
            && let Some(getter) = getters.get(name)
        {
            result.push(quote! { .field(#name, &#getter) });
        } else if text
            && !polls
            && let Some(getter) = getters.get(&format!("{name}_owned"))
        {
            result.push(quote! { .field(#name, &#getter) });
        }
    }
    for method in &wrapper.methods {
        let name = &method.struct_method_name;
        let getter = if method.arguments.len() == 1 && method.return_type.is_c_string_any() {
            name.clone()
        } else if name == "constants" {
            format!("get_{name}")
        } else {
            continue;
        };
        if method.return_type.is_c_string_any() && is_secret(name) {
            result.push(quote! { .field(#name, &"<redacted>") });
        } else if let Some(getter) = getters.get(&getter) {
            result.push(quote! { .field(#name, &#getter) });
        } else if local && method.return_type.is_c_string_any() && getters.contains_key(&format!("{name}_owned")) {
            let native = format_ident!("{}", method.fn_name);
            let view = ReturnType::new(&method.return_type, wrappers).handle_c_to_rs_return(quote! { result }, false);
            result.push(quote! {
                .field(#name, &{
                    let result = unsafe { #native(self.get_inner()) };
                    #view
                })
            });
        }
    }
    result
}

fn is_driver_public(name: &str, client: &CBinding) -> bool {
    !family::is_aeron(name) || client.wrappers.contains_key(name) || type_has(name, TypeFact::DriverPublic)
}

/// Marks the types that the media driver runs: its agents, the proxies that queue commands to them,
/// and the endpoints, publications, images, buffers and strategies. Their C functions free, store
/// across threads or trust what they are given as the driver's own threads built it (a proxy keeps
/// borrowed pointers, `on_free_log_buffer` frees its command's, `on_add_send_destination` reads past
/// its command, a zeroed endpoint has no transport), so every method that calls one is `unsafe`
pub(crate) fn mark_driver_internals(driver: &mut CBinding, client: &CBinding) {
    for wrapper in driver.wrappers.values_mut() {
        wrapper.driver_internal = !is_driver_public(&wrapper.type_name, client);
    }
}

/// Generate the driver against the same target's client. The driver headers also include the
/// implementation of the agents, their queues and their callbacks. Only the public surface
/// and the client need callable wrappers. Keep the full type graph for ownership analysis.
pub fn generate_driver_wrappers(
    driver: &mut CBinding,
    client: &CBinding,
    filter: fn(&str) -> bool,
    api: &crate::Api,
) -> TokenStream {
    let public = |name: &str| is_driver_public(name, client);
    mark_driver_internals(driver, client);
    // Some internal calls attach to a client type by their first argument. They
    // still require e.g. a live conductor and must not become client methods.
    let internal: BTreeSet<_> = driver.wrappers.keys().filter(|name| !public(name)).cloned().collect();
    let mut referenced = BTreeSet::new();
    let mut pointers = BTreeSet::new();
    for wrapper in driver.wrappers.values_mut().filter(|w| public(&w.type_name)) {
        wrapper.methods.retain(|m| {
            !m.arguments
                .iter()
                .chain([&m.return_type])
                .any(|arg| internal.contains(arg.base_type()))
        });
        let private = wrapper.has(TypeFact::PrivateFields);
        for arg in wrapper
            .fields
            .iter()
            .filter(|_| !private)
            .chain(wrapper.methods.iter().flat_map(|m| &m.arguments))
        {
            referenced.insert(arg.base_type().to_owned());
            if arg.is_any_pointer() {
                pointers.insert(arg.base_type().to_owned());
            }
        }
    }
    driver
        .handlers
        .retain(|h| referenced.contains(&h.type_name) || client.handlers.iter().any(|c| c.type_name == h.type_name));
    for arg in driver.handlers.iter().flat_map(|h| &h.args) {
        referenced.insert(arg.base_type().to_owned());
        if arg.is_any_pointer() {
            pointers.insert(arg.base_type().to_owned());
        }
    }
    let surface = |name: &str| {
        if public(name) {
            DriverSurface::Public
        } else if referenced.contains(name) {
            DriverSurface::Opaque {
                pointer: pointers.contains(name),
            }
        } else {
            DriverSurface::AllocationTests
        }
    };
    crate::generate_component(driver, filter, surface, api)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DriverSurface {
    Public,
    Opaque { pointer: bool },
    AllocationTests,
}

pub fn generate_rust_code(
    wrapper: &CWrapper,
    wrappers: &BTreeMap<String, CWrapper>,
    include_common_code: bool,
    include_clippy: bool,
    include_aeron_client_registering_resource_t: bool,
    closure_handlers: &Vec<CHandler>,
    constants: &[Arg],
) -> TokenStream {
    generate_wrapper(
        &|_| DriverSurface::Public,
        wrapper,
        wrappers,
        include_common_code,
        include_clippy,
        include_aeron_client_registering_resource_t,
        closure_handlers,
        constants,
    )
}

pub(crate) fn generate_wrapper(
    surface_of: &dyn Fn(&str) -> DriverSurface,
    wrapper: &CWrapper,
    wrappers: &BTreeMap<String, CWrapper>,
    include_common_code: bool,
    include_clippy: bool,
    include_aeron_client_registering_resource_t: bool,
    closure_handlers: &Vec<CHandler>,
    constants: &[Arg],
) -> TokenStream {
    let surface = surface_of(&wrapper.type_name);
    let class_name = Ident::new(&wrapper.class_name, proc_macro2::Span::call_site());
    let type_name = Ident::new(&wrapper.type_name, proc_macro2::Span::call_site());

    let aliases: Vec<_> = wrappers
        .values()
        .filter(|w| !wrapper.native_type.is_empty() && w.native_type == wrapper.native_type)
        .collect();
    let policy = if owner_is_shared(&wrapper.type_name) || aliases.iter().any(|w| owner_is_shared(&w.type_name)) {
        quote! { SharedResource }
    } else {
        quote! { LocalResource }
    };
    let emits_policy = aliases.iter().all(|w| w.type_name >= wrapper.type_name);
    let pointer_storage =
        if wrapper.caches_owned_value_pointer() && aliases.iter().all(|alias| alias.caches_owned_value_pointer()) {
            quote! { CachedPointer<Self> }
        } else {
            quote! { ReloadPointer }
        };
    let native_policy = if emits_policy {
        quote! {
            unsafe impl NativeResource for #type_name {
                type Policy = #policy;
                type Pointer = #pointer_storage;
            }
        }
    } else {
        quote! {}
    };
    let owner_storage = if handle_has_stable_pointer(&wrapper.type_name) {
        quote! { LiveCResource<#type_name> }
    } else {
        quote! { CResource<#type_name> }
    };
    let handle_impls = quote! { impl_resource_handle!(#class_name, #type_name, #owner_storage); };
    let visibility = if surface == DriverSurface::Public {
        quote! { pub }
    } else {
        quote! { pub(super) }
    };
    let from_ptr = if wrapper.skipped_methods.contains("from_ptr") {
        quote! {}
    } else {
        let contract = if surface != DriverSurface::Public {
            "The pointer must be non-null for storage in `NonNull`. This opaque view never dereferences it."
        } else if handle_is_consumed_by_poll(&wrapper.type_name) {
            "Supply a non-null, aligned pointer to a live request and stop using every alias when polling consumes it. Prefer the owning request returned by the asynchronous operation."
        } else {
            "Supply a non-null, aligned pointer to a live object and keep it and its parents alive for every use, since the wrapper borrows the allocation. Prefer the owning handle's `as_ref` for a bounded borrow."
        };
        quote! {
            /// Borrow a native pointer without taking ownership.
            /// # Safety
            #[doc = #contract]
            #[inline]
            #visibility unsafe fn from_ptr(ptr: *mut #type_name) -> #class_name<Borrowed<#type_name>> {
                #class_name { inner: unsafe { Borrowed::new_unchecked(ptr) },  }
            }
        }
    };

    if surface != DriverSurface::Public {
        // A public field can return an opaque record, e.g. the conductor. No calls into
        // the agent are exposed. Other records exist only for their allocation tests.
        let tests = wrapper.generate_allocation_test(wrappers);
        let test_only = surface == DriverSurface::AllocationTests;
        if test_only && tests.is_empty() {
            return native_policy;
        }
        let visibility = (!test_only).then(|| quote! { pub });
        let constructors = wrapper.zeroed_constructors(wrappers, true);
        let default = (wrapper.has_default_method() && wrapper.zeroed_is_valid(wrappers)).then(|| {
            quote! {
                #[cfg(test)]
                impl Default for #class_name {
                    fn default() -> Self { Self::new_zeroed_on_heap() }
                }
            }
        });
        let test_support = (!tests.is_empty()).then(|| {
            quote! {
                #[cfg(test)]
                impl #class_name { #constructors }
                #default
                #tests
            }
        });
        let borrow = matches!(surface, DriverSurface::Opaque { pointer: true, .. })
            .then(|| quote! { impl #class_name { #from_ptr } });
        let module = format_ident!("{}_storage", type_name);
        let test_gate = test_only.then(|| quote! { #[cfg(test)] });
        let import = (!test_only).then(|| quote! { use #module::#class_name; });
        // A typedef can share its native type with a public record. Emit its policy
        // outside the test gate so every alias gets the same storage policy.
        return quote! {
            #native_policy
            #test_gate
            mod #module {
                use super::*;
                #[derive(Debug)]
                #visibility struct #class_name<S: ResourceStorage<#type_name> = #owner_storage> {
                    inner: S,
                }
                #borrow
                #test_support
                #handle_impls
            }
            #import
        };
    }
    let mut ref_getters = vec![];

    let (retaining_methods, generated_methods): (Vec<_>, Vec<_>) = wrapper
        .generate_methods(wrappers, closure_handlers, &mut ref_getters)
        .into_iter()
        .partition(|method| method.retains_callback);
    let retaining_methods = retaining_methods.into_iter().map(|method| method.tokens).collect_vec();
    let (owner_thread_methods, generated_methods): (Vec<_>, Vec<_>) = generated_methods
        .into_iter()
        .partition(|method| method.owner_thread_only);
    let owner_thread_methods = owner_thread_methods
        .into_iter()
        .map(|method| method.tokens)
        .collect_vec();
    let generated_methods = generated_methods.into_iter().map(|method| method.tokens).collect_vec();
    // Associated functions stay on the default handle so `Aeron::nano_clock()`
    // does not need a storage type argument. Receiver methods work on all storage,
    // except those that must not run on the conductor thread, which need `OwnerThread`
    let method_impl: syn::ItemImpl =
        syn::parse2(quote! { impl Placeholder { #(#generated_methods)* } }).expect("generated methods");
    let (static_methods, methods): (Vec<_>, Vec<_>) = method_impl
        .items
        .into_iter()
        .partition(|item| matches!(item, syn::ImplItem::Fn(method) if method.sig.receiver().is_none()));
    let tests = wrapper.generate_allocation_test(wrappers);
    let constructor = if crate::convenience::is_descriptor_poller(wrapper) {
        vec![]
    } else {
        wrapper.generate_constructor(wrappers)
    };
    let convenience_methods = crate::convenience::generate(wrapper, wrappers, constants);

    let async_impls = if family::is_async_request(&wrapper.type_name) {
        let new_method = wrapper.methods.iter().find(|m| m.fn_name == wrapper.without_name);

        if let Some(new_method) = new_method {
            let main_type = &wrapper.type_name.replace("_async_", "_").replace("_add_", "_");
            let main = get_possible_wrappers(main_type)
                .iter()
                .filter_map(|f| wrappers.get(f))
                .next()
                .expect(&format!("failed to find main type {}", main_type));

            let poll_method = main
                .methods
                .iter()
                .find(|m| m.fn_name == format!("{}_poll", wrapper.without_name))
                .unwrap();

            let main_class_name = format_ident!("{}", main.class_name);
            let main_native_type = format_ident!("{}", main.type_name);
            let async_class_name = format_ident!("{}", wrapper.class_name);
            let poll_method_name = format_ident!("{}_poll", wrapper.without_name);
            let new_method_name = format_ident!("{}", new_method.fn_name);

            let client_arg = &new_method.arguments[1];
            let client_class = &wrappers[client_arg.base_type()];
            let client_type = format_ident!("{}", client_class.class_name);
            // The C name without the prefix of its parent, or of what it makes: a context's
            // `aeron_archive_async_connect` is `async_connect`
            let method_name = [&client_class.without_name, &main.without_name]
                .iter()
                .find_map(|prefix| new_method.fn_name.strip_prefix(&format!("{prefix}_")))
                .unwrap_or(&new_method.fn_name);
            let client_type_method_name = format_ident!("{method_name}");
            let client_type_method_name_without_async = format_ident!("{}", method_name.replace("async_", ""));
            // A context owner (archive connect) holds the client in C, set through
            // `set_aeron`, rather than as a Rust dependency of the poller.
            let owner_client_fallback = if client_class
                .methods
                .iter()
                .any(|m| m.fn_name == format!("{}_get_aeron", client_class.without_name))
            {
                quote! {
                    .or_else(|| {
                        self.inner
                            .get_handle_dependency::<#client_type>()
                            .and_then(|owner| {
                                let client = owner.get_aeron()?.get_inner();
                                owner.inner.get_handle_dependency_matching::<Aeron>(client)
                            })
                            .filter(|aeron| !aeron.get_inner().is_null())
                    })
                }
            } else {
                quote! {}
            };

            // Both calls write the new handle through their first argument.
            let arguments = |method: &Method| {
                let mut call = vec![quote! { ctx_field }];
                let mut params = Vec::new();
                let mut inputs = Vec::new();
                let mut generics = Vec::new();
                for arg in method.arguments.iter().skip(1) {
                    let name = arg.as_ident();
                    let conversion = ReturnType::new(arg, wrappers);
                    generics.extend(conversion.method_generics_for_where(true, owner_is_shared(&wrapper.type_name)));
                    let value = conversion.handle_rs_to_c_return(quote! { #name }, false);
                    if !value.is_empty() {
                        call.push(value);
                    }
                    let ty = conversion.get_new_return_type(true);
                    if !ty.is_empty() {
                        params.push(quote! { #name: #ty });
                        inputs.push((
                            name,
                            matches!(arg.processing, ArgProcessing::Handler(_)) && !arg.is_mut_pointer(),
                        ));
                    }
                }
                let bounds = (!generics.is_empty()).then(|| quote! { <#(#generics),*> });
                (call, params, bounds, inputs)
            };
            let (init_args, new_args, where_clause_main, _) = arguments(poll_method);
            let (async_init_args, async_new_args, where_clause_async, inputs) = arguments(new_method);
            let async_log_expr_tokens = CWrapper::generate_arg_logging(&new_method.arguments, &async_init_args);
            let client_var = client_arg.as_ident();
            let registration_client = if handle_is_archive_context(&client_class.type_name) {
                quote! { &self.retained_aeron()? }
            } else {
                quote! { self }
            };

            let mut async_handler_deps: Vec<TokenStream> =
                CWrapper::handler_dependency_registrations(&new_method.arguments);

            let async_new_args_for_client = &async_new_args[1..];
            let async_new_args_name_only = inputs.iter().skip(1).map(|(name, _)| name).collect_vec();
            let mut plain_args = Vec::new();
            let mut plain_calls = Vec::new();
            for (param, (name, handler)) in async_new_args_for_client.iter().zip(&inputs[1..]) {
                if *handler {
                    // The conductor can call a handler even after the poller drops.
                    // Keep it on the client too. The plain registration omits it.
                    async_handler_deps.push(quote! {
                        if let Some(__handler) = #name {
                            if let Some(__client_inner) = #client_var.inner.as_owned() {
                                __client_inner.add_dependency(__handler.clone());
                            }
                        }
                    });
                    plain_calls.push(quote! { Handlers::NONE });
                } else {
                    plain_args.push(param);
                    plain_calls.push(quote! { #name });
                }
            }
            let has_handlers = plain_args.len() != async_new_args_for_client.len();
            let plain_async_docs = if handle_is_archive_context(&client_class.type_name) {
                quote! {
                    /// Start an archive connection on the client set with `set_aeron`, and call `poll`
                    /// on the result until it has the archive. After a reconnect, set the new client
                    /// first.
                    ///
                    /// Cost: it waits for one round trip to the media driver, at most for the driver
                    /// timeout. A client from [`AeronContext::with_idle_strategy`] with a shorter sleep
                    /// makes it faster.
                    ///
                    /// Aeron copies this context's handler pointers during this call, so replacing
                    /// a handler afterwards does not affect this connection.
                }
            } else {
                quote! {
                    /// Start a registration without waiting, and call `poll` on the result until it is
                    /// ready.
                }
            };
            let async_registration = quote! {
                #plain_async_docs
                #[inline]
                pub fn #client_type_method_name(
                    &self, #(#plain_args),*
                ) -> Result<#async_class_name, AeronCError> {
                    #async_class_name::new(self, #(#plain_calls),*)
                }
            };
            let async_registration = if has_handlers {
                let with_handlers = format_ident!("{client_type_method_name}_with_handlers");
                let with_handlers_doc = format!(
                    " [`Self::{client_type_method_name}`] with image callbacks: pass `Handlers::NONE` for one you do not need. They run on the client conductor thread, once per image event."
                );
                quote! {
                    #async_registration

                    #[doc = #with_handlers_doc]
                    ///
                    /// The client keeps each handler alive until the client itself closes, because
                    /// the conductor can call it after the subscription closes. Reuse one handler
                    /// if you subscribe often.
                    #[inline]
                    pub fn #with_handlers #where_clause_async(
                        &self, #(#async_new_args_for_client),*
                    ) -> Result<#async_class_name, AeronCError> {
                        #async_class_name::new(self, #(#async_new_args_name_only),*)
                    }
                }
            } else {
                async_registration
            };
            let waiting = if handle_is_archive_context(&client_class.type_name) {
                quote! {
                    /// It gives up after `timeout`, or after the context's message timeout if that is
                    /// shorter, but not while the media driver answers its first request: only the driver
                    /// timeout ends that wait. The message and driver timeouts are 10 seconds by default.
                    /// To wait longer for an Archive that is starting, raise the message timeout with
                    /// [`Self::set_message_timeout`].
                    ///
                    /// Invoker clients run their conductor on this thread between attempts.
                }
            } else {
                quote! {
                    /// Wait for registration using exponential backoff. Submission,
                    /// retries and polling share one timeout. Invoker clients run
                    /// their conductor on this thread between attempts.
                }
            };
            let blocking_registration = quote! {
                let mut idle = BackoffIdleStrategy::new();
                let mut wait = RegistrationWait::new(timeout, &mut idle);
                wait.register(
                    #registration_client,
                    || #async_class_name::new(self, #(#async_new_args_name_only),*),
                    #async_class_name::poll,
                )
            };
            let answers = if handle_is_archive_context(&client_class.type_name) {
                "the Archive answers"
            } else {
                "the media driver answers, at most for `timeout`"
            };
            let blocks =
                |asynchronous: &str| blocks_doc(answers, &format!("[`Self::{asynchronous}`] and poll the result"));
            let plain_blocks = blocks(&client_type_method_name.to_string());
            let plain_blocking_registration = if has_handlers {
                let with_handlers = format_ident!("{}_with_handlers", client_type_method_name_without_async);
                let handlers_block = blocks(&format!("{client_type_method_name}_with_handlers"));
                let with_handlers_doc = format!(
                    " [`Self::{client_type_method_name_without_async}`] with image callbacks: pass `Handlers::NONE` for one you do not need. They run on the client conductor thread, once per image event."
                );
                quote! {
                    #[doc = #plain_blocks]
                    ///
                    /// Wait for registration using exponential backoff, with no image
                    /// callbacks. Submission, retries and polling share one timeout.
                    /// Invoker clients run their conductor on this thread between attempts.
                    /// Use the `_with_handlers` form to be told when images come and go.
                    #[inline]
                    pub fn #client_type_method_name_without_async(
                        &self, #(#plain_args,)* timeout: std::time::Duration,
                    ) -> Result<#main_class_name, AeronCError> {
                        self.#with_handlers(#(#plain_calls,)* timeout)
                    }

                    #[doc = #handlers_block]
                    ///
                    #[doc = #with_handlers_doc]
                    #[inline]
                    pub fn #with_handlers #where_clause_async(
                        &self, #(#async_new_args_for_client,)* timeout: std::time::Duration,
                    ) -> Result<#main_class_name, AeronCError> {
                        #blocking_registration
                    }
                }
            } else {
                quote! {
                    #[doc = #plain_blocks]
                    ///
                    #waiting
                    #[inline]
                    pub fn #client_type_method_name_without_async #where_clause_async(
                        &self, #(#async_new_args_for_client,)* timeout: std::time::Duration,
                    ) -> Result<#main_class_name, AeronCError> {
                        #blocking_registration
                    }
                }
            };

            // Generate logging for poll method arguments (as token stream)
            let poll_log_expr_tokens = CWrapper::generate_arg_logging(&poll_method.arguments, &init_args);

            let close_cleanup = if let Some(close_method) = main.get_close_method() {
                let close_fn = format_ident!("{}", close_method.fn_name);
                // Aeron C close functions take optional notification callbacks and a clientd
                // pointer. `Default::default()` fills every arg beyond the resource pointer and
                // infers to `None` or `null_mut()`
                let extra_args: Vec<TokenStream> = close_method
                    .arguments
                    .iter()
                    .skip(1)
                    .map(|_| quote! { Default::default() })
                    .collect();
                quote! {
                    Some(Box::new(move |ptr| unsafe {
                        #close_fn(*ptr, #(#extra_args),*)
                    }))
                }
            } else {
                quote! { None }
            };

            // Safety: `poll()` calls `ManagedCResource::mark_resource_released()` on every terminal
            // outcome, which nulls the stored pointer, and `close_shared()` runs the cleanup closure
            // only for a non-null pointer. After `poll()` returns `Ok(Some(_))` or C's error, neither
            // `Drop` nor `.cancel()` calls cancel on the consumed pointer
            let cancel_method_name = format!("{}_cancel", new_method.fn_name);
            let cancel = client_class
                .methods
                .iter()
                .find(|m| m.fn_name == cancel_method_name)
                .map(|method| (method, &client_var));
            let async_new_cleanup_tokens = if let Some((_, client)) = &cancel {
                quote! { Some(Self::cancel_cleanup(#client)) }
            } else {
                quote! { None }
            };
            // Only poll() may consume a registration. It also transfers parents
            // and invalidates every alias of the native async allocation.
            let main_constructor_visibility = quote! { pub(crate) };
            let transfer_dependencies = if handle_is_archive_context(&client_class.type_name) {
                quote! { result.inner.take_dependencies_from(&self.inner); }
            } else {
                quote! { result.inner.copy_dependencies_from(&self.inner); }
            };

            let cancel_method_impl = if let Some((method, _)) = cancel {
                let cancel_fn = format_ident!("{}", method.fn_name);
                quote! {
                    fn cancel_cleanup(client: &#client_type) -> CleanupBox<#type_name> {
                        let client = client.clone();
                        // SAFETY: the client stays alive and cleanup runs only for an unconsumed request.
                        Box::new(move |ptr| unsafe {
                            log::info!(
                                "auto-cancelling {} (poll() was never resolved before drop/cancel) to avoid leaking the pending Aeron registration",
                                stringify!(#async_class_name)
                            );
                            #cancel_fn(client.get_inner(), *ptr)
                        })
                    }

                    #[doc = r"Cancels this operation and releases the pending Aeron registration."]
                    #[doc = r"Dropping an unresolved poller also cancels it."]
                    #[doc = r""]
                    #[doc = r"Does nothing after `poll()` returns `Ok(Some(_))`, or an error from C."]
                    #[doc = r"At that point Aeron has consumed the C struct and no registration"]
                    #[doc = r"remains pending."]
                    #[doc = r""]
                    #[doc = r"Do not call it while a `poll()` of this operation runs: both free the C struct."]
                    #[inline]
                    pub fn cancel(&self) -> Result<(), AeronCError> {
                        self.inner.owner().close_shared()
                    }
                }
            } else {
                quote! {}
            };

            let async_constructor = (!wrapper.replaced_functions.contains(&new_method.fn_name)).then(|| {
                quote! {
                    #[inline]
                    pub(crate) fn new #where_clause_async (#(#async_new_args),*) -> Result<Self, AeronCError> {
                        let resource_async = ManagedCResource::<#type_name>::new(
                            move |ctx_field| unsafe {
                                #[cfg(feature = "log-c-bindings")]
                                {
                                    let log_args = #async_log_expr_tokens;
                                    log::info!("{}({})", stringify!(#new_method_name), log_args);
                                }
                                #new_method_name(#(#async_init_args),*)
                            },
                            #async_new_cleanup_tokens,
                            false,
                        )?;
                        let result = Self {
                            inner: CResource::new(ResourceRef::new(resource_async)).into(),
                        };
                        result.inner.add_handle_dependency(#client_var);
                        // Retained callbacks (e.g. image lifecycle handlers) are stored by
                        // the C client; the dependency clones below are propagated to the
                        // final resource when poll() succeeds, keeping them alive until it
                        // closes.
                        #(#async_handler_deps)*
                        Ok(result)
                    }
                }
            });

            let poll_blocks = blocks_doc("the operation finishes, at most for `timeout`", "[`Self::poll`]");
            quote! {
            impl #main_class_name {
                #[inline]
                #main_constructor_visibility fn new #where_clause_main (#(#new_args),*) -> Result<Self, AeronCError> {
                    let resource = ManagedCResource::<#main_native_type>::new(
                        move |ctx_field| unsafe {
                            #[cfg(feature = "log-c-bindings")]
                            {
                                let log_args = #poll_log_expr_tokens;
                                log::info!("{}({})", stringify!(#poll_method_name), log_args);
                            }
                            #poll_method_name(#(#init_args),*)
                        },
                        #close_cleanup,
                        false,
                    )?;
                    Ok(Self {
                        inner: CResource::new(ResourceRef::new(resource)).into(),
                    })
                }
            }

            impl #client_type {
                #async_registration
                #plain_blocking_registration
            }

            impl #async_class_name {
                #async_constructor

                /// Check once whether the operation finished: the result, or `None` while it is
                /// pending. Poll it from one place at a time, because the last poll frees the C
                /// struct. Do not poll it from a callback that runs inside its own poll, such as
                /// an archive credentials supplier.
                #[inline]
                pub fn poll(&self) -> Result<Option<#main_class_name>, AeronCError> {
                    if let Some(inner) = self.inner.as_owned() {
                        if inner.is_resource_released() || inner.get().is_null() {
                            return Ok(None);
                        }
                    }

                    let mut result = #main_class_name::new(self);
                    if let Ok(result) = &mut result {
                        #transfer_dependencies
                    }

                    match result {
                        Ok(result) => {
                            if let Some(inner) = self.inner.as_owned() {
                                inner.mark_resource_released();
                            }
                            Ok(Some(result))
                        }
                        Err(e) if e.code == 0 => {
                          Ok(None) // try again
                        }
                        Err(e) => {
                            if let Some(inner) = self.inner.as_owned() {
                                inner.mark_resource_released();
                            }
                            Err(e)
                        }
                    }
                }

                #cancel_method_impl

                #[doc = #poll_blocks]
                ///
                /// Wait with exponential backoff, driving an invoker conductor
                /// when needed. It polls at least once, also with a zero timeout.
                /// A local timeout leaves the poller pending.
                #[inline]
                pub fn poll_blocking(&self, timeout: std::time::Duration) -> Result<#main_class_name, AeronCError> {
                    let mut idle = BackoffIdleStrategy::new();
                    let mut wait = RegistrationWait::new(timeout, &mut idle);
                    let invoker = self.agent_invoker_client();
                    wait.wait(invoker.as_ref(), || self.poll())
                }

                #[doc = r"The client a blocking poll must drive, as nothing else runs its agent-invoker conductor."]
                #[inline]
                fn agent_invoker_client(&self) -> Option<Aeron> {
                    self.inner
                        .get_handle_dependency::<Aeron>()
                        #owner_client_fallback
                        .filter(Aeron::uses_agent_invoker)
                }
            }
                        }
        } else {
            quote! {}
        }
    } else {
        quote! {}
    };

    let mut additional_impls = vec![];

    if let Some(close_method) = wrapper.get_close_method() {
        let close_deferred_if_shared = wrapper.has(TypeFact::OwnsChildren);
        let skip_generated_close =
            wrapper.methods.iter().any(|m| m.fn_name.contains("_init")) && !close_deferred_if_shared;
        if !skip_generated_close {
            let close_fn = format_ident!("{}", close_method.fn_name);
            let close_resource_call = quote! { self.inner.close_resource_deferred_if_shared() };

            // Consuming close(self) runs the FFI close through the shared ManagedCResource state,
            // then drops this handle. The cleanup closure is taken once across all clones
            if close_deferred_if_shared {
                additional_impls.push(quote! {
                    impl #class_name {
                        /// Releases this handle and closes the C client **once the last reference drops**.
                        ///
                        /// The C client owns and frees every child resource (publications,
                        /// subscriptions, counters) when it closes, so while children or clones
                        /// are alive this is deferred, equivalent to `drop`, and the surviving
                        /// handles remain usable. The C close runs when the final
                        /// reference (child or clone) is released.
                        pub fn close(self) -> Result<(), AeronCError> {
                            let result = #close_resource_call;
                            // Drop this handle (decrements Rc, releases deps).
                            drop(self);
                            result
                        }

                        /// Closes the C client **immediately**, even if children or clones are alive.
                        ///
                        /// # Safety
                        /// Ensure no surviving child or clone accesses the freed resources,
                        /// even through `Drop`, which can free them again. Use [`Self::close`]
                        /// to defer cleanup until the last owner drops.
                        pub unsafe fn close_now(self) -> Result<(), AeronCError> {
                            let result = self.inner.close_resource();
                            drop(self);
                            result
                        }
                    }
                });
            } else {
                additional_impls.push(quote! {
                    impl #class_name {
                        /// Releases this handle. Native cleanup waits for the last owning clone
                        /// when the resource can be retained by another handle.
                        pub fn close(self) -> Result<(), AeronCError> {
                            let result = #close_resource_call;
                            // Drop this handle (decrements Rc, releases deps).
                            drop(self);
                            result
                        }
                    }
                });
            }

            let close_has_notification_handler = !close_deferred_if_shared
                && close_method
                    .arguments
                    .iter()
                    .any(|arg| matches!(arg.processing, ArgProcessing::Handler(_)))
                && close_method.arguments.iter().any(|arg| arg.is_c_void());

            if close_has_notification_handler {
                additional_impls.push(quote! {
                    impl #class_name {
                        /// Like [`Self::close`], but calls `on_close_complete` from the conductor once
                        /// the close finishes. Returns an error unless this is the last owning handle.
                        /// The client keeps the `SharedHandler` alive until the client drops.
                        ///
                        /// If the client has already closed, for example because its driver stopped,
                        /// the handler runs on this thread before the call returns. If the client
                        /// closes before its conductor gets to this close, the handler runs when
                        /// the client drops. So use a timeout when you wait for the handler.
                        pub fn close_with_handler<AeronNotificationHandlerImpl: AeronNotificationCallback + Send + 'static>(
                            self,
                            on_close_complete: Option<&SharedHandler<AeronNotificationHandlerImpl>>,
                        ) -> Result<(), AeronCError> {
                            if let Some(owner) = self.inner.as_owned() {
                                if ResourceRef::strong_count(owner) > 1 {
                                    return Err(AeronCError::with_message(-1, "close_with_handler requires the last owning handle"));
                                }
                                if let Some(handler) = on_close_complete {
                                    if let Some(client) = self.inner.get_handle_dependency::<Aeron>() {
                                        if let Some(client_owner) = client.inner.as_owned() {
                                            client_owner.add_dependency(handler.clone());
                                        }
                                    }
                                }
                            }
                            // A client that closes also closes its handles, and C then ignores the handler
                            let already_closed = self.is_closed();
                            let result = self.inner.close_resource_with(move |ptr| unsafe {
                                #close_fn(
                                    *ptr,
                                    {
                                        let callback: aeron_notification_t = if on_close_complete.is_none() {
                                            None
                                        } else {
                                            Some(aeron_notification_t_callback::<AeronNotificationHandlerImpl, SharedCallback>)
                                        };
                                        callback
                                    },
                                    on_close_complete
                                        .map(|m| m.as_raw())
                                        .unwrap_or_else(|| std::ptr::null_mut()),
                                )
                            });
                            drop(self);
                            if already_closed && result.is_ok() {
                                if let Some(handler) = on_close_complete {
                                    handler.lock().handle_aeron_notification();
                                }
                            }
                            result
                        }
                    }
                });
            }
        }
    }

    let common_code = if !include_common_code {
        quote! {}
    } else {
        // common.rs also compiles inside this crate, where its doc examples name this crate. In
        // ergo-aeron they must name ergo-aeron, which a registry user has and this crate they do not.
        TokenStream::from_str(&crate::COMMON_CODE.replace("ergo_aeron_code_gen::", "ergo_aeron::")).unwrap()
    };
    let warning_code = if !include_common_code {
        quote! {}
    } else {
        let mut code = String::new();

        if include_clippy {
            code.push_str(
                "        #![allow(non_upper_case_globals)]
        #![allow(non_camel_case_types)]
        #![allow(non_snake_case)]
        #![allow(clippy::all)]
        #![allow(unused_variables)]
        #![allow(unused_unsafe)]
",
            );
        }

        if include_aeron_client_registering_resource_t {
            code.push_str(
                "
                #[allow(dead_code)] // its wrapper can be behind a feature
                type aeron_client_registering_resource_t = aeron_client_registering_resource_stct;
",
            );
        }

        TokenStream::from_str(code.as_str()).unwrap()
    };
    let class_docs: Vec<TokenStream> = wrapper
        .docs
        .iter()
        .map(|doc| {
            let doc = doc.replace("<p>", "\n").replace("</p>", "\n");
            quote! {
                #[doc = #doc]
            }
        })
        .collect();

    let fields = wrapper.generate_fields(&wrappers, closure_handlers, &mut ref_getters);
    let debug_fields = generate_debug_fields(wrapper, wrappers, &fields, &methods);
    let ref_impl = if ref_getters.is_empty() {
        quote! {}
    } else {
        quote! {
            impl<'a, S: ResourceStorage<#type_name>> Ref<'a, #class_name<S>> {
                #(#ref_getters)*
            }
        }
    };

    let default_impl = if wrapper.has_default_method() && !constructor.iter().all(TokenStream::is_empty) {
        let (unsafety, copy_docs) = if wrapper.requires_live_targets(wrappers) {
            (
                quote! { unsafe },
                quote! {
                    ///
                    /// # Safety
                    /// Exclude writes during the copy and keep all pointer targets live without
                    /// freeing them through the copy, since both structs share storage.
                    /// Copy individual fields into owned Rust values for a snapshot.
                },
            )
        } else {
            (
                quote! {},
                quote! {
                    ///
                    /// This copies values only. Copying a raw address does not extend its lifetime.
                },
            )
        };
        let clone_struct = quote! {
            /// Copies the underlying struct into a new heap allocation
            ///
            /// Only for plain data structs with no init or clean-up functions, so not for
            /// Aeron, AeronContext, AeronPublication or AeronSubscription
            #copy_docs
            pub #unsafety fn clone_struct(&self) -> #class_name<CResource<#type_name>> {
                let value = *self.get_inner_ref();
                #class_name::from_resource(CResource::owned_value(value))
            }
        };

        // C's `_init` for a struct that the caller owns holds its defaults, which zeros need not be
        let own_init = wrapper.methods.iter().find(|method| {
            method.fn_name.ends_with("_init")
                && matches!(method.arguments.as_slice(), [argument] if argument.is_single_mut_pointer())
        });
        // `default()` cannot report an error
        let init_can_fail = own_init.is_some_and(|init| !init.has(FnFact::NeverFails));
        let has_empty_value = wrapper.zeroed_is_valid(wrappers) || wrapper.has(TypeFact::OutputSlot);
        let default_value = if has_empty_value && !init_can_fail {
            let (docs, value) = match own_init {
                Some(init) => {
                    let method = format_ident!("{}", init.struct_method_name);
                    let source = format!("Aeron's defaults, as `{}` sets them.", init.fn_name);
                    let more = undocumented(init);
                    let value = quote! {
                        let value = #class_name::new_zeroed_on_heap();
                        // It fails only for a null pointer
                        let _ = value.#method();
                        value
                    };
                    (quote! { #[doc = #source] #(#more)* }, value)
                }
                None => (quote! {}, quote! { #class_name::new_zeroed_on_heap() }),
            };
            quote! {
                impl Default for #class_name<CResource<#type_name>> {
                    #docs
                    fn default() -> Self {
                        #value
                    }
                }

            }
        } else {
            quote! {}
        };
        quote! {
            #default_value
            impl<S: ResourceStorage<#type_name>> #class_name<S> { #clone_struct }
        }
    } else {
        quote! {}
    };

    let derive_clone = if handle_is_archive_context(&wrapper.type_name)
        || handle_is_single_owner(&wrapper.type_name)
        || crate::convenience::is_descriptor_poller(wrapper)
    {
        quote! {}
    } else {
        quote! { #[derive(Clone)] }
    };
    let from_native = if !wrapper.opaque
        && !handle_has_stable_pointer(&wrapper.type_name)
        && !handle_is_archive_context(&wrapper.type_name)
        && !wrapper.skipped_methods.contains("from_native")
    {
        let (unsafety, safety_docs) = if wrapper.requires_live_targets(wrappers) {
            let pointer_contract = wrapper.pointer_contract(wrappers);
            (
                quote! { unsafe },
                quote! {
                    /// # Safety
                    #[doc = #pointer_contract]
                },
            )
        } else {
            (quote! {}, quote! {})
        };
        quote! {
            /// Copy a native struct into inline storage.
            #safety_docs
            #[inline]
            pub #unsafety fn from_native(value: #type_name) -> #class_name<Inline<#type_name>> {
                #class_name { inner: Inline::new(value),  }
            }
        }
    } else {
        quote! {}
    };
    let wrap_impls = quote! {
        impl #class_name {
            #from_ptr
            #from_native
        }
    };

    // A live object's native threads may be writing it while a by-value copy reads it
    let copy_out_impl = if wrapper.opaque || wrapper.has(TypeFact::RunsThreads) {
        quote! {}
    } else {
        quote! {
            impl<S: ResourceStorage<#type_name>> From<#class_name<S>> for #type_name {
                #[inline]
                fn from(value: #class_name<S>) -> Self {
                    unsafe { *value.get_inner().clone() }
                }
            }
        }
    };

    let resource_storage = if is_callback_only(&wrapper.type_name, wrappers, closure_handlers) {
        quote! { Borrowed<#type_name> }
    } else {
        owner_storage.clone()
    };
    let ref_name = format_ident!("{}Ref", wrapper.class_name);
    let lent = lent_to_conductor_callbacks(wrapper, closure_handlers);
    let lent_alias = if lent {
        let lent_name = format_ident!("{}Lent", wrapper.class_name);
        quote! {
            /// Form lent to callbacks that run on the client conductor thread, and to values
            /// read from it. It has only the methods that are safe there
            ///
            /// Why: `image_count`, `is_connected` and the image-list walks mark the newest image
            /// list as seen, which lets the conductor free the list a concurrent `poll` is still
            /// reading (a use-after-free in Aeron C), so this form omits them
            pub type #lent_name<'a> = #class_name<Lent<'a, #type_name>>;
        }
    } else {
        quote! {}
    };

    let borrow_method = if handle_is_consumed_by_poll(&wrapper.type_name) {
        quote! {}
    } else {
        quote! {
            /// Borrow this handle without cloning its owner.
            #[inline(always)]
            pub fn as_ref(&self) -> Ref<'_, Self> {
                // SAFETY: an owning handle keeps this allocation alive while borrowed.
                Ref::new(Self::from_borrowed(unsafe { Borrowed::new(self.inner.get()) }))
            }
        }
    };
    // A lent handle must not reborrow itself as an owner-thread view, so its `as_ref` needs
    // `OwnerThread`. Other types keep it on every storage, and have no owner-thread methods
    let (owner_thread_impl, borrow_method) = if lent {
        (
            quote! {
                impl<S: OwnerThread<#type_name>> #class_name<S> {
                    #(#owner_thread_methods)*
                    #borrow_method
                }
            },
            quote! {},
        )
    } else {
        (quote! {}, borrow_method)
    };
    let check_live_pointer = if handle_is_consumed_by_poll(&wrapper.type_name) {
        quote! { assert!(!pointer.is_null(), "native async resource has already completed or been cancelled"); }
    } else {
        quote! {}
    };

    let thread_traits = if handle_is_shared(&wrapper.type_name) {
        quote! {
            // SAFETY: this type is in the audited shared-handle list. Shared owner
            // storage checks dependencies and cleanup; close waits for the last owner.
            unsafe impl<S: ResourceStorage<#type_name> + SharedStorage<#type_name>> Send for #class_name<S> {}
            unsafe impl<S: ResourceStorage<#type_name> + SharedStorage<#type_name>> Sync for #class_name<S> {}
        }
    } else if handle_is_send_only(&wrapper.type_name) {
        quote! {
            // SAFETY: the owner retains only shared dependencies and has no Clone, so moving it
            // moves the only safe handle. Without Sync, one thread at a time uses it, as C requires.
            // Retained images keep their own reference; see the type's threading docs
            unsafe impl Send for #class_name<LiveCResource<#type_name>> {}
        }
    } else {
        quote! {}
    };

    quote! {
        #warning_code
        #common_code

        // SAFETY: generated C structs contain no Rust-owned values. The policy
        // checks what their owners retain; it grants no native method concurrency.
        #native_policy

        #thread_traits
        #(#class_docs)*
        #derive_clone
        pub struct #class_name<S: ResourceStorage<#type_name> = #resource_storage> {
            inner: S,
        }

        /// Non-owning form used in callbacks and lifetime-bound getters.
        pub type #ref_name = #class_name<Borrowed<#type_name>>;
        #lent_alias
        #handle_impls

        impl<S: ResourceStorage<#type_name>> core::fmt::Debug for #class_name<S> {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                // Check storage directly so formatting a completed async handle cannot panic.
                if self.inner.get().is_null() {
                    return f.debug_struct(stringify!(#class_name)).field("inner", &"null").finish();
                }
                f.debug_struct(stringify!(#class_name))
                    .field("inner", &self.inner)
                    #(#debug_fields)*
                    .finish()
            }
        }

        impl #class_name<#owner_storage> {
            #(#constructor)*
            #(#retaining_methods)*
        }
        #owner_thread_impl
        impl #class_name {
            #(#static_methods)*
        }
        impl<S: ResourceStorage<#type_name>> #class_name<S> {
            #(#fields)*
            #(#methods)*

            #borrow_method

            #[inline(always)]
            pub fn get_inner(&self) -> *mut #type_name {
                let pointer = self.inner.get();
                #check_live_pointer
                pointer
            }

            /// Mutable access to the underlying C struct.
            ///
            /// # Safety
            /// Keep the struct live and exclude all other Rust and native access because
            /// a shared handle can produce overlapping mutable references. Use
            /// [`Self::get_inner_ref`] for reads.
            #[inline(always)]
            pub unsafe fn get_inner_mut(&self) -> &mut #type_name {
                &mut *self.inner.get()
            }

            #[inline(always)]
            /// Borrow the native struct. Native calls through this handle, and the native
            /// object's own threads, may change its fields while the borrow is alive, so read
            /// what you need straight away.
            pub fn get_inner_ref(&self) -> & #type_name {
                // Async resources can be released by a successful native poll.
                // SAFETY: the handle keeps the struct allocated while `self` is borrowed.
                unsafe { self.inner.get().as_ref() }.expect("native resource was released")
            }
        }

        #ref_impl

        #wrap_impls

        impl<S: ResourceStorage<#type_name>> From<#class_name<S>> for *mut #type_name {
            #[inline]
            fn from(value: #class_name<S>) -> Self {
                value.get_inner()
            }
        }

        impl<S: ResourceStorage<#type_name>> From<&#class_name<S>> for *mut #type_name {
            #[inline]
            fn from(value: &#class_name<S>) -> Self {
                value.get_inner()
            }
        }

        #copy_out_impl

        #(#additional_impls)*

        #async_impls
        #default_impl
        #tests
        #convenience_methods
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::c_facts::types_with;
    use crate::test_bindings::{all, archive, client, declared, directory, driver, methods, wrapper};

    #[test]
    fn client_return_contracts_distinguish_signed_data_from_failures() {
        let client = client();
        let contracts = client
            .wrappers
            .values()
            .flat_map(|wrapper| &wrapper.methods)
            .map(|method| (method.fn_name.as_str(), method.native_return()))
            .collect::<BTreeMap<_, _>>();
        for (name, contract) in [
            ("aeron_errcode", NativeReturn::Data),
            ("aeron_publication_position", NativeReturn::Data),
            ("aeron_publication_session_id", NativeReturn::Data),
            ("aeron_subscription_poll", NativeReturn::Status),
            ("aeron_subscription_block_poll", NativeReturn::Status),
            ("aeron_publication_offerv", NativeReturn::PublicationPosition),
            (
                "aeron_counters_reader_find_by_type_id_and_registration_id",
                NativeReturn::NullableId,
            ),
            (
                "aeron_exclusive_publication_offer_block",
                NativeReturn::PublicationPosition,
            ),
        ] {
            assert_eq!(contracts.get(name), Some(&contract), "{name}");
        }
        for (arguments, contract) in [
            ("name: *const c_char", NativeReturn::NullableId),
            ("name: *const c_char, address: *mut i64", NativeReturn::Status),
        ] {
            let bindings = declared(&format!(
                "pub struct aeron_thing_stct {{ _unused: [u8; 0usize] }}
                pub type aeron_thing_t = aeron_thing_stct;
                extern \"C\" {{ pub fn aeron_thing_find(thing: *mut aeron_thing_t, {arguments}) -> c_int; }}"
            ));
            let method = &bindings.wrappers["aeron_thing_t"].methods[0];
            assert_eq!(method.native_return(), contract, "{arguments}");
        }
    }

    #[test]
    fn temp_dir_docs_say_rust_frees_the_text() {
        let methods = crate::string_views::tests::hand_written_methods("Aeron");
        let temp_dir = methods.iter().find(|method| method.sig.ident == "temp_dir");
        let docs = temp_dir.to_token_stream().to_string();
        assert!(!docs.contains("freed by the user"), "{docs}");
        assert!(docs.contains("Rust frees"), "{docs}");
    }

    #[test]
    fn scalar_pointer_results_preserve_raw_pointers() {
        for native in ["* mut i64", "* mut u32", "* mut :: std :: os :: raw :: c_int"] {
            let value = arg("value", native);
            let wrappers = BTreeMap::new();
            let result = ReturnType::new(&value, &wrappers);
            assert_eq!(result.get_new_return_type(false).to_string(), native);
            assert!(result.get_new_return_type(true).to_string().starts_with("& mut"));
            assert_eq!(
                result.handle_c_to_rs_return(quote! { result }, false).to_string(),
                "result"
            );
        }
    }

    fn arg(name: &str, c_type: &str) -> Arg {
        Arg {
            name: name.to_string(),
            c_type: c_type.to_string(),
            processing: ArgProcessing::Default,
        }
    }

    #[test]
    fn unknown_embedded_types_are_not_assumed_pointer_free() {
        for c_type in [
            "aeron_uri_stct__bindgen_ty_1",
            "[ * mut u8 ; 4usize ]",
            "[ aeron_uri_param_t ; 2usize ]",
            "Option < unsafe extern \"C\" fn () >",
            "future_native_type_t",
        ] {
            let wrapper = CWrapper {
                fields: vec![arg("value", c_type)],
                ..Default::default()
            };
            assert!(wrapper.borrows_native_storage(&BTreeMap::new()), "{c_type}");
        }
    }

    #[test]
    fn integer_arrays_and_nested_plain_structs_are_pointer_free() {
        let nested = CWrapper {
            fields: vec![arg("bytes", "[u8; 1024usize]"), arg("id", "i64")],
            ..Default::default()
        };
        let wrappers = BTreeMap::from([("plain_t".into(), nested)]);
        let wrapper = CWrapper {
            fields: vec![arg("values", "[plain_t; 2usize]")],
            ..Default::default()
        };
        assert!(!wrapper.borrows_native_storage(&wrappers));
    }

    /// `Debug` ends up in logs, so it has no secrets. It does not call what can fail or copy, and
    /// reads nothing that can be gone
    #[test]
    fn debug_shows_what_is_safe_to_read() {
        let secrets = declared(
            "pub struct aeron_login_stct { pub user: *const c_char, pub password: *const c_char }
            pub type aeron_login_t = aeron_login_stct;",
        );
        let (client, archive) = (client(), archive());
        let redacted: &[&str] = &["<redacted>"];
        let cases: &[(&CBinding, &str, &[&str], &[&str])] = &[
            (&secrets, "aeron_login_t", redacted, &["self . password"]),
            (
                &archive,
                "aeron_archive_encoded_credentials_t",
                redacted,
                &["self . data ()"],
            ),
            (
                &archive,
                "aeron_archive_control_response_poller_t",
                redacted,
                &["self . encoded_challenge_buffer ()"],
            ),
            // C frees a request once it completes
            (&client, "aeron_async_add_publication_t", &[], &["self . get_"]),
            (&client, "aeron_uri_param_t", &["self . key ()"], &["unsafe"]),
            (
                &client,
                "aeron_context_t",
                &["aeron_context_get_dir (self . get_inner ())"],
                &["get_dir_owned"],
            ),
            (
                &client,
                "aeron_frame_header_t",
                &["self . frame_length ()", "self . type_ ()"],
                &["_owned"],
            ),
            (
                &client,
                "aeron_publication_t",
                &["self . get_constants ()", "self . channel ()"],
                &["_owned"],
            ),
            (
                &client,
                "aeron_subscription_t",
                &["self . get_constants ()"],
                &["_owned"],
            ),
        ];
        for (bindings, native, present, absent) in cases {
            let file = wrapper(bindings, native);
            let debug = file.items.iter().find(|item| {
                matches!(item, Item::Impl(item) if item.trait_.as_ref().is_some_and(|(path, _)| {
                    path.segments.last().is_some_and(|segment| segment.ident == "Debug")
                }))
            });
            let debug = debug.expect("a Debug impl").to_token_stream().to_string();
            for text in *present {
                assert!(debug.contains(text), "{native} without {text}: {debug}");
            }
            for text in *absent {
                assert!(!debug.contains(text), "{native} with {text}: {debug}");
            }
        }
    }

    #[test]
    fn the_driver_cannot_be_cloned() {
        let driver = wrapper(&driver(), "aeron_driver_t").to_token_stream().to_string();
        assert!(driver.contains("pub struct AeronDriver"));
        assert!(!driver.contains("# [derive (Clone)] pub struct AeronDriver"));
    }

    /// A poll with a closure says what the closure receives: fragments, whole messages or a block
    #[test]
    fn closure_polls_are_named_after_what_the_closure_receives() {
        let mut found = BTreeSet::new();
        for bindings in &all() {
            for native in bindings.wrappers.keys() {
                for (name, method) in methods(bindings, native) {
                    let polls = name.contains("poll") || name.contains("peek");
                    // A closure form takes its callback by value, a `Handler` form by `&mut`
                    if polls && method.sig.to_token_stream().to_string().contains("mut handler :") {
                        found.insert(format!("{native} {name}"));
                    }
                }
            }
        }
        let expected = [
            "aeron_subscription_t poll_fragments",
            "aeron_subscription_t controlled_poll_fragments",
            "aeron_subscription_t poll_block",
            "aeron_image_t poll_fragments",
            "aeron_image_t controlled_poll_fragments",
            "aeron_image_t bounded_poll_fragments",
            "aeron_image_t bounded_controlled_poll_fragments",
            "aeron_image_t poll_block",
            "aeron_archive_replay_merge_t poll_fragments",
            "aeron_archive_persistent_subscription_t poll_messages",
            "aeron_archive_persistent_subscription_t controlled_poll_messages",
        ];
        // `Handler` forms take `&mut impl ...Callback`, so only closure forms mention `FnMut`
        assert_eq!(found, expected.iter().map(|name| name.to_string()).collect());
    }

    /// Aeron always passes fragment, controlled fragment and block handlers, and reserved value
    /// suppliers, a live buffer
    #[test]
    fn message_handlers_take_the_buffer_without_a_null_check() {
        let [client, ..] = all();
        let trampolines = |name: &str| {
            let mut handler = client.handlers.iter().find(|h| h.type_name == name).unwrap().clone();
            generate_handlers(&mut handler, &client).to_string()
        };
        for name in types_with(TypeFact::PanicsThrough) {
            assert!(!trampolines(name).contains("buffer . is_null ()"), "{name}");
        }
        assert!(!trampolines("aeron_reserved_value_supplier_t").contains("buffer . is_null ()"));
    }

    /// Reads Aeron's C source, so that a call which gains a real error leaves the list
    #[test]
    fn never_failing_calls_reject_only_a_null_argument() {
        let dir = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../ergo-aeron-src/aeron/aeron-client/src/main/c"
        );
        let replay_params = "../../../../aeron-archive/src/main/c/client/aeron_archive_replay_params.c";
        let source = ["aeron_subscription.c", "aeron_image.c", replay_params]
            .map(|file| std::fs::read_to_string(format!("{dir}/{file}")).unwrap())
            .concat();
        let never_failing = crate::c_facts::function_facts().filter(|(_, fact)| *fact == FnFact::NeverFails);
        for (name, _) in never_failing {
            let start = ["int", "long"]
                .iter()
                .find_map(|result| source.find(&format!("\n{result} {name}(")))
                .unwrap_or_else(|| panic!("no definition of {name}"));
            let body = source[start..].split("\n}\n").next().unwrap();
            let (check, rest) = body.split_once("return -1;").unwrap_or(("", body));
            for conditions in check.split("if (").skip(1) {
                let conditions = conditions.split(")\n").next().unwrap();
                assert!(
                    conditions.split(" || ").all(|c| c.starts_with("NULL == ")),
                    "{name}: {conditions}"
                );
            }
            for line in rest.lines().map(str::trim).filter(|line| line.starts_with("return")) {
                assert!(
                    [
                        "return 0;",
                        "return (int)fragments_read;",
                        "return (int)length;",
                        "return (int)image_list->length;",
                        "return bytes_consumed;"
                    ]
                    .contains(&line),
                    "{name}: {line}"
                );
            }
        }
    }

    /// The rule the output-slot table replaced, kept only to flag candidates: a plain struct
    /// that callers allocate empty, whose methods take nothing else, whose only pointers are
    /// byte buffers, and which another handle's native call fills through a `*mut` argument
    fn looks_like_output_slot(wrapper: &CWrapper, wrappers: &BTreeMap<String, CWrapper>) -> bool {
        !wrapper.opaque
            && !wrapper.methods.is_empty()
            && wrapper.methods.iter().all(|method| method.arguments.len() == 1)
            && wrapper
                .fields
                .iter()
                .all(|field| wrapper.native_types.facts(&field.as_type()).zero_valid == Some(true))
            && wrapper.fields.iter().any(Arg::is_mut_byte_array)
            && wrapper
                .fields
                .iter()
                .all(|field| field.is_mut_byte_array() || !wrapper.field_borrows_native_storage(field, wrappers))
            && wrappers.values().any(|other| {
                other.type_name != wrapper.type_name
                    && other.methods.iter().any(|method| {
                        method
                            .arguments
                            .iter()
                            .skip(1)
                            .any(|arg| arg.is_single_mut_pointer() && arg.base_type() == wrapper.type_name)
                    })
            })
    }

    /// A native object with a `start` method, which runs agent threads
    fn starts_threads(wrapper: &CWrapper) -> bool {
        wrapper.is_native_object()
            && wrapper
                .methods
                .iter()
                .any(|method| method.struct_method_name == "start")
    }

    /// The rule the native-thread table replaced, kept only to flag candidates: a native object
    /// that `start`s, and the context its constructor takes
    fn looks_like_native_thread_owner(wrapper: &CWrapper, wrappers: &BTreeMap<String, CWrapper>) -> bool {
        starts_threads(wrapper)
            || wrappers.values().filter(|other| starts_threads(other)).any(|starter| {
                starter.native_constructors().any(|method| {
                    method
                        .arguments
                        .iter()
                        .any(|arg| arg.is_single_mut_pointer() && arg.base_type() == wrapper.type_name)
                })
            })
    }

    /// A new output slot, a new native object with a `start` (such as `aeron_agent_start`'s
    /// owner), or a new context a starter takes is flagged until it is audited and listed. The
    /// detectors only find candidates, so the tables may list more than they flag
    #[test]
    fn candidates_found_by_the_old_rules_are_in_the_tables() {
        let mut thread_owners = 0;
        for bindings in &all() {
            for wrapper in bindings.wrappers.values() {
                if looks_like_output_slot(wrapper, &bindings.wrappers) {
                    assert!(
                        wrapper.has(TypeFact::OutputSlot),
                        "{} looks like an output slot: audit it and add it to c_facts.rs as an OutputSlot",
                        wrapper.type_name
                    );
                }
                if looks_like_native_thread_owner(wrapper, &bindings.wrappers) {
                    thread_owners += 1;
                    assert!(
                        wrapper.has(TypeFact::RunsThreads),
                        "{} starts native threads or is a starter's context: audit it and add it to c_facts.rs with RunsThreads",
                        wrapper.type_name
                    );
                }
            }
        }
        // the client and driver, with their contexts: a broken detector would find none
        assert!(thread_owners >= 4, "found {thread_owners} thread owners");
    }

    /// The old rule must not find anything beyond the one audited slot, so a new slot shows
    /// up as a table change in review
    #[test]
    fn only_the_buffer_claim_is_an_output_slot() {
        for bindings in &all() {
            let slots = bindings
                .wrappers
                .values()
                .filter(|wrapper| looks_like_output_slot(wrapper, &bindings.wrappers))
                .map(|wrapper| wrapper.type_name.as_str())
                .collect_vec();
            assert!(slots.iter().all(|slot| *slot == "aeron_buffer_claim_t"), "{slots:?}");
        }
    }

    /// A client or driver keeps a pointer to its idle strategy, so the strategy is chosen when the
    /// context is created and read back as an enum. No method takes or returns its name
    #[test]
    fn contexts_have_no_idle_strategy_text() {
        let [client, archive, driver] = all();
        for (bindings, native) in [
            (&client, "aeron_context_t"),
            (&archive, "aeron_context_t"),
            (&driver, "aeron_driver_context_t"),
        ] {
            assert!(
                bindings.wrappers[native]
                    .methods
                    .iter()
                    .any(|method| method.fn_name.ends_with("_idle_strategy_init_args")),
                "the C functions are in the bindings"
            );
            let left: Vec<_> = methods(bindings, native)
                .into_keys()
                .filter(|name| name.contains("idle_strategy"))
                .collect();
            assert!(left.is_empty(), "{native}: {left:?}");
        }
        // The Archive context takes a callback that it keeps alive, so its setter is safe
        let archive_context = crate::string_views::tests::hand_written_methods("AeronArchiveContext");
        let setter = archive_context
            .iter()
            .find(|method| method.sig.ident == "set_idle_strategy");
        assert!(setter.is_some_and(|method| matches!(method.sig.safety, syn::Safety::Default)));
    }

    /// C checks neither how the driver was started nor which thread runs its conductor, so the
    /// plain driver has no way to do either
    #[test]
    fn the_driver_gets_no_generated_start_or_main_loop() {
        let driver = methods(&driver(), "aeron_driver_t");
        for name in ["start", "main_do_work", "main_idle_strategy"] {
            assert!(!driver.contains_key(name), "{name}");
        }
    }

    /// Only an owning handle can keep a callback alive, so borrowed handles do not have the
    /// setters at all
    #[test]
    fn retaining_callback_setters_need_the_owning_handle() {
        let [client, archive, driver] = all();
        for (bindings, native, setter) in [
            (&client, "aeron_context_t", "set_error_handler"),
            (&client, "aeron_context_t", "set_on_new_publication"),
            (&archive, "aeron_archive_context_t", "set_error_handler"),
            (&driver, "aeron_driver_context_t", "set_driver_termination_hook"),
        ] {
            // The client context's error handler setter is hand-written
            let class = &bindings.wrappers[native].class_name;
            let owners = wrapper(bindings, native)
                .items
                .into_iter()
                .chain(syn::parse_file(crate::CUSTOM_AERON_CODE).unwrap().items)
                .filter_map(|item| match item {
                    Item::Impl(item) => Some(item),
                    _ => None,
                })
                .filter(|item| matches!(&*item.self_ty, Type::Path(ty) if ty.path.segments[0].ident == class))
                .filter(|item| {
                    item.items
                        .iter()
                        .any(|item| matches!(item, ImplItem::Fn(method) if method.sig.ident == setter))
                })
                .map(|item| item.generics.params.len())
                .collect_vec();
            assert_eq!(owners, [0], "{native}::{setter}");
        }
    }

    #[test]
    fn driver_keeps_only_reachable_platform_records() -> Result<(), syn::Error> {
        let dir = directory("x86_64-unknown-linux-gnu");
        let client = crate::parse_bindings(&dir.join("client.rs"));
        let mut driver = crate::parse_bindings(&dir.join("media_driver.rs"));
        let platform = |name: &str| !name.starts_with("aeron_") && !name.contains("pthread") && !name.contains("_t_");
        let generated = generate_driver_wrappers(&mut driver, &client, platform, &Default::default());
        let file = syn::parse2::<syn::File>(generated)?;
        let records: BTreeSet<_> = file
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Struct(record) => Some(record.ident.to_string()),
                _ => None,
            })
            .collect();
        for name in ["VaListTag", "AtomicWideCounterBindgenTy1", "Addrinfo", "Mmsghdr"] {
            assert!(!records.contains(name), "{name}");
        }
        for name in ["Msghdr", "Iovec", "Ifaddrs", "Pollfd", "Sockaddr", "Timespec"] {
            assert!(records.contains(name), "{name}");
        }
        Ok(())
    }

    /// The structs that Aeron keeps private get no field getters, and a renamed one fails here
    #[test]
    fn private_structs_have_no_field_getters() {
        let (archive, driver) = (archive(), driver());
        for native in types_with(TypeFact::PrivateFields) {
            let bindings = if native.contains("archive") { &archive } else { &driver };
            let wrapper = &bindings.wrappers[native];
            assert!(!wrapper.fields.is_empty(), "{native}");
            let methods = methods(bindings, native);
            for field in &wrapper.fields {
                let is_c_function = wrapper.methods.iter().any(|m| m.struct_method_name == field.name);
                assert!(
                    is_c_function || !methods.contains_key(&field.name),
                    "{native}.{}",
                    field.name
                );
            }
        }
    }

    /// Each row names a real function or field, so a rename in Aeron fails here
    #[test]
    fn nullable_and_typed_rows_name_real_items() {
        let archive = archive();
        for wrapper in archive.wrappers.values() {
            for method in wrapper.methods.iter().filter(|method| method.null_output().is_some()) {
                let output = &methods(&archive, &wrapper.type_name)[&method.struct_method_name]
                    .sig
                    .output;
                assert!(
                    output.to_token_stream().to_string().contains("Result < Option <"),
                    "{}",
                    method.fn_name
                );
            }
        }
        for (native, fact) in crate::c_facts::type_facts() {
            let TypeFact::CanBeNull(field) = fact else { continue };
            // An argument of a callback
            let Some(wrapper) = archive.wrappers.get(native) else {
                continue;
            };
            assert!(
                wrapper.fields.iter().any(|member| member.name == field),
                "{native} has no {field}"
            );
            let output = methods(&archive, native)[field]
                .sig
                .output
                .to_token_stream()
                .to_string();
            assert!(output.starts_with("-> Option <"), "{native}.{field}: {output}");
        }
        for typed in crate::arg_classifier::TYPED_VALUES {
            let used = archive
                .wrappers
                .values()
                .flat_map(|wrapper| &wrapper.methods)
                .any(|method| {
                    method.arguments.iter().any(|arg| {
                        crate::arg_classifier::typed_value(&method.fn_name, &arg.name, &arg.c_type)
                            .is_some_and(|row| row.c_name == typed.c_name)
                    })
                });
            assert!(used, "no Archive function takes {}", typed.c_name);
        }
    }

    /// Generated methods kept off borrowed handles because they must not run on the conductor
    fn owner_thread_methods(bindings: &CBinding, native: &str) -> BTreeSet<String> {
        bindings.wrappers[native]
            .generate_methods(&bindings.wrappers, &bindings.handlers, &mut vec![])
            .into_iter()
            .filter(|method| method.owner_thread_only)
            .flat_map(|method| {
                let tokens = method.tokens;
                syn::parse2::<syn::ItemImpl>(quote! { impl Placeholder { #tokens } })
                    .unwrap()
                    .items
            })
            .filter_map(|item| match item {
                ImplItem::Fn(item) => Some(item.sig.ident.to_string()),
                _ => None,
            })
            .collect()
    }

    /// Image callbacks lend their subscription and image to the conductor thread, so only
    /// the owner may consume. A new lent type needs its methods checked against Aeron C
    #[test]
    fn lent_handles_consume_only_through_their_owner() {
        for bindings in all() {
            let lent = bindings
                .wrappers
                .values()
                .filter(|wrapper| lent_to_conductor_callbacks(wrapper, &bindings.handlers))
                .map(|wrapper| wrapper.type_name.as_str())
                .collect_vec();
            assert_eq!(lent, ["aeron_image_t", "aeron_subscription_t"]);
            assert_eq!(
                owner_thread_methods(&bindings, "aeron_subscription_t"),
                [
                    "block_poll",
                    "controlled_poll",
                    "controlled_poll_fragments",
                    "image_count",
                    "is_connected",
                    "poll",
                    "poll_block",
                    "poll_fragments",
                ]
                .map(String::from)
                .into()
            );
            let image = owner_thread_methods(&bindings, "aeron_image_t");
            // `reject` is hand-written, and the doctest `lent_image_cannot_reject` covers it
            assert!(image.contains("poll"), "{image:?}");
            let shared = methods(&bindings, "aeron_image_t");
            for name in [
                "get_constants",
                "position",
                "is_closed",
                "is_end_of_stream",
                "active_transport_count",
            ] {
                assert!(!image.contains(name) && shared.contains_key(name), "{name}");
            }
        }
    }

    /// These objects' threads change them while they run, so nothing copies one out
    #[test]
    fn only_clients_and_drivers_run_native_threads() {
        for (bindings, expected) in [
            (client(), vec!["aeron_context_t", "aeron_t"]),
            (archive(), vec!["aeron_context_t", "aeron_t"]),
            (
                driver(),
                vec!["aeron_context_t", "aeron_driver_context_t", "aeron_driver_t", "aeron_t"],
            ),
        ] {
            let running = bindings
                .wrappers
                .values()
                .filter(|wrapper| wrapper.has(TypeFact::RunsThreads))
                .map(|wrapper| wrapper.type_name.as_str())
                .collect_vec();
            assert_eq!(running, expected);
        }
    }

    #[test]
    fn archive_ownership_transfers_are_not_generated_as_borrowed_getters() {
        let mut generated = methods(&archive(), "aeron_archive_t").into_keys();
        assert!(!generated.any(|name| name.starts_with("get_and_own_")));
    }

    /// Every (buffer, length) slice pair passes `len() as _`, so the call type-checks whether
    /// the C length is `usize` or `int32_t`
    #[test]
    fn slice_length_is_cast_to_the_c_length_type() {
        let cases: [(fn(Vec<Arg>) -> ArgProcessing, &str); 4] = [
            (ArgProcessing::StringWithLength, Arg::C_CHAR_STR),
            (ArgProcessing::StringWithLength, Arg::C_MUT_CHAR_STR),
            (ArgProcessing::ByteArrayWithLength, Arg::C_BYTE_ARRAY),
            (ArgProcessing::ByteArrayWithLength, Arg::C_BYTE_MUT_ARRAY),
        ];
        for (processing, buffer_type) in cases {
            for length_type in ["usize", "i32"] {
                let pair = vec![arg("buf", buffer_type), arg("buf_length", length_type)];
                let length = Arg {
                    processing: processing(pair),
                    ..arg("buf_length", length_type)
                };
                let wrappers = BTreeMap::new();
                let return_type = ReturnType::new(&length, &wrappers);

                let positional = return_type.handle_rs_to_c_return(quote! {}, false).to_string();
                assert!(
                    positional.ends_with(", buf . len () as _"),
                    "{buffer_type} / {length_type}: {positional}"
                );
                let named = return_type.handle_rs_to_c_return(quote! {}, true).to_string();
                assert!(
                    named.ends_with(", buf_length : buf . len () as _"),
                    "{buffer_type} / {length_type}: {named}"
                );
            }
        }
    }
}

#[cfg(test)]
mod usability_attribute_tests {
    use super::{Arg, ArgProcessing, CWrapper, Method};
    use proc_macro2::{Span, TokenStream};
    use quote::quote;
    use std::collections::BTreeMap;

    fn ident(name: &str) -> proc_macro2::Ident {
        proc_macro2::Ident::new(name, Span::call_site())
    }

    fn arg(name: &str, c_type: &str) -> Arg {
        Arg {
            name: name.to_string(),
            c_type: c_type.to_string(),
            processing: ArgProcessing::Default,
        }
    }

    #[test]
    fn must_use_only_marks_plain_reads() {
        let is_must_use = |name: &str, no_arguments: bool, ret: TokenStream| {
            !CWrapper::getter_must_use(&ident(name), no_arguments, &ret).is_empty()
        };
        assert!(is_must_use("get_stream_id", true, quote! { i32 }));
        assert!(is_must_use("is_closed", true, quote! { bool }));
        // `Result` is already must-use and clippy rejects a second marker
        assert!(!is_must_use("get_constants", true, quote! { Result<i32, AeronCError> }));
        assert!(!is_must_use("get_stream_id", false, quote! { i32 }));
        assert!(!is_must_use("get_nothing", true, quote! { () }));
        assert!(!is_must_use("offer", true, quote! { i64 }));
    }

    #[test]
    fn track_caller_follows_expect_in_any_body() {
        let plain = quote! { self.inner.get() };
        let panics = quote! { value.expect("invariant") };
        assert!(CWrapper::track_caller_if_panics(&[&plain]).is_empty());
        assert!(!CWrapper::track_caller_if_panics(&[&plain, &panics]).is_empty());
    }

    #[test]
    fn constants_forwarders_skip_text_private_and_existing_names() {
        let constants = CWrapper {
            type_name: "aeron_x_constants_t".into(),
            class_name: "AeronXConstants".into(),
            fields: vec![
                arg("stream_id", "i32"),
                arg("session_id", "i32"),
                arg("channel", "* const :: std :: os :: raw :: c_char"),
                arg("_reserved", "i64"),
            ],
            ..Default::default()
        };
        let get_constants = Method {
            fn_name: "aeron_x_constants".into(),
            struct_method_name: "constants".into(),
            return_type: arg("", ":: std :: os :: raw :: c_int"),
            arguments: vec![
                arg("x", "* mut aeron_x_t"),
                arg("constants", "* mut aeron_x_constants_t"),
            ],
            docs: Default::default(),
            variadic: false,
        };
        let session_id = Method {
            struct_method_name: "session_id".into(),
            ..get_constants.clone()
        };
        let parent = CWrapper {
            type_name: "aeron_x_t".into(),
            class_name: "AeronX".into(),
            methods: vec![get_constants.clone(), session_id],
            ..Default::default()
        };
        let wrappers = BTreeMap::from([("aeron_x_constants_t".to_string(), constants)]);

        let mut generated = vec![];
        parent.add_constants_forwarders(&wrappers, &get_constants, &mut generated);

        let generated: String = generated.iter().map(ToString::to_string).collect();
        assert!(generated.contains("pub fn stream_id"), "{generated}");
        assert!(
            generated.contains("self . get_constants () ? . stream_id ()"),
            "{generated}"
        );
        assert!(!generated.contains("fn session_id"), "a direct getter already exists");
        assert!(!generated.contains("fn channel"), "text borrows the constants copy");
        assert!(!generated.contains("fn _reserved"));
    }
}
