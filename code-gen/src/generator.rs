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

pub const COMMON_CODE: &str = include_str!("common.rs");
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

/// C functions with no docs that return -1 for "nothing found" and set no error. The wrapper
/// returns `Option`, because an error here would carry the message of an earlier failure
const UNDOCUMENTED_NULLABLE_FNS: &[&str] = &[
    "aeron_driver_context_bindings_clientd_find",
    "aeron_driver_context_bindings_clientd_find_first_free_index",
];

/// Parsers that return -1 for bad text and set no error, for the same reason
const SILENT_PARSE_FNS: &[&str] = &[
    "aeron_parse_size64",
    "aeron_parse_duration_ns",
    "aeron_uri_parse_decimal",
];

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
    fn native_return(&self) -> NativeReturn {
        let returns = |text: &str| {
            self.docs
                .iter()
                .filter_map(|doc| doc.split_once("@return"))
                .any(|(_, documented)| documented.contains(text))
        };
        let documented_failure = returns("-1");
        if returns("AERON_NULL_COUNTER_ID") || UNDOCUMENTED_NULLABLE_FNS.contains(&self.fn_name.as_str()) {
            return NativeReturn::NullableId;
        }
        if self.return_type.c_type == "i64"
            && self
                .arguments
                .first()
                .is_some_and(|arg| matches!(arg.base_type(), "aeron_publication_t" | "aeron_exclusive_publication_t"))
            && self.arguments.len() > 1
        {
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
                        && self.arguments[0].base_type().ends_with("_context_t")))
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

/// Callbacks Aeron invokes only during the FFI call (e.g. `poll`'s fragment handler).
/// The generator emits a `_fn` stack-closure variant for these.
///
/// Callbacks NOT listed are retained by Aeron and invoked later (conductor thread);
/// they need a heap `Handler` registered as a dependency, and get no `_fn` variant.
const SYNC_HANDLER_TYPES: &[&str] = &[
    "aeron_fragment_handler_t",
    "aeron_controlled_fragment_handler_t",
    "aeron_block_handler_t",
    "aeron_error_log_reader_func_t",
    "aeron_loss_reporter_read_entry_func_t",
    "aeron_uri_parse_callback_t",
    "aeron_reserved_value_supplier_t",
    "aeron_counters_reader_foreach_counter_func_t",
    "aeron_counters_reader_foreach_metadata_func_t",
    "aeron_str_to_ptr_hash_map_for_each_func_t",
    "aeron_rb_handler_t",
    "aeron_rb_controlled_handler_t",
    "aeron_queue_drain_func_t",
    "aeron_term_gap_scanner_on_gap_detected_func_t",
    "aeron_archive_recording_descriptor_consumer_func_t",
    "aeron_archive_recording_subscription_descriptor_consumer_func_t",
];

/// Handler types declared `extern "C-unwind"`: the handler types [`UNWIND_POLL_FNS`] take.
/// Needed before parsing, as bindgen sets the ABI; a test checks it matches the bindings
pub const UNWIND_HANDLER_TYPES: &[&str] = &[
    "aeron_fragment_handler_t",
    "aeron_controlled_fragment_handler_t",
    "aeron_block_handler_t",
];

/// C functions a handler panic may pass through, checked by reading the Aeron C source:
/// they save the position only after the handler returns, so the next poll redelivers from
/// the last saved position. Not derivable from the headers. Any other C function gets
/// trampolines that catch the panic. A missing entry is safe but adds a catch
pub const UNWIND_POLL_FNS: &[&str] = &[
    "aeron_subscription_poll",
    "aeron_subscription_controlled_poll",
    "aeron_subscription_block_poll",
    "aeron_image_poll",
    "aeron_image_controlled_poll",
    "aeron_image_bounded_poll",
    "aeron_image_bounded_controlled_poll",
    "aeron_image_block_poll",
    "aeron_archive_replay_merge_poll",
];

/// Calls of a busy loop or a message handler that fail only for a null argument, which the wrappers
/// never pass (a test checks the C source). Their error keeps C's raw status, so the caller holds no
/// code that copies C's message and frees it. With that code, the compiler stopped inlining the
/// loop around a poll.
pub const NEVER_FAILING_FNS: &[&str] = &[
    "aeron_header_values",
    "aeron_subscription_image_count",
    "aeron_subscription_poll",
    "aeron_subscription_controlled_poll",
    "aeron_subscription_block_poll",
    "aeron_image_poll",
    "aeron_image_controlled_poll",
    "aeron_image_bounded_poll",
    "aeron_image_bounded_controlled_poll",
    "aeron_image_block_poll",
];

/// Polls whose count is work done, not fragments or messages delivered: a persistent
/// subscription's poll also counts state moves, so it returns `WorkCount` instead of `i32`
pub const WORK_COUNT_FNS: &[&str] = &[
    "aeron_archive_persistent_subscription_poll",
    "aeron_archive_persistent_subscription_controlled_poll",
];

/// Calls whose output is a C constant when there is no value, which their docs do not say: `(C
/// function, constant)`. They return `Option`
const NULLABLE_OUTPUTS: &[(&str, &str)] = &[
    ("aeron_archive_find_last_matching_recording", "AERON_NULL_VALUE"),
    ("aeron_archive_get_recording_position", "AERON_NULL_POSITION"),
    ("aeron_archive_get_stop_position", "AERON_NULL_POSITION"),
];

/// The closure form of a poll or peek is named after what the closure receives, read from its C
/// callback type: `_fragments`, `_messages` (a persistent subscription assembles them) or `_block`.
/// `None` for any other call
fn closure_poll_name(owner: &str, method: &Method) -> Option<String> {
    let name = &method.struct_method_name;
    method.arguments.iter().find_map(|arg| {
        let ArgProcessing::Handler(parts) = &arg.processing else {
            return None;
        };
        match parts[0].c_type.as_str() {
            "aeron_block_handler_t" => Some(format!("{}_block", name.replace("block_", ""))),
            "aeron_fragment_handler_t" | "aeron_controlled_fragment_handler_t" => {
                let receives = if owner == "aeron_archive_persistent_subscription_t" {
                    "messages"
                } else {
                    "fragments"
                };
                Some(format!("{name}_{receives}"))
            }
            _ => None,
        }
    })
}

/// Suffixes of native lifecycle calls (destroy, free, close, release). The owning handle
/// already makes these calls, so a generated raw form bypasses Rust ownership and is `unsafe`
const RAW_LIFECYCLE_SUFFIXES: &[&str] = &["_delete", "_destroy", "_free", "_unmap", "_close", "_release"];

/// Lifecycle calls the suffixes miss. Each has a safe form that tracks ownership, so the raw
/// form is `unsafe`
const RAW_LIFECYCLE_FNS: &[(&str, &str)] = &[
    (
        "aeron_exclusive_publication_revoke",
        "Revoke only the last owner and prevent a second close through `Drop`, since revocation frees the publication. Use `revoke_with_handler` to check ownership.",
    ),
    (
        "aeron_archive_persistent_subscription_context_set_listener",
        "Keep the copied callbacks and state alive through subscription close. Use `PersistentSubscriptionBuilder::listener` to retain the listener.",
    ),
];

/// Audited calls that do not release their receiver despite their suffix
const NOT_RAW_LIFECYCLE_FNS: &[&str] = &[
    "aeron_exclusive_publication_revoke_on_close",
    // Reclaims a bounds-checked counter slot, not the manager allocation.
    "aeron_counters_manager_free",
];

/// Calls which neither dereference nor retain the pointer. The OS validates the
/// mapping for msync and reports invalid ranges as errors.
const IGNORED_NATIVE_POINTERS: &[&str] = &[
    "aeron_msync",
    "aeron_idle_strategy_yielding_idle",
    "aeron_idle_strategy_busy_spinning_idle",
    "aeron_idle_strategy_noop_idle",
    "aeron_driver_termination_validator_default_allow",
    "aeron_driver_termination_validator_default_deny",
];

/// Calls returning text that C allocates for the caller, which the wrapper copies and then
/// frees with `aeron_free`
const C_ALLOCATED_TEXT_FNS: &[&str] = &["aeron_temp_dir"];

/// Calls returning text that is null on failure, with the cause in `errno`: the wrapper returns
/// that as an error, and invalid UTF-8 as another
const OS_ERROR_TEXT_FNS: &[&str] = &["aeron_realpath"];

/// Safe calls whose C has a contract the wrapper cannot check, found by reading Aeron C. Misuse
/// needs a caller working against the documented use, so each is safe and its docs say what
/// to avoid. A name table, because the signatures match other safe calls
const CAVEAT_FNS: &[(&str, &str)] = &[
    (
        "aeron_exclusive_publication_append_padding",
        "The record is `length` plus a 32-byte header, rounded up to 32 bytes: a `length` of 64 moves the position by 96.",
    ),
    (
        "aeron_init",
        "Set every option on the context first. A later change has no reliable effect: the client copies most settings here, and reads the invoker setting again while it runs.",
    ),
    (
        "aeron_driver_init",
        "Set every option on the context first. A later change has no reliable effect: the driver copies most settings here, and its threads read the rest while they run.",
    ),
    (
        "aeron_start",
        "Call this once, after `Aeron::new`. `Aeron::connect_dir` and `Aeron::connect_default` call it for you. A second start of the conductor thread returns an error from C.",
    ),
    (
        "aeron_main_idle_strategy",
        "Call this only in agent-invoker mode, from the thread that calls `main_do_work`. In the default mode the background conductor uses the same idle strategy, so your call can make it wait for the wrong time.",
    ),
    (
        "aeron_subscription_image_retain",
        "This increments the image reference count. Each extra retain needs one matching release or the image stays allocated. Prefer the owning image returned by `image_at_index` or `image_by_session_id`.",
    ),
    (
        "aeron_image_position",
        "In an image callback this is the position now. The polling thread may still move it.",
    ),
    (
        "aeron_archive_get_recording_position",
        "`None` when the recording is not running. `get_stop_position` then has its end.",
    ),
    (
        "aeron_archive_get_stop_position",
        "`None` while the recording is running. `get_recording_position` then has its progress.",
    ),
    (
        "aeron_archive_replay_merge_image",
        "`None` until the merge finds the replay's image, which takes several polls.",
    ),
    ("aeron_properties_buffer_load", PROPERTIES_LOAD_CAVEAT),
    ("aeron_properties_file_load", PROPERTIES_LOAD_CAVEAT),
    ("aeron_properties_http_load", PROPERTIES_LOAD_CAVEAT),
    ("aeron_properties_load", PROPERTIES_LOAD_CAVEAT),
    (
        "aeron_format_date",
        "C ignores a `localtime_r` failure, so a timestamp whose year does not fit the C `int` of `struct tm` formats as garbage.",
    ),
    (
        "aeron_format_number_to_locale",
        "C calls `setlocale`, which races any other thread using the locale; call it while no other thread changes the locale.",
    ),
];

/// Calls that are slower than they look, with the `Cost:` line their docs carry. Found by reading
/// Aeron C and the wrapper
const COST_FNS: &[(&str, &str)] = &[
    (
        "aeron_archive_persistent_subscription_poll",
        PERSISTENT_SUBSCRIPTION_POLL_COST,
    ),
    (
        "aeron_archive_persistent_subscription_controlled_poll",
        PERSISTENT_SUBSCRIPTION_POLL_COST,
    ),
    (
        "aeron_archive_poll_for_error_response",
        "Cost: every call takes a mutex in Aeron C. The `_as_string` and `_into` forms also clear the whole buffer on every call, and `_as_string` allocates it. Use `poll_for_error` in a loop.",
    ),
    (
        "aeron_context_set_pre_touch_mapped_memory",
        "Touch a new log buffer's memory when the stream is added, so that the first messages do not pay for it. Cost: adding a stream then takes longer.",
    ),
];

const PERSISTENT_SUBSCRIPTION_POLL_COST: &str = "Cost: every call polls the subscription's own Archive client before it reads messages, and reads the native pointer with an acquire load. The first message that spans fragments, and a larger one, allocates a buffer that you cannot reserve. When you need neither replay nor the join to live, poll a plain subscription with a reserved assembler.\n\nUse `poll_messages` or `controlled_poll_messages`, never both on one subscription: each has its own buffer for a long message.";

/// The [`CAVEAT_FNS`] or [`COST_FNS`] line of a call. No call is in both
fn caveat_doc(fn_name: &str) -> Option<TokenStream> {
    let (_, note) = CAVEAT_FNS.iter().chain(COST_FNS).find(|(name, _)| *name == fn_name)?;
    Some(quote! { #[doc = ""] #[doc = #note] })
}

const PROPERTIES_LOAD_CAVEAT: &str = "C sets each property with `setenv`, which races any other thread reading or writing the environment, so load properties during start-up, before other threads run.";

/// Calls whose C trusts an argument that the wrapper checks before the call, returning an
/// error instead, found by reading Aeron C: `(C function, Rust condition that is true for a bad
/// argument, error message)`. Each check covers the whole contract that the argument-shape
/// rules or [`UNCHECKED_BUFFER_FNS`] would otherwise give the call, so a listed call drops
/// those reasons and keeps only the others (raw pointers, driver internals). Every check is a
/// length, alignment or `None` test, or a scan of a buffer that C then walks anyway; none is on
/// a hot path. A call whose return type is not a `Result` returns one
const CHECKED_FNS: &[(&str, &str, &str)] = &[
    ("aeron_parse_get_line", "line.is_empty()", "line must not be empty"),
    ("aeron_file_resolve", "buffer.is_empty()", "buffer must not be empty"),
    (
        "aeron_cnc_resolve_filename",
        "filename_buffer.is_empty()",
        "filename_buffer must not be empty",
    ),
    (
        "aeron_loss_reporter_resolve_filename",
        "filename_buffer.is_empty()",
        "filename_buffer must not be empty",
    ),
    (
        "aeron_temp_filename",
        "filename.len() < 4096",
        "filename must hold at least AERON_MAX_PATH (4096) bytes",
    ),
    (
        "aeron_realpath",
        "resolved_path.len() < 4096",
        "resolved_path must hold at least AERON_MAX_PATH (4096) bytes, as C writes up to PATH_MAX",
    ),
    (
        "aeron_error_log_exists",
        "!(buffer.as_ptr() as usize).is_multiple_of(4)",
        "buffer must be 4-byte aligned",
    ),
    (
        "aeron_error_log_read",
        "!(buffer.as_ptr() as usize).is_multiple_of(4)",
        "buffer must be 4-byte aligned",
    ),
    ("aeron_is_driver_active", "log_func.is_none()", "log_func must be set"),
    ("aeron_lookup_interfaces", "func.is_none()", "func must be set"),
    (
        "aeron_lookup_interfaces_from_ifaddrs",
        "func.is_none()",
        "func must be set",
    ),
    (
        "aeron_address_split",
        "!address_split_is_valid(address_str, false)",
        "address_str has brackets, %, : or / out of order",
    ),
    (
        "aeron_interface_split",
        "!address_split_is_valid(interface_str, true)",
        "interface_str has brackets, %, : or / out of order",
    ),
    (
        "aeron_interface_parse_and_resolve",
        "!address_split_is_valid(interface_str, true)",
        "interface_str has brackets, %, : or / out of order",
    ),
];

/// Arguments with one right value, which follows from the Rust type beside them: `(C function,
/// argument, value)`. The wrapper fills them in, so they leave the Rust signature. A length
/// belongs here only as the byte size of the one struct the wrapper passes by reference. A count
/// of structs never does: C takes an array, and only the caller knows how long it is
const DERIVED_ARGS: &[(&str, &str, &str)] = &[
    // C returns the default for a missing parameter, which the wrapper reports as `None`
    ("aeron_uri_get_int64", "default_val", "0"),
    (
        "aeron_bind",
        "address_length",
        "std::mem::size_of::<sockaddr>() as socklen_t",
    ),
];

pub(crate) fn derived_arg(fn_name: &str, arg_name: &str) -> Option<TokenStream> {
    DERIVED_ARGS
        .iter()
        .find(|(function, argument, _)| (*function, *argument) == (fn_name, arg_name))
        .map(|(_, _, value)| TokenStream::from_str(value).expect("valid derived argument"))
}

/// Calls that take a printf format for a diagnostic. The wrapper takes the text as `message` and
/// passes it as the argument of `%s`, so a `%` in it is only text
const MESSAGE_FNS: &[&str] = &["aeron_err_set", "aeron_err_append"];

pub(crate) fn is_message_format(fn_name: &str, arg_name: &str) -> bool {
    arg_name == "format" && MESSAGE_FNS.contains(&fn_name)
}

/// The check of a [`CHECKED_FNS`] call: an early return of the error when the condition holds
fn argument_check(fn_name: &str) -> Option<TokenStream> {
    checked_fn(fn_name, |_| true)
}

/// The check for a closure variant, whose callback is a closure rather than an `Option`, so a
/// callback check has nothing to test
fn closure_argument_check(fn_name: &str) -> Option<TokenStream> {
    checked_fn(fn_name, |condition| !condition.contains(".is_none()"))
}

fn checked_fn(fn_name: &str, applies: impl Fn(&str) -> bool) -> Option<TokenStream> {
    CHECKED_FNS
        .iter()
        .find(|(name, condition, _)| *name == fn_name && applies(condition))
        .map(|(_, condition, message)| {
            let condition = TokenStream::from_str(condition).expect("valid check condition");
            quote! {
                if #condition {
                    return Err(AeronCError::with_message(-1, #message));
                }
            }
        })
}

const LOCAL_SOCKADDRS_SAFETY: &str = "C writes each address and a NUL into an iovec's `iov_base`, trusting `iov_len` as its size. Every iovec up to the count must point to `iov_len` writable bytes. `local_addresses` returns the same addresses as text.";

const ERROR_LOG_SAFETY: &str = "C reads the buffer as 4-byte aligned error log entries, so it must be 4-byte aligned. A live mapping of the driver's error log is written while it is read, so it must not come from memory Rust assumes is unchanging, such as a slice of an immutable buffer.";

const ADDRESS_SPLIT_SAFETY: &str =
    "Supply a well-formed address because out-of-order delimiters can make C copy past the destination.";

const RESOURCE_COMMAND_SAFETY: &str = "C stores the pointer arguments in a command that the native resource agent's thread runs later, so every pointer argument must stay valid, and unused by anything else, until that command has completed.";

const DRIVER_ACTIVE_SAFETY: &str = "C calls `log_func` without checking it is set, so it must not be `None`.";

const LOOKUP_INTERFACES_SAFETY: &str = "C calls the callback without checking it is set, so it must not be `None`.";

/// Whether a member of a client or driver context sets or reads an idle strategy. None gets a
/// wrapper, whatever its role: a running thread keeps a pointer to its strategy, which C frees
/// when a setter replaces it, and C's name for a strategy can be wrong. The hand-written API takes
/// `NativeIdleStrategy` when it creates the context, and reads it back
fn has_idle_strategy_api(type_name: &str, member: &str) -> bool {
    matches!(type_name, "aeron_context_t" | "aeron_driver_context_t") && member.contains("idle_strategy")
}

/// Calls whose C trusts a caller's buffer or input beyond what the wrapper can check, found by
/// reading Aeron C, with what the caller must ensure. A name table, because the signature is a
/// plain buffer, string or callback like any other safe call
const UNCHECKED_BUFFER_FNS: &[(&str, &str)] = &[
    (
        "aeron_exclusive_publication_offer_block",
        "Supply a 4-byte aligned block of complete data frames because C and subscribers trust the frame lengths. Use `offer` for a message payload.",
    ),
    ("aeron_error_log_exists", ERROR_LOG_SAFETY),
    ("aeron_error_log_read", ERROR_LOG_SAFETY),
    ("aeron_address_split", ADDRESS_SPLIT_SAFETY),
    ("aeron_interface_split", ADDRESS_SPLIT_SAFETY),
    ("aeron_interface_parse_and_resolve", ADDRESS_SPLIT_SAFETY),
    ("aeron_find_interface", ADDRESS_SPLIT_SAFETY),
    ("aeron_find_unicast_interface", ADDRESS_SPLIT_SAFETY),
    (
        "aeron_driver_native_resource_agent_proxy_parse_udp_channel",
        RESOURCE_COMMAND_SAFETY,
    ),
    (
        "aeron_driver_native_resource_agent_proxy_free_log_buffer",
        "C hands both pointers to a command that the native resource agent's thread runs later, and that command passes each to `aeron_free`. Both must be allocations C owns, from `aeron_alloc`, and the caller must not use or free them again.",
    ),
    (
        "aeron_driver_native_resource_agent_proxy_resolve_address",
        RESOURCE_COMMAND_SAFETY,
    ),
    (
        "aeron_driver_native_resource_agent_proxy_map_log_buffer",
        RESOURCE_COMMAND_SAFETY,
    ),
    ("aeron_is_driver_active", DRIVER_ACTIVE_SAFETY),
    (
        "aeron_is_driver_active_with_cnc",
        "Keep a complete CnC file mapped and pass a non-null log function because C reads the mapping and calls the function unchecked. Use `Aeron::is_driver_active` to let Aeron open the file.",
    ),
    (
        "aeron_archive_context_set_credentials_supplier",
        "Each supplier must accept the registered state and return null or credentials that remain valid until `on_free`, since C reads them after the callback returns. Prefer `set_credentials_supplier_handler`.",
    ),
    (
        "aeron_driver_context_bindings_clientd_get_or_find_first_free_entry",
        "C stores the `name` pointer in the entry without copying it, so the name must outlive the context. The returned entry array moves when an interceptor is added; do not keep the entry across that.",
    ),
    ("aeron_lookup_interfaces", LOOKUP_INTERFACES_SAFETY),
    ("aeron_lookup_interfaces_from_ifaddrs", LOOKUP_INTERFACES_SAFETY),
    (
        "aeron_set_getifaddrs",
        "Install a matching, non-null allocation and free pair while no lookup is running, since C stores both globally and calls them unchecked. Use `lookup_interfaces` for normal interface discovery.",
    ),
    (
        "aeron_driver_context_set_udp_channel_transport_bindings",
        "Keep the transport table, its metadata texts, callbacks and state valid until the last clone of this context closes, because the context reads the table after the driver has gone too. Use `set_native_transport_bindings` to retain the table.",
    ),
    (
        "aeron_set_thread_affinity_on_start",
        "Pass a live driver context as `state` because C reads the agent affinity fields through that pointer.",
    ),
    (
        "aeron_freeifaddrs",
        "Free a list returned by the matching `getifaddrs` exactly once because all entry pointers dangle afterwards. Use `Aeron::lookup_interfaces` to manage the list.",
    ),
    (
        "aeron_poll",
        "C passes the array to `poll` with `nfds` as its length, so `nfds` must not exceed the number of `pollfd` entries starting at this one.",
    ),
    ("aeron_publication_local_sockaddrs", LOCAL_SOCKADDRS_SAFETY),
    ("aeron_exclusive_publication_local_sockaddrs", LOCAL_SOCKADDRS_SAFETY),
    ("aeron_subscription_local_sockaddrs", LOCAL_SOCKADDRS_SAFETY),
    ("aeron_local_sockaddr_find_addrs", LOCAL_SOCKADDRS_SAFETY),
    (
        "aeron_temp_filename",
        "C copies text into the buffer with `strncpy`, which writes no terminating NUL when the text fills it, and then calls `strlen` on it, which reads past its end. The buffer must be at least `AERON_MAX_PATH` (4096) bytes.",
    ),
    (
        "aeron_loss_reporter_read",
        "Pass the complete mapping of the driver's `loss-report.dat`, 8-byte aligned. C trusts the lengths in each entry, so any other bytes can make it read past the end of the buffer.",
    ),
    (
        "aeron_counters_reader_foreach_metadata",
        "Pass the complete mapping of the driver's counters metadata, 8-byte aligned. C trusts the label length in each 512-byte record, so any other bytes can make it read past the end of the buffer.",
    ),
    (
        "aeron_parse_get_line",
        "C copies up to `line.len() - 1` bytes without checking that `line` is not empty: an empty `line` wraps that count and is written past its end. `line` must not be empty.",
    ),
    (
        "aeron_file_resolve",
        "C writes a NUL at `buffer[len - 1]` without checking the length, so an empty buffer is written before its start. The buffer must not be empty.",
    ),
    (
        "aeron_cnc_resolve_filename",
        "C writes a NUL at `buffer[len - 1]` without checking the length, so an empty buffer is written before its start. The buffer must not be empty.",
    ),
    (
        "aeron_loss_reporter_resolve_filename",
        "C writes a NUL at `buffer[len - 1]` without checking the length, so an empty buffer is written before its start. The buffer must not be empty.",
    ),
    (
        "aeron_tagged_flow_control_strategy_to_string",
        "C reads the strategy's state as a min or tagged flow control strategy's, unsynchronised with the sender thread that updates it, and writes a NUL at `buffer[len - 1]` and then up to `len - 1` bytes of text without checking the length, so an empty buffer is written outside. The strategy must be a min or tagged flow control strategy, the buffer must not be empty, and the driver must not be running the strategy, because a read concurrent with the sender thread's write is a data race.",
    ),
];

/// Output slots, audited by reading Aeron C: plain structs that a caller allocates empty and
/// another handle's native call fills with views into memory it does not keep alive. Their own
/// methods then follow stored pointers, so they are `unsafe` (see [`CWrapper::is_output_slot`]).
/// No structural rule separates them from a struct that fills itself, such as a mapped file, or
/// from a record to read, so a new slot is added here after review
const OUTPUT_SLOT_TYPES: &[(&str, &str)] = &[(
    "aeron_buffer_claim_t",
    "`try_claim_raw` stores pointers into the term buffer, which the claim neither keeps open nor locks",
)];

/// The media driver's internal objects: its agents, the proxies that queue commands to them, and
/// the endpoints, publications, images, buffers and strategies they run. Their C functions free,
/// store across threads or trust what they are given as the driver's own threads built it (a
/// proxy keeps borrowed pointers, `on_free_log_buffer` frees its command's,
/// `on_add_send_destination` reads past its command, a zeroed endpoint has no transport), so
/// every method that calls one is `unsafe`. `driver_only_types_are_classified` makes each new
/// driver-only type land here or in the `DRIVER_PUBLIC_TYPES`
const DRIVER_INTERNAL_TYPES: &[&str] = &[
    "aeron_broadcast_transmitter_t",
    "aeron_client_t",
    "aeron_clock_cache_t",
    "aeron_congestion_control_strategy_t",
    "aeron_counters_manager_t",
    "aeron_data_packet_dispatcher_t",
    "aeron_deque_t",
    "aeron_distinct_error_log_t",
    "aeron_driver_conductor_t",
    "aeron_driver_conductor_proxy_t",
    "aeron_driver_native_resource_agent_t",
    "aeron_driver_native_resource_agent_proxy_t",
    "aeron_driver_receiver_t",
    "aeron_driver_receiver_proxy_t",
    "aeron_driver_sender_t",
    "aeron_driver_sender_proxy_t",
    "aeron_driver_uri_publication_params_t",
    "aeron_feedback_delay_generator_state_t",
    "aeron_flow_control_strategy_t",
    "aeron_ipc_publication_t",
    "aeron_loss_detector_t",
    "aeron_mpsc_rb_t",
    "aeron_network_publication_t",
    "aeron_publication_image_t",
    "aeron_receive_channel_endpoint_t",
    "aeron_receive_destination_t",
    "aeron_retransmit_handler_t",
    "aeron_send_channel_endpoint_t",
    "aeron_spsc_concurrent_array_queue_t",
    "aeron_spsc_rb_t",
    "aeron_subscribable_t",
    "aeron_subscription_link_t",
    "aeron_system_counters_t",
    "aeron_udp_channel_data_paths_t",
    "aeron_udp_channel_interceptor_bindings_t",
    "aeron_udp_channel_t",
    "aeron_udp_destination_tracker_t",
    "aeron_wildcard_port_manager_t",
];

/// Driver-only types whose calls keep the usual rules: the public API in `aeronmd.h`, and
/// operating-system structs whose helpers act on the one value given (the two that do not,
/// `aeron_freeifaddrs` and `aeron_poll`, are in [`UNCHECKED_BUFFER_FNS`])
const DRIVER_PUBLIC_TYPES: &[&str] = &[
    // Values used directly by Rust extensions and counter readers.
    "aeron_duty_cycle_tracker_t",
    "aeron_port_manager_t",
    "aeron_system_counter_t",
    "aeron_position_t",
    "aeron_driver_t",
    "aeron_driver_context_t",
    "ifaddrs",
    "in6_addr",
    "in_addr",
    "pollfd",
    "sockaddr_storage",
    "timespec",
];

/// Native objects whose agent threads change their fields while they run, audited by reading
/// Aeron C: a by-value copy or a pointer follow can race those threads (see
/// [`CWrapper::runs_native_threads`]). A context is listed with the object that takes it. A name
/// list, because no structural rule tells them apart from objects with no threads
const NATIVE_THREAD_TYPES: &[(&str, &str)] = &[
    ("aeron_t", "`start` runs the client conductor agent thread"),
    (
        "aeron_context_t",
        "the conductor reads and writes the client's context while it runs",
    ),
    (
        "aeron_driver_t",
        "`start` runs the driver's conductor, sender and receiver agents",
    ),
    (
        "aeron_driver_context_t",
        "the driver agents read and write its context while they run",
    ),
];

/// Safe methods that may run on the client conductor thread while another thread polls. Image
/// callbacks lend their subscription and image to that thread (see
/// [`lent_to_conductor_callbacks`]), and any other safe method of a lent type exists only on
/// the owning handle: polls and `reject` read the subscriber position without
/// synchronisation, and `is_connected` and `image_count` move the image list on, which lets
/// the conductor free a list the polling thread may still be reading. Checked by reading Aeron
/// C: each entry reads only fields fixed at creation, counters or acquire loads. A missing
/// entry is safe, as the method then needs the owning handle
const CONDUCTOR_THREAD_SAFE_FNS: &[&str] = &[
    // Only increments the image's atomic reference count.
    "aeron_subscription_image_retain",
    "aeron_image_constants",
    "aeron_image_is_closed",
    // An acquire load of the closed flag, then the final position or one aligned 8-byte load of the
    // position counter. A replay's unavailable handler is the last place that sees its image.
    "aeron_image_position",
    "aeron_image_end_of_stream_position",
    "aeron_image_is_end_of_stream",
    "aeron_image_active_transport_count",
    "aeron_image_is_publication_revoked",
    "aeron_subscription_constants",
    "aeron_subscription_is_closed",
    "aeron_subscription_channel_status",
    "aeron_subscription_local_sockaddrs",
    "aeron_subscription_resolved_endpoint",
    "aeron_subscription_try_resolve_channel_endpoint_port",
];

/// Text getters that get no `_into` or `_as_string` helper: those cut the text at a capacity
/// the caller guesses. aeron_custom.rs hand-writes a form that grows instead.
const GROWING_TEXT_FNS: &[&str] = &[
    "aeron_subscription_resolved_endpoint",
    "aeron_subscription_try_resolve_channel_endpoint_port",
];

/// Native output records with a lifetime-bound `get_*` form. Filling a caller's record
/// needs a contract only if a safe operation can follow a pointer after the owner drops.
const POINTER_OUTPUT_METHODS: &[&str] = &["constants", "buffers", "values", "get_buffers"];

/// (C function, argument index) where C replaces the record's addresses before using them.
/// A map may read the requested length, but never follows the previous address.
const ADDRESS_OUTPUT_ARGS: &[(&str, usize)] = &[
    ("aeron_map_new_file", 0),
    ("aeron_map_existing_file", 0),
    ("aeron_map_readonly_file", 0),
    ("aeron_cnc_map_existing_file_and_load_metadata", 1),
    ("aeron_cnc_map_readonly_file_and_load_metadata", 1),
];

/// C calls that get no wrapper, because a hand-written method with another name does the job
/// better: `(C function, its replacement)`. A replacement of the same name needs no entry
const REPLACED_FNS: &[(&str, &str)] = &[
    // The C name says that a client sends the heartbeat. The driver writes it
    ("aeron_cnc_to_driver_heartbeat", "driver_heartbeat_ms"),
    // Rust always owns the client, so there is nothing to choose
    ("aeron_archive_context_set_owns_aeron_client", "set_aeron"),
    // C reads the directory only to create a client of its own, and a connection takes yours
    ("aeron_archive_context_set_aeron_directory_name", "set_aeron"),
    // This setter frees a value that a driver copied the pointer of when it was created. Every
    // other context setter with a wrapper frees only what C has finished with
    ("aeron_driver_context_set_resolver_name", "new_with_resolver_name"),
    // C runs the main loop of any driver, however it started and on any thread. The handle that a
    // start returns has the main loop only if the caller asked to run it
    ("aeron_driver_start", "start and start_manual"),
    ("aeron_driver_main_do_work", "ManualAeronDriver::do_work"),
    ("aeron_driver_main_idle_strategy", "ManualAeronDriver::idle"),
];

/// Fields that hold a null handle until something sets them: `(struct, field)`. Their getters
/// return `Option`
const NULLABLE_FIELDS: &[(&str, &str)] = &[("aeron_archive_replication_params_t", "encoded_credentials")];

/// Numbers that are `AERON_NULL_VALUE` when there is nothing to say: `(struct, field)`. Their getters
/// return `Option`. A DELETE signal has no subscription and no position, and the poller has none
/// until a response brings one
const NULLABLE_NUMBERS: &[(&str, &str)] = &[
    ("aeron_archive_recording_signal_t", "subscription_id"),
    ("aeron_archive_recording_signal_t", "position"),
    ("aeron_archive_control_response_poller_t", "recording_id"),
    ("aeron_archive_control_response_poller_t", "subscription_id"),
    ("aeron_archive_control_response_poller_t", "position"),
];

/// Handles whose C struct is private to Aeron: its fields are not part of the C API and change
/// between versions. They get no field getters. `get_inner_ref` still reads any field
const PRIVATE_STRUCTS: &[&str] = &[
    "aeron_archive_t",
    "aeron_archive_context_t",
    "aeron_driver_t",
    "aeron_driver_context_t",
];

/// Records whose native operations accept an empty value. Layout alone cannot
/// distinguish an optional pointer from one that C follows unconditionally.
const ZEROED_EMPTY_TYPES: &[&str] = &[
    // These callback fields are read as options or filled by C. The standalone
    // idle functions take their own state and never invoke a record's callbacks.
    "aeron_idle_strategy_t",
    "aeron_subscription_constants_t",
    "aeron_flow_control_strategy_supplier_func_table_entry_t",
    // The archive checks each callback for null before invoking it.
    "aeron_archive_credentials_supplier_t",
    "aeron_archive_persistent_subscription_listener_t",
    // Map calls fill empty destinations. Unmapping and reading a raw CnC
    // mapping require separate contracts.
    "aeron_mapped_file_t",
    "aeron_mapped_raw_log_t",
    // Only heap storage supports parsing. Printing skips absent fields and
    // parameter lookups stop at length zero without following the array.
    "aeron_uri_t",
    "aeron_uri_params_t",
    // Interface lookup skips entries with no address. Freeing the list is unsafe.
    "ifaddrs",
];

/// Struct-pointer callback arguments that C may pass as null, found by reading Aeron C:
/// `(callback type, argument)`. The handler gets them as `Option`. `aeron_lookup_interfaces`
/// passes each `getifaddrs` record's `ifa_netmask`, which is null for some interfaces, and the
/// archive connect hands a credentials supplier's `on_free` the initial credentials, which are
/// null when the supplier gave none (`aeron_archive_async_connect.c`)
const NULLABLE_CALLBACK_ARGS: &[(&str, &str)] = &[
    ("aeron_ifaddr_func_t", "netmask"),
    ("aeron_archive_credentials_free_func_t", "credentials"),
];

/// Getters whose C returns NULL in ordinary use, so they return `Option`. A replay merge has no
/// image until it finds the replay's (`aeron_archive_replay_merge.c`), and an archive context has no
/// client until `set_aeron`
const NULLABLE_GETTERS: &[&str] = &["aeron_archive_replay_merge_image", "aeron_archive_context_get_aeron"];

fn nullable_callback_arg(handler: &CHandler, arg: &Arg) -> bool {
    NULLABLE_CALLBACK_ARGS.contains(&(handler.type_name.as_str(), arg.name.as_str()))
}

/// A native operation whose preconditions the Rust signature cannot express.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnsafeReason {
    /// Driver-context suppliers expose raw callbacks without clientd arguments
    RawCallbackArgs,
    RawPointerArgs,
    /// A setter passes a value C frees later (see [`crate::arg_classifier::is_c_owned_set_type`])
    CTakesOwnership,
    OutputHasPointers,
    RawLifecycle,
    /// A method of an output slot (see [`CWrapper::is_output_slot`])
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
    /// A byte buffer passed with a `sockaddr_storage` source address: a frame the driver received
    /// and its receive path already checked, which the handler reads as protocol headers
    ReceivedFrame,
    /// See [`UNCHECKED_BUFFER_FNS`]
    UncheckedBuffer(&'static str),
    /// See [`DRIVER_INTERNAL_TYPES`]
    DriverInternal,
    /// Invoker mode runs conductor commands on the caller, including in Drop.
    ConductorThread,
}

impl UnsafeReason {
    fn safety_doc(self, method: &Method) -> &'static str {
        let name = method.fn_name.as_str();
        if self == Self::RawLifecycle
            && let Some((_, text)) = RAW_LIFECYCLE_FNS.iter().find(|(function, _)| *function == name)
        {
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
            Self::RawPointerArgs if name == "aeron_mutex_destroy" => {
                "Keep `mutex` in stable, aligned storage until destruction completes."
            }
            Self::RawPointerArgs if method.arguments.iter().any(|arg| arg.base_type() == "aeron_mutex_t") => {
                "Keep `mutex` in stable, aligned storage. Initialise it once before locking and unlock only from the owning thread."
            }
            Self::RawPointerArgs | Self::RawLifecycle if name == "aeron_free" => {
                "Pass null or the base of a live Aeron allocation as `ptr`. Free it exactly once after all users finish."
            }
            Self::RawPointerArgs => match name {
                "aeron_uri_parse_decimal" => {
                    "`value` must point to writable, aligned storage for one `long long`. C writes the result on success."
                }
                "aeron_thread_get_affinity" => {
                    "`cpu_affinity` must point to a writable byte for the selected CPU index."
                }
                "aeron_uri_get_ats" => {
                    "`uri_ats_status` must point to writable, aligned storage for one ATS status, even on a parse error."
                }
                "aeron_res_header_entry_length" => {
                    "`res` must point to `remaining` readable bytes aligned for the resolution header. C reads the type and name length."
                }
                "aeron_uri_find_param_value" => {
                    "Keep `uri_params`, its full parameter array and the NUL-terminated keys and values readable throughout the lookup."
                }
                "aeron_driver_context_apply_cpuset_affinity" => {
                    "`cpus` must point to an aligned array of `cpu_count` readable C integers."
                }
                "aeron_getsockopt" => {
                    "`optlen` must point to a writable `socklen_t` initialised to the capacity of `optval` in bytes. Both outputs must be exclusively writable."
                }
                "aeron_setsockopt" => "`optval` must point to `optlen` readable bytes for the selected option.",
                "aeron_send" => "`buf` must point to `len` readable bytes for the send.",
                "aeron_find_interface" => {
                    "C writes the address to `if_addr` and an unsigned integer through `if_index`. Provide exclusive, aligned storage for both."
                }
                "aeron_find_unicast_interface" => {
                    "C writes the address to `interface_addr` and an unsigned integer through `interface_index`. Provide exclusive, aligned storage for both."
                }
                "aeron_fprintf" => "`stream` must be an open, writable C stream for the whole call.",
                "aeron_ftell" => "`stream` must be an open C stream for the whole call.",
                "aeron_archive_persistent_subscription_context_set_listener" => {
                    "`listener` must point to a readable, initialised listener while C copies it."
                }
                "aeron_driver_context_set_udp_channel_transport_bindings" => {
                    "`value` must point to an initialised transport table."
                }
                "aeron_set_thread_affinity_on_start" => "Exclude concurrent changes to the affinity fields in `state`.",
                _ => {
                    "Provide aligned storage for the full native count, with readable inputs and exclusively writable outputs."
                }
            },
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
                        && method
                            .arguments
                            .iter()
                            .any(|arg| arg.base_type().starts_with("aeron_mapped_")) =>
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
            Self::ReceivedFrame => {
                "Supply complete, aligned frames with valid lengths because C reads the headers without checking the slice bounds. Never pass shared bytes on a channel that writes receive timestamps."
            }
            Self::UncheckedBuffer(text) => text,
            Self::DriverInternal => {
                "Use driver-initialised objects on their owning thread and keep all command arguments alive until execution. The driver follows queued pointers after the call returns."
            }
            Self::ConductorThread => {
                "Set this before `Aeron::new`, and never change it on this context afterwards, because the running client reads it again. In invoker mode, every client call and every drop or close of a client resource must happen on the thread that calls `main_do_work`."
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
    fn is_raw_lifecycle(&self, type_name: &str) -> bool {
        let fn_name = self.fn_name.as_str();
        RAW_LIFECYCLE_FNS.iter().any(|(name, _)| *name == fn_name)
            || (RAW_LIFECYCLE_SUFFIXES.iter().any(|suffix| fn_name.ends_with(suffix))
                && !NOT_RAW_LIFECYCLE_FNS.contains(&fn_name))
            || fn_name.starts_with("aeron_async_remove_")
            // `aeron_async_add_*_cancel` on the client; the async handle's own `cancel` is safe
            || (type_name == "aeron_t" && fn_name.ends_with("_cancel"))
            // `*_init` with arguments re-initialises live native state; the plain `new` is safe
            || (fn_name.ends_with("_init") && self.arguments.len() > 1)
    }

    fn is_checked(&self) -> bool {
        CHECKED_FNS.iter().any(|(name, _, _)| *name == self.fn_name)
    }

    fn unchecked_buffer(&self) -> Option<UnsafeReason> {
        UNCHECKED_BUFFER_FNS
            .iter()
            .find(|(name, _)| *name == self.fn_name && !self.is_checked())
            .map(|(_, text)| UnsafeReason::UncheckedBuffer(text))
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
        let output_has_pointers = POINTER_OUTPUT_METHODS.contains(&method.struct_method_name.as_str())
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
                .any(|arg| crate::arg_classifier::is_c_owned_set_type(&arg.c_type));
        let raw_pointer_args = !IGNORED_NATIVE_POINTERS.contains(&fn_name)
            && fn_arguments.iter().any(|arg| {
                matches!(syn::parse2::<syn::FnArg>(arg.clone()),
                Ok(syn::FnArg::Typed(arg)) if matches!(*arg.ty, Type::Ptr(_)))
            });
        // Driver-context suppliers expose raw callbacks without clientd arguments
        let raw_callback_args = type_name == "aeron_driver_context_t"
            && fn_arguments.iter().any(|arg| {
                matches!(syn::parse2::<syn::FnArg>(arg.clone()),
                    Ok(syn::FnArg::Typed(arg)) if matches!(*arg.ty, Type::Path(ref path)
                        if path.path.segments.last().is_some_and(|segment|
                            callback_aliases.contains(&segment.ident.to_string()))))
            });
        let follows_slot_pointers = wrappers.get(type_name).is_some_and(CWrapper::is_output_slot);
        let variadic = method.variadic && !MESSAGE_FNS.contains(&fn_name);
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
        // The wrapper checks or fills in the argument these rules are about (see `CHECKED_FNS`
        // and `DERIVED_ARGS`)
        let handled = method.is_checked()
            || method
                .arguments
                .iter()
                .any(|arg| derived_arg(fn_name, &arg.name).is_some());
        let struct_array = struct_array && !handled;
        let trusted_length = trusted_length && !handled;
        let received_frame = method
            .arguments
            .iter()
            .any(|arg| arg.c_type.contains("sockaddr_storage"))
            && method
                .arguments
                .iter()
                .any(|arg| arg.is_any_pointer() && arg.base_type() == "u8");
        Self(
            [
                (raw_callback_args, UnsafeReason::RawCallbackArgs),
                (raw_pointer_args, UnsafeReason::RawPointerArgs),
                (c_takes_ownership, UnsafeReason::CTakesOwnership),
                (output_has_pointers, UnsafeReason::OutputHasPointers),
                (method.is_raw_lifecycle(type_name), UnsafeReason::RawLifecycle),
                (follows_slot_pointers, UnsafeReason::FollowsSlotPointers),
                (variadic, UnsafeReason::Variadic),
                (struct_array, UnsafeReason::StructArray),
                (trusted_length, UnsafeReason::TrustedLength),
                (received_frame, UnsafeReason::ReceivedFrame),
                (DRIVER_INTERNAL_TYPES.contains(&type_name), UnsafeReason::DriverInternal),
                (
                    fn_name == "aeron_context_set_use_conductor_agent_invoker",
                    UnsafeReason::ConductorThread,
                ),
            ]
            .into_iter()
            .filter_map(|(applies, reason)| applies.then_some(reason))
            .chain(method.unchecked_buffer())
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
    SYNC_HANDLER_TYPES.iter().any(|t| c_type.contains(t))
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
    pub closure_type_name: TokenStream,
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

    pub fn get_new_return_type(&self, convert_errors: bool, use_ref_for_cwrapper: bool) -> TokenStream {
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
        if convert_errors && self.original.is_c_raw_int() {
            return quote! { Result<i32, AeronCError> };
        }
        if self.original.is_c_string() {
            if self.owned_strings {
                return quote! { String };
            }
            // if incoming argument use &CString
            if !convert_errors && use_ref_for_cwrapper {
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
    /// A `nullable` struct argument (see `NULLABLE_CALLBACK_ARGS`) comes in as an `Option`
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
        self.get_new_return_type(false, false)
    }

    /// Turns the raw C argument into the type from [`Self::get_callback_arg_type`]. For a struct
    /// pointer `header` this gives `&AeronHeader::from_ptr(header)` when `is_callback_only` (no
    /// safe `From` there) and `&AeronImage::from(image)` otherwise
    pub fn handle_c_to_rs_callback_arg(&self, arg: TokenStream, handlers: &[CHandler], nullable: bool) -> TokenStream {
        let Some(wrapper) = self.callback_wrapper() else {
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
                if let ArgProcessing::StringWithLength(args) = &self.original.processing {
                    let length = &args[1].as_ident();
                    return quote! { if #result.is_null() { String::new() } else { std::str::from_utf8(std::slice::from_raw_parts(#result as *const u8, #length.try_into().unwrap())).unwrap_or("").to_owned() } };
                }
                return quote! { if #result.is_null() { String::new() } else { unsafe { std::ffi::CStr::from_ptr(#result).to_str().unwrap_or("").to_owned() } } };
            }
            if let ArgProcessing::StringWithLength(args) = &self.original.processing {
                let length = &args[1].as_ident();
                return quote! { if #result.is_null() { ""} else { std::str::from_utf8(std::slice::from_raw_parts(#result as *const u8, #length.try_into().unwrap())).unwrap_or("")}};
            } else {
                return quote! { if #result.is_null() { ""} else { unsafe { std::ffi::CStr::from_ptr(#result).to_str().unwrap_or("") } } };
            }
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
    /// *retained* handlers (see `SYNC_HANDLER_TYPES`) get the `'static` bound.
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
                let suffix = if UNWIND_HANDLER_TYPES.contains(&handler.c_type.as_str()) {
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
    /// The C struct is forward-declared only (bindgen's `_unused: [u8; 0]`), directly or via a
    /// typedef. bindgen derives no `Copy`/`Clone` for it, and copying one by value copies nothing
    pub opaque: bool,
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
            !DRIVER_INTERNAL_TYPES.contains(&other.type_name.as_str())
                && (other.fields.iter().any(|field| field.base_type() == self.type_name)
                    || other.methods.iter().any(|method| {
                        method.arguments.iter().enumerate().any(|(index, arg)| {
                            arg.base_type() == self.type_name
                                && !(index == 1 && POINTER_OUTPUT_METHODS.contains(&method.struct_method_name.as_str()))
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
                for (index, arg) in method.arguments.iter().enumerate() {
                    if arg.base_type() != self.type_name {
                        continue;
                    }
                    if ADDRESS_OUTPUT_ARGS.contains(&(method.fn_name.as_str(), index)) {
                        filled = true;
                    } else if !method.is_raw_lifecycle(&owner.type_name) && method.unchecked_buffer().is_none() {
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
        if self.is_output_slot() {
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

    /// A struct that callers allocate empty for another handle's native call to fill: a type in
    /// [`OUTPUT_SLOT_TYPES`]. Zeroed storage is a valid slot. Its methods act on the pointers
    /// that call stored, which Rust cannot tie to the filling handle, so they are `unsafe`
    pub(crate) fn is_output_slot(&self) -> bool {
        OUTPUT_SLOT_TYPES.iter().any(|(name, _)| *name == self.type_name)
    }

    /// A value that a handle lent to the conductor thread can fill through one of its safe
    /// methods, such as an image's constants
    fn filled_by_lent_handle(&self, wrappers: &BTreeMap<String, CWrapper>, handlers: &[CHandler]) -> bool {
        wrappers
            .values()
            .filter(|wrapper| lent_to_conductor_callbacks(wrapper, handlers))
            .flat_map(|wrapper| &wrapper.methods)
            .filter(|method| CONDUCTOR_THREAD_SAFE_FNS.contains(&method.fn_name.as_str()))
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

    /// A native object whose agent threads change its fields while it runs: a type in
    /// [`NATIVE_THREAD_TYPES`]
    pub(crate) fn runs_native_threads(&self) -> bool {
        NATIVE_THREAD_TYPES.iter().any(|(name, _)| *name == self.type_name)
    }

    fn has_invalid_zero(&self) -> bool {
        self.fields
            .iter()
            .any(|field| self.native_types.facts(&field.as_type()).zero_valid == Some(false))
    }

    pub fn find_methods(&self, name: &str) -> Vec<Method> {
        self.methods
            .iter()
            .filter(|m| m.struct_method_name == name)
            .cloned()
            .collect_vec()
    }

    pub fn find_unique_method(&self, name: &str) -> Option<Method> {
        let results = self.find_methods(name);
        if results.len() == 1 {
            results.into_iter().next()
        } else {
            None
        }
    }

    fn get_close_method(&self) -> Option<Method> {
        self.find_unique_method("close")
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

    /// Generate methods for the struct
    fn generate_methods(
        &self,
        wrappers: &BTreeMap<String, CWrapper>,
        closure_handlers: &Vec<CHandler>,
        ref_getters: &mut Vec<TokenStream>,
    ) -> Vec<GeneratedMethod> {
        let lent_to_conductor = lent_to_conductor_callbacks(self, closure_handlers);
        self.methods
            .iter()
            .filter(|m| !m.arguments.iter().any(|arg| arg.is_double_mut_pointer()))
            .filter(|m| !self.skipped_methods.contains(&m.struct_method_name))
            .filter(|m| !REPLACED_FNS.iter().any(|(replaced, _)| *replaced == m.fn_name))
            .filter(|m| !has_idle_strategy_api(&self.type_name, &m.struct_method_name))
            .filter(|m| !crate::convenience::replaces_method(self, m))
            .filter(|m| m.struct_method_name != "close")
            // These change C's cleanup owner. Returning a borrowed wrapper cannot
            // represent that transfer; expose it only through an audited custom API.
            .filter(|m| !m.fn_name.contains("_get_and_own_"))
            .map(|method| {

                let return_type_helper = ReturnType::new(&method.return_type, wrappers);
                let contract = method.native_return();
                let status = contract == NativeReturn::Status;
                let mut return_type = return_type_helper.get_new_return_type(status, false);
                let returns_text = return_type.to_string() == "& str";
                let string_view = crate::string_views::method(&self.type_name, method);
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
                let fn_name = Ident::new(if method.struct_method_name == "get_buffers" {
                    "get_buffers_into"
                } else if method.struct_method_name == "copy" && method.fn_name.ends_with("_copy") {
                    "copy_from"
                } else if method.fn_name == "aeron_uri_string_builder_get" {
                    // `with_get` would not say what it reads
                    "param"
                } else { &method.struct_method_name }, proc_macro2::Span::call_site());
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
                let mut resumes: Vec<TokenStream> = classified.resumes();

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
                            && vectors.base_type() == "aeron_iovec_t"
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
                        let work_count = WORK_COUNT_FNS.contains(&method.fn_name.as_str());
                        if work_count {
                            return_type = quote! { Result<WorkCount, AeronCError> };
                        } else if !method.return_type.is_c_raw_int() {
                            return_type = quote! { Result<#return_type, AeronCError> };
                        }
                        let success = if work_count { quote! { WorkCount::new(result) } } else { quote! { result } };
                        let never_fails = NEVER_FAILING_FNS.contains(&method.fn_name.as_str());
                        // Without it, LLVM takes a loop that leaves on an error for a short one, and
                        // cross-language LTO does not inline the poll into it.
                        let unlikely = never_fails.then(|| quote! { std::hint::cold_path(); });
                        // Archive control owns its error translation
                        let failure = if never_fails || self.type_name == "aeron_archive_t" {
                            quote! { AeronCError::from_code }
                        } else if SILENT_PARSE_FNS.contains(&method.fn_name.as_str()) {
                            quote! { (|status| AeronCError::with_message(status, "Aeron cannot parse this text")) }
                        } else {
                            quote! { AeronCError::from_status }
                        };
                        quote! {
                            let __outcome = if result < 0 {
                                #unlikely
                                Err(#failure(result as i32))
                            } else {
                                Ok(#success)
                            };
                        }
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
                if C_ALLOCATED_TEXT_FNS.contains(&method.fn_name.as_str()) {
                    converter = quote! {{
                        let text = #converter;
                        if !result.is_null() {
                            aeron_free(result as *mut _);
                        }
                        text
                    }};
                }
                if OS_ERROR_TEXT_FNS.contains(&method.fn_name.as_str()) {
                    // Read `errno` straight after the call, before logging can change it
                    resumes.push(quote! { let __os_error = std::io::Error::last_os_error(); });
                    converter = quote! {{
                        if result.is_null() {
                            return Err(AeronCError::with_message(-1, __os_error.to_string()));
                        }
                        match std::ffi::CStr::from_ptr(result).to_str() {
                            Ok(text) => text.to_owned(),
                            Err(_) => return Err(AeronCError::with_message(-1, "the path is not valid UTF-8")),
                        }
                    }};
                }
                let argument_check = argument_check(&method.fn_name);
                // The prefix-length check and the argument checks return an error, so the plain
                // C value is wrapped
                if method.arguments.iter().any(|a| crate::arg_classifier::prefix_limit(&method.fn_name, &a.name).is_some())
                    || (argument_check.is_some() && !return_type.to_string().starts_with("Result <"))
                {
                    return_type = quote! { Result<#return_type, AeronCError> };
                    converter = quote! { Ok(#converter) };
                }

                // Heap-allocate the owned callback and capture its raw clientd before the
                // FFI call, so the Handler itself stays available for registration/return.
                let handler_prelude = if method.fn_name == "aeron_context_set_error_handler" {
                    quote! {
                        let owner = self.inner.owner();
                        let latest = owner.get_dependency::<ResourceRef<LatestError>>()
                            .ok_or_else(|| AeronCError::with_message(-1, "missing client error storage"))?;
                        let handler = handler.map(SharedHandler::new_shared);
                        let dispatch = ResourceRef::new(ClientErrorHandler { latest, user: handler.clone() });
                    }
                } else if let Some(arg) = &owned_retained_handler {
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
                    return_type = quote! { Result<Option<SharedHandler<#new_type>>, AeronCError> };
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
                let nullable_child = crate::arg_classifier::is_c_owned_set_type(&method.return_type.c_type)
                    || NULLABLE_GETTERS.contains(&method.fn_name.as_str());
                if let Some(child) = &borrowed_child {
                    if nullable_child {
                        return_type = quote! { Option<Ref<'_, #child>> };
                        converter = quote! { if result.is_null() { None } else { Some(Ref::new(#converter)) } };
                    } else {
                        return_type = quote! { Ref<'_, #child> };
                        converter = quote! { Ref::new(#converter) };
                    }
                }

                // The wrapper copies and frees C's text, so C's "free it yourself" no longer applies
                let c_docs: BTreeSet<String> = if C_ALLOCATED_TEXT_FNS.contains(&method.fn_name.as_str()) {
                    method.docs.iter().map(|doc| doc.replace(
                        "directory, allocates the string which needs to be freed by the user",
                        "directory as a Rust `String`, which Rust frees; the caller removes the directory. It is empty when the directory could not be created or its path is not UTF-8",
                    )).collect()
                } else {
                    method.docs.clone()
                };
                let mut method_docs: Vec<TokenStream> = get_docs(
                    &c_docs,
                    wrappers,
                    Some(&fn_arguments),
                    ["Result <", "Option <"].iter().any(|checked| return_type.to_string().starts_with(checked)),
                );
                let unsafety = MethodUnsafety::new(&self.type_name, method, wrappers, &fn_arguments, &self.unsafe_callback_aliases);
                let method_unsafety = if unsafety.any() { quote! { unsafe } } else { quote! {} };
                if owned_text {
                    method_docs.push(quote! { #[doc = "Copies native text into a String. Nonempty text allocates."] });
                }
                if let Some(caveat) = caveat_doc(&method.fn_name) {
                    method_docs.push(caveat);
                }

                if owned_retained_handler.is_some() {
                    method_docs.push(quote! { #[doc = ""] });
                    if method.fn_name == "aeron_context_set_error_handler" {
                        method_docs.push(quote! {
                            /// Call this before `Aeron::new`, which copies the handler. That client
                            /// never calls a handler set later. If a later handler captures a clone of
                            /// that client, neither is ever freed.
                            ///
                            /// The client records the error first. None restores the recorder alone.
                            /// The conductor skips user dispatch if the returned handler is locked.
                            /// Keep callbacks nonblocking and free of allocations and logging.
                        });
                    }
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
                    ref_getters.push(Self::ref_getter(&fn_name, child, &method_docs, nullable_child, panics));
                }

                // Logging expression for arguments
                let args_log_expr = Self::generate_arg_logging(&method.arguments, &arg_names);

                let possible_self = if uses_self {
                    quote! { &self, }
                } else {
                    quote! {}
                };



                let mut register_handlers = if uses_self && !retained_handler_registrations.is_empty() {
                    quote! { #(#retained_handler_registrations)* }
                } else {
                    quote! {}
                };
                // C copies the pair's handler and clientd and may fire them until the client
                // closes (close handlers fire inside that close), so the client keeps the pair
                // and, through it, its Handler. Remove cannot release it: dependencies only grow.
                // TODO: on timeout Aeron add/remove return -1 while the command stays queued
                // in the client conductor, so even a failed add may stay
                // registered while we skip retaining it. Once fixed, a successful remove could also
                // release the pair. Retention on add stays: C fires the pair until the client closes
                if matches!(
                    method.fn_name.as_str(),
                    "aeron_add_available_counter_handler"
                        | "aeron_add_unavailable_counter_handler"
                        | "aeron_add_close_handler"
                ) {
                    register_handlers.extend(quote! {
                        if result >= 0 {
                            if let Some(__inner) = self.inner.as_owned() {
                                __inner.add_handle_dependency(pair);
                            }
                        }
                    });
                }

                let mut additional_methods = vec![];
                if named_copy && uses_self && !unsafety.any()
                    && crate::string_views::supports_scoped_method(&self.type_name, method)
                {
                    additional_methods.push(crate::string_views::getter_variants(
                        &self.type_name,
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
                let closure_argument_check = closure_argument_check(&method.fn_name);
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
                Self::add_mut_string_methods_if_applicable(method, &fn_name, uses_self, &unsafety, &method_docs, &mut additional_methods);

                // getter methods
                Self::add_getter_instead_of_mut_arg_if_applicable(wrappers, method, &fn_name, &where_clause, &possible_self, &method_docs, &mut additional_methods);
                self.add_constants_forwarders(wrappers, method, &mut additional_methods);

                let mut_primitivies = method.arguments.iter()
                    .filter(|a| a.is_mut_pointer() && a.is_primitive())
                    .collect_vec();
                let single_mut_field = status && method.return_type.is_c_raw_int() && mut_primitivies.len() == 1;

                // Stack-closure variant, emitted straight from the plan (sync-only: a stack
                // closure handed to a retained callback would dangle). It is `<name>_fn`, or
                // for a poll the name from `closure_poll_name`. Skipped when aeron_custom.rs
                // hand-writes a method of that name, so custom code can override it.
                let poll_name = closure_poll_name(&self.type_name, method);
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
                            quote! { Result<#rt, AeronCError> },
                            quote! { let mut mut_result: #rt = Default::default(); },
                            quote! { __outcome.map(|_| mut_result) },
                        )
                    } else {
                        (method_docs.clone(), return_type.clone(), quote! {}, converter.clone())
                    };
                    let once_resumes = classified.once_resumes();
                    let once_log_expr = Self::generate_arg_logging(&method.arguments, &once_calls);
                    let panics_doc = if UNWIND_POLL_FNS.contains(&method.fn_name.as_str()) {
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
                let __method_tokens = if single_mut_field {
                    let mut_field = mut_primitivies.first().unwrap();
                    // keep the qualified path (`c_int` is only valid qualified), not only its last segment
                    let rt: Type = parse_str(mut_field.c_type.trim_start_matches("* mut").trim()).unwrap();
                    // A URI lookup writes a default for a missing parameter, which looks like a value.
                    // Not every lookup says so in its result, so ask first
                    let uri_key = (self.type_name == "aeron_uri_params_t")
                        .then(|| method.arguments.iter().find(|arg| arg.is_c_string()))
                        .flatten()
                        .map(Arg::as_ident);
                    let missing_key = uri_key.as_ref().map(|key| quote! {
                        // SAFETY: the handle keeps the parameters alive.
                        if unsafe { aeron_uri_find_param_value(self.get_inner(), #key.as_ptr()) }.is_null() {
                            return Ok(None);
                        }
                    });
                    if uri_key.is_some() {
                        method_docs.push(quote! {
                            #[doc = "\nThe value of the parameter, or `None` when the URI does not have it."]
                        });
                    }
                    let (return_type, output) = if finish_async_poll {
                        (quote! { Result<Option<#rt>, AeronCError> }, quote! { (result != 0).then_some(mut_result) })
                    } else if uri_key.is_some() {
                        (quote! { Result<Option<#rt>, AeronCError> }, quote! { Some(mut_result) })
                    } else if let Some((_, none)) = NULLABLE_OUTPUTS.iter().find(|(function, _)| *function == method.fn_name) {
                        let none = format_ident!("{none}");
                        (quote! { Result<Option<#rt>, AeronCError> }, quote! { (mut_result != #none).then_some(mut_result) })
                    } else if let Some(typed) = crate::arg_classifier::typed_value(
                        &method.fn_name,
                        mut_field.name.trim_end_matches("_p"),
                        &rt.to_token_stream().to_string(),
                    ) {
                        let ty = format_ident!("{}", typed.rust_type);
                        (quote! { Result<#ty, AeronCError> }, quote! { #ty::from(mut_result) })
                    } else {
                        (quote! { Result<#rt, AeronCError> }, quote! { mut_result })
                    };

                    let fn_arguments= fn_arguments.into_iter().filter(|arg| {!arg.to_string().contains("& mut ")})
                        .collect_vec();

                    let idx = arg_names.iter().enumerate()
                        .filter(|(_, arg)| arg.to_string().ends_with("* mut _"))
                        .map(|(i, _)| i)
                        .next().unwrap();

                    // These counter functions write their output on every nonnegative
                    // return (aeron_counters_manager.c). Other APIs can return success
                    // without writing, for example a missing URI timeout parameter.
                    let writes_output_on_success = matches!(method.fn_name.as_str(),
                        "aeron_counters_reader_counter_registration_id"
                            | "aeron_counters_reader_counter_owner_id"
                            | "aeron_counters_reader_counter_reference_id"
                            | "aeron_counters_reader_counter_state"
                            | "aeron_counters_reader_counter_type_id"
                            | "aeron_counters_reader_free_for_reuse_deadline_ms"
                    );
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
                                log::info!(
                                    "{}({})",
                                    stringify!(#ffi_call),
                                    #args_log_expr
                                );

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
                                log::info!(
                                    "{}({})",
                                    stringify!(#ffi_call),
                                    #args_log_expr
                                );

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

                // Archive control operations return typed errors (AeronArchiveError) so
                // callers can match on the structured code. Apply uniformly at the token
                // level to every method on `aeron_archive_t`, covering the main body plus the
                // `additional_methods` (_fn variants, out-param getters, string getters)
                // which all live in this same closure scope.
                let tokens = if self.type_name == "aeron_archive_t" {
                    __method_tokens
                        .to_string()
                        .replace("AeronCError", "AeronArchiveError")
                        .parse()
                        .expect("AeronArchiveError token substitution must yield valid tokens")
                } else {
                    __method_tokens
                };
                // Unsafe methods state their own contract; the rest must not run on the
                // conductor thread through a handle lent to a callback
                let owner_thread_only = lent_to_conductor
                    && uses_self
                    && !unsafety.any()
                    && !CONDUCTOR_THREAD_SAFE_FNS.contains(&method.fn_name.as_str());
                GeneratedMethod { tokens, owner_thread_only, retains_callback: owned_retained_handler.is_some() }
            })
            .collect()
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
        for field in constants.fields.iter().filter(|f| {
            !f.name.starts_with('_')
                && f.is_primitive()
                && !f.is_any_pointer()
                && !self.skipped_methods.contains(&f.name)
                && !self.methods.iter().any(|m| m.struct_method_name == f.name)
                && !self.fields.iter().any(|own| own.name == f.name)
        }) {
            let name = format_ident!("{}", field.name);
            let value_type = ReturnType::new(field, wrappers).get_new_return_type(false, false);
            let doc = format!(
                "`get_constants()?.{}()`. Call `get_constants()` once to read several fields",
                field.name
            );
            additional_methods.push(quote! {
                #[inline]
                #[doc = #doc]
                pub fn #name(&self) -> Result<#value_type, AeronCError> {
                    Ok(self.get_constants()?.#name())
                }
            });
        }
    }

    fn add_getter_instead_of_mut_arg_if_applicable(
        wrappers: &BTreeMap<String, CWrapper>,
        method: &Method,
        fn_name: &Ident,
        where_clause: &TokenStream,
        possible_self: &TokenStream,
        method_docs: &Vec<TokenStream>,
        additional_methods: &mut Vec<TokenStream>,
    ) {
        if POINTER_OUTPUT_METHODS.contains(&method.struct_method_name.as_str()) && method.arguments.len() == 2 {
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
            let getter_method = if method.struct_method_name == "get_buffers" {
                format_ident!("get_buffers")
            } else {
                format_ident!("get_{}", fn_name)
            };
            let c_fn = format_ident!("{}", method.fn_name);
            let method_docs = method_docs
                .iter()
                .cloned()
                .take_while(|t| !t.to_string().contains(" Parameter"))
                .collect_vec();
            let failure = if NEVER_FAILING_FNS.contains(&method.fn_name.as_str()) {
                quote! { AeronCError::from_code }
            } else {
                quote! { AeronCError::from_status }
            };
            additional_methods.push(quote! {
                #[inline]
                #(#method_docs)*
                pub fn #getter_method #where_clause(#possible_self) -> Result<#return_type, AeronCError> {
                    let mut value = std::mem::MaybeUninit::uninit();
                    // SAFETY: Aeron's constants/values functions fill every field when they
                    // return 0 and write nothing otherwise, so no zeroing is needed
                    let code = unsafe { #c_fn(self.get_inner(), value.as_mut_ptr()) };
                    if code < 0 {
                        return Err(#failure(code));
                    }
                    Ok(#class::from_resource(#output_storage))
                }
            });
        }
    }

    /// The helpers inherit the base method's contract because an empty `String`
    /// passes an empty buffer.
    fn add_mut_string_methods_if_applicable(
        method: &Method,
        fn_name: &Ident,
        uses_self: bool,
        unsafety: &MethodUnsafety,
        method_docs: &Vec<TokenStream>,
        additional_methods: &mut Vec<TokenStream>,
    ) {
        if method.arguments.len() == 3 && uses_self && !GROWING_TEXT_FNS.contains(&method.fn_name.as_str()) {
            let method_docs = method_docs.clone();
            let into_method = format_ident!("{}_into", fn_name);
            if method.arguments[1].is_mut_c_string() && method.arguments[2].is_usize() {
                let unsafe_base = unsafety.any();
                let safety_docs = unsafety.docs(method);
                let string_method = format_ident!("{}_as_string", fn_name);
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
                ) -> Result<String, AeronCError> {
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
                ) -> Result<i32, AeronCError> {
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
        if PRIVATE_STRUCTS.contains(&self.type_name.as_str()) {
            return vec![];
        }
        self.fields
            .iter()
            .filter(|arg| {
                !arg.name.starts_with("_")
                    && !self.methods.iter().any(|m| m.struct_method_name.as_str() == arg.name)
                    && !has_idle_strategy_api(&self.type_name, &arg.name)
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
                let mut return_type = rt.get_new_return_type(false, false);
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
                    return_type = rt.get_new_return_type(false, false);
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
                if NULLABLE_NUMBERS.contains(&(self.type_name.as_str(), field_name.as_str())) {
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
                    if crate::string_views::has_owned_field(&self.type_name) && (!length_paired || uses_method) {
                        let text = if uses_method {
                            let getter = format_ident!("{getter}");
                            quote! { self.#getter() }
                        } else {
                            quote! { native_text_from_ptr((*self.get_inner()).#fn_name) }
                        };
                        // A field and get_<field> share the same with_<field> spelling.
                        let shared_closure = method_getter.is_some_and(|method| {
                            crate::string_views::supports_scoped_method(&self.type_name, method)
                                && !self.skipped_methods.contains(&method.struct_method_name)
                        });
                        text_variants =
                            crate::string_views::getter_variants(&self.type_name, &fn_name, &[], text, shared_closure);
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
                let fn_name = if (unchecked_text_field || bytes_field.is_some())
                    && crate::string_views::has_owned_field(&self.type_name)
                {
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
                } else if let Some(child) = rt.pointee_wrapper().map(|w| format_ident!("{}", w.class_name)) {
                    let nullable = NULLABLE_FIELDS.contains(&(self.type_name.as_str(), field_name.as_str()));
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
            && !self.is_output_slot()
            && !self.zeroed_is_plain_data()
            && !ZEROED_EMPTY_TYPES.contains(&self.type_name.as_str())
    }

    fn zeroed_constructors(&self, wrappers: &BTreeMap<String, CWrapper>, internal: bool) -> TokenStream {
        let type_name = format_ident!("{}", self.type_name);
        let native_type = &type_name;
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
                        let resource = ManagedCResource::<#native_type>::new(
                            move |ctx_field| {
                                #[cfg(feature = "extra-logging")]
                                log::info!("creating zeroed empty resource on heap {}", stringify!(#type_name));
                                let inst: #type_name = unsafe { std::mem::zeroed() };
                                let inner_ptr: *mut #type_name = Box::into_raw(Box::new(inst));
                                unsafe { *ctx_field = inner_ptr };
                                0
                            },
                            None,
                            true,
                        ).unwrap();

                        Self {
                            inner: CResource::new(ResourceRef::new(resource)).into(),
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
        let constructors = self
            .methods
            .iter()
            .filter(|m| m.arguments.iter().any(|arg| arg.is_double_mut_pointer()))
            .map(|method| {
                let init_fn = format_ident!("{}", method.fn_name);
                // A failed `aeron_init` leaves a stale mapping in the context, so the client goes
                // through the function that clears it
                let init_call = if method.fn_name == "aeron_init" {
                    quote! { crate::init_client }
                } else {
                    quote! { #init_fn }
                };
                let log_build = matches!(
                    method.fn_name.as_str(),
                    "aeron_context_init" | "aeron_archive_context_init" | "aeron_driver_context_init"
                ).then(|| quote! { crate::log_build(); });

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
                    let lets: Vec<TokenStream> = Self::lets_for_copying_arguments(wrappers, &method.arguments, true, !owner_is_shared(&self.type_name));
                    let parent_deps: Vec<TokenStream> = method.arguments.iter()
                        .filter(|arg| arg.is_single_mut_pointer() && wrappers.contains_key(arg.base_type()))
                        .map(|arg| { let copy = format_ident!("{}_copy", arg.name);
                            quote! { result.inner.add_handle_dependency(#copy); }
                        }).collect();
                    let freeze_context = if ["aeron_t", "aeron_driver_t"].contains(&self.type_name.as_str()) {
                        quote! { let __context_use = context.inner.as_owned().ok_or_else(|| AeronCError::with_message(-1, "client requires an owned context"))?.reserve_context()?; }
                    } else { quote! {} };


                    let setup_context = (self.type_name == "aeron_context_t").then(|| quote! {
                        result.inner.add_dependency(ResourceRef::new(LatestError::new()));
                        result.set_error_handler::<NoHandler>(None)?;
                    });
                    // `Aeron::last_error` reads the recorder here, without going through the context
                    let share_error = (self.type_name == "aeron_t").then(|| quote! {
                        if let Some(latest) = context_copy.inner.get_dependency::<ResourceRef<LatestError>>() {
                            result.inner.add_dependency(latest);
                        }
                    });
                    let commit_context = if self.type_name == "aeron_t" { quote! {
                        __context_use.commit();
                    } } else if self.type_name == "aeron_driver_t" { quote! { __context_use.commit(); } } else { quote! {} };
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
                                    ReturnType::new(arg, wrappers).with_local_callbacks(!owner_is_shared(&self.type_name)).get_new_return_type(false, true);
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
                    if let Some(caveat) = caveat_doc(&method.fn_name) {
                        method_docs.push(caveat);
                    }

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
                    } else if method.fn_name == "aeron_archive_proxy_create" {
                        quote! { Some(Box::new(|ctx_field| unsafe {
                            // Rust owns the publication separately. Native delete also
                            // closes it unless we detach it before deleting the proxy.
                            (**ctx_field).exclusive_publication = std::ptr::null_mut();
                            aeron_archive_proxy_delete(*ctx_field)
                        })) }
                    } else if method.fn_name == "aeron_archive_replay_merge_init" {
                        // `close_replay_merge` is in `aeron_custom_archive.rs`
                        quote! { Some(Box::new(move |ctx_field| unsafe {
                            close_replay_merge(*ctx_field, aeron_archive)
                        })) }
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
                                    #init_call(#(#init_args),*)
                                },
                                #cleanup_tokens,
                                false,
                            )?;

                            #commit_context
                            let result = Self {
                                inner: CResource::new(ResourceRef::new(resource_constructor)).into(),
                            };
                            #share_error
                            #(#parent_deps)*
                            #(#handler_deps)*
                            #setup_context
                            Ok(result)
                        }
                    }
                } else {
                    quote! {}
                }
            })
            .collect_vec();

        let class_name = format_ident!("{}", self.class_name);
        let no_constructor = constructors.iter().map(|x| x.to_string()).join("").trim().is_empty();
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
                            .get_new_return_type(false, true);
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

                let cloned_fields = self
                    .fields
                    .iter()
                    .filter(|a| a.processing == ArgProcessing::Default)
                    .cloned()
                    .collect_vec();
                let lets: Vec<TokenStream> = Self::lets_for_copying_arguments(
                    wrappers,
                    &cloned_fields,
                    false,
                    !owner_is_shared(&self.type_name),
                );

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
                        #(#lets)*
                        #(#keep_before)*
                        // no constructor in c bindings
                        let r_constructor = ManagedCResource::<#native_type>::new(
                            move |ctx_field| {
                                let inst = #type_name { #(#init_args),* };
                                let inner_ptr: *mut #type_name = Box::into_raw(Box::new(inst));
                                unsafe { *ctx_field = inner_ptr };
                                0
                            },
                            None,
                            true,
                        )?;

                        let result = Self {
                            inner: CResource::new(ResourceRef::new(r_constructor)).into(),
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
            constructors
        }
    }

    fn lets_for_copying_arguments(
        wrappers: &BTreeMap<String, CWrapper>,
        arguments: &Vec<Arg>,
        include_let_statements: bool,
        local_callbacks: bool,
    ) -> Vec<TokenStream> {
        arguments
            .iter()
            .enumerate()
            .filter_map(|(_idx, arg)| {
                if arg.is_double_mut_pointer() {
                    None
                } else {
                    let arg_name = arg.as_ident();
                    let rtype = arg.as_type();

                    let fields = if arg.is_single_mut_pointer() && wrappers.contains_key(arg.base_type()) {
                        let arg_copy = format_ident!("{}_copy", arg.name);
                        if handle_is_archive_context(arg.base_type()) {
                            let class = format_ident!("{}", wrappers[arg.base_type()].class_name);
                            quote! {
                                let #arg_copy = &#class::from_resource(#arg_name.resource().clone());
                            }
                        } else {
                            // A borrow is enough to retain the owner, and single-owner handles have no Clone
                            quote! { let #arg_copy = #arg_name; }
                        }
                    } else {
                        quote! {}
                    };

                    let return_type = ReturnType::new(arg, wrappers).with_local_callbacks(local_callbacks);

                    if let ArgProcessing::StringWithLength(_args) | ArgProcessing::ByteArrayWithLength(_args) =
                        &return_type.original.processing
                    {
                        return None;
                    }
                    if let ArgProcessing::Handler(args) = &return_type.original.processing {
                        let arg1 = args[0].as_ident();
                        let arg2 = args[1].as_ident();
                        let value = return_type.handle_rs_to_c_return(quote! { #arg_name }, false);

                        if value.is_empty() {
                            return None;
                        }

                        if include_let_statements {
                            return Some(quote! { #fields let (#arg1, #arg2)= (#value); });
                        } else {
                            return Some(fields);
                        }
                    }

                    let value = return_type.handle_rs_to_c_return(quote! { #arg_name }, false);
                    if value.is_empty() {
                        None
                    } else {
                        if include_let_statements {
                            Some(quote! { #fields let #arg_name: #rtype = #value; })
                        } else {
                            return Some(fields);
                        }
                    }
                }
            })
            .filter(|t| !t.is_empty())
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
        let has_empty_new_constructor = self.methods.iter().any(|m| {
            m.fn_name.contains("_init_")
                && m.arguments.iter().any(|arg| arg.is_double_mut_pointer())
                && m.arguments.len() == 1
        });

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
                    crate::test_alloc::assert_no_allocation(|| {
                        for _ in 0..100 {
                            let _ = #constructor;
                        }
                    });
                }
            });
        }

        if has_empty_new_constructor {
            tests.push(quote! {
                #[test]
                #[file_serial(global)]
                fn test_new() {
                    crate::test_alloc::assert_no_allocation(|| {
                        for _ in 0..100 {
                            let _ = #class_name::new();
                        }
                    });
                }
            });
        }

        if self.has_default_method() && (self.zeroed_is_valid(wrappers) || self.is_output_slot()) {
            tests.push(quote! {
                #[test]
                #[file_serial(global)]
                fn test_default() {
                    crate::test_alloc::assert_no_allocation(|| {
                        for _ in 0..100 {
                            let _ = #class_name::default();
                        }
                    });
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
mod pointer_storage_tests {
    use super::*;

    #[test]
    fn only_rust_owned_values_cache_their_pointer() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/client.rs");
        let bindings = crate::parse_bindings(&path);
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

fn generate_stateless_handler_code(handler: &CHandler) -> TokenStream {
    let type_name_ident = format_ident!("{}", handler.type_name);
    let closure_type_name = format_ident!("{}Callback", snake_to_pascal_case(&handler.type_name));
    let logger_type_name = format_ident!("{}Logger", snake_to_pascal_case(&handler.type_name));
    let handle_method_name = format_ident!("handle_{}", &handler.type_name[..handler.type_name.len() - 2]);
    let closure_return_type = handler.return_type.as_type();

    let wrappers = BTreeMap::new();
    let (fn_mut_args, trait_args): (Vec<TokenStream>, Vec<TokenStream>) = handler
        .args
        .iter()
        .enumerate()
        .map(|(i, arg)| {
            let return_type = ReturnType::new(arg, &wrappers);
            let type_name = return_type.get_new_return_type(false, false);
            let arg_name = format_ident!("arg_{}", i);

            let fn_mut_arg = if arg.is_single_mut_pointer() && arg.is_primitive() {
                let owned_type: Type = parse_str(arg.base_type()).unwrap();
                quote! { #owned_type }
            } else {
                quote! { #type_name }
            };

            let trait_arg = if type_name.is_empty() {
                quote! {}
            } else if arg.is_single_mut_pointer() && arg.is_primitive() {
                let owned_type: Type = parse_str(arg.base_type()).unwrap();
                quote! { #arg_name: #owned_type }
            } else {
                quote! { #arg_name: #type_name }
            };

            (fn_mut_arg, trait_arg)
        })
        .filter(|(fn_mut, trait_)| !fn_mut.is_empty() && !trait_.is_empty())
        .unzip();

    let fn_mut_sig = quote! {
       FnMut(#(#fn_mut_args),*) -> #closure_return_type
    };

    // No trampoline: without `clientd`, C has nowhere to pass the closure
    let logger = returns_nothing(handler).then(|| {
        quote! {
            pub struct #logger_type_name;
            impl #closure_type_name for #logger_type_name {
                fn #handle_method_name(&mut self, #(#trait_args),*) {
                    log::info!("{}()", stringify!(#handle_method_name));
                }
            }
        }
    });
    quote! {
        pub trait #closure_type_name {
            fn #handle_method_name(&mut self, #(#trait_args),*) -> #closure_return_type;
        }

        #logger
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

    // Stateless callbacks have no c_void parameter, so no clientd can carry a closure.
    // Generate only the trait, and a logger when nothing is returned
    let has_c_void_param = handler.args.iter().any(|a| a.is_c_void());
    let is_stateless = !has_c_void_param;

    if is_stateless {
        let closure_type_name = format_ident!("{}Callback", snake_to_pascal_case(&handler.type_name));
        let fn_mut_args: Vec<TokenStream> = handler
            .args
            .iter()
            .map(|arg| {
                let return_type = ReturnType::new(arg, &bindings.wrappers);
                let type_name =
                    return_type.get_callback_arg_type(&bindings.handlers, nullable_callback_arg(handler, arg));
                if arg.is_single_mut_pointer() && arg.is_primitive() {
                    let owned_type: Type = parse_str(arg.base_type()).unwrap();
                    quote! { #owned_type }
                } else {
                    quote! { #type_name }
                }
            })
            .filter(|t| !t.is_empty())
            .collect();
        let closure_return_type = handler.return_type.as_type();
        handler.fn_mut_signature = quote! {
           FnMut(#(#fn_mut_args),*) -> #closure_return_type
        };
        handler.closure_type_name = quote! {
           #closure_type_name
        };
        return generate_stateless_handler_code(handler);
    }

    let fn_name = format_ident!("{}_callback", handler.type_name);
    let closure_fn_name = format_ident!("{}_callback_for_once_closure", handler.type_name);
    let doc_comments: Vec<TokenStream> = handler
        .docs
        .iter()
        .flat_map(|doc| doc.lines())
        .map(|line| quote! { #[doc = #line] })
        .collect();

    let closure = handler
        .args
        .iter()
        .find(|a| a.is_c_void())
        .map(|a| a.name.clone())
        .unwrap_or_else(|| "state".to_string());
    let closure_name = format_ident!("{}", closure);
    let closure_type_name = format_ident!("{}Callback", snake_to_pascal_case(&handler.type_name));
    let closure_return_type = handler.return_type.as_type();

    let logger_type_name = format_ident!("{}Logger", snake_to_pascal_case(&handler.type_name));

    let handle_method_name = format_ident!("handle_{}", &handler.type_name[..handler.type_name.len() - 2]);

    let no_method_name = format_ident!(
        "no_{}_handler",
        &handler.type_name[..handler.type_name.len() - 2]
            .replace("_on_", "_")
            .replace("aeron_", "")
    );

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

    let unwind = UNWIND_HANDLER_TYPES.contains(&handler.type_name.as_str());
    // A send takes its supplier as a closure only, so it gets one trampoline and no `Handler` form
    let supplier = handler.type_name == "aeron_reserved_value_supplier_t";
    let per_message = unwind || supplier;
    let converted_args: Vec<TokenStream> = handler
        .args
        .iter()
        .filter_map(|arg| {
            let name = &arg.name;
            let arg_name = arg.as_ident();
            // Skip closure argument - it's only used to get the closure reference
            // All other args (including other c_void args) are passed to the handler
            if name == &closure {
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
                    nullable_callback_arg(handler, arg),
                ))
            }
        })
        .filter(|t| !t.is_empty())
        .collect();

    let closure_args: Vec<TokenStream> = handler
        .args
        .iter()
        .filter_map(|arg| {
            let name = &arg.name;
            if name == &closure {
                return None;
            }

            let return_type = ReturnType::new(arg, &bindings.wrappers);
            let type_name = return_type.get_callback_arg_type(&bindings.handlers, nullable_callback_arg(handler, arg));
            let field_name = format_ident!("{}", name);
            if type_name.is_empty() {
                None
            } else {
                Some(quote! {
                    #field_name: #type_name
                })
            }
        })
        .filter(|t| !t.is_empty())
        .collect();

    let mut log_field_names = vec![];
    let closure_args_in_logger: Vec<TokenStream> = handler
        .args
        .iter()
        .filter_map(|arg| {
            let name = &arg.name;
            if name == &closure {
                return None;
            }

            let return_type = ReturnType::new(arg, &bindings.wrappers);
            let type_name = return_type.get_callback_arg_type(&bindings.handlers, nullable_callback_arg(handler, arg));
            let field_name = format_ident!("{}", name);
            if type_name.is_empty() {
                None
            } else {
                log_field_names.push(Some(
                    quote! { format!("{} : {:?}", stringify!(#field_name), #field_name) },
                ));

                Some(quote! {
                    #field_name: #type_name
                })
            }
        })
        .filter(|t| !t.is_empty())
        .collect();

    if log_field_names.is_empty() {
        log_field_names.push(Some(quote! { "" }));
    }

    let fn_mut_args: Vec<TokenStream> = handler
        .args
        .iter()
        .filter_map(|arg| {
            let name = &arg.name;
            if name == &closure {
                return None;
            }

            let return_type = ReturnType::new(arg, &bindings.wrappers);
            let type_name = return_type.get_callback_arg_type(&bindings.handlers, nullable_callback_arg(handler, arg));
            if arg.is_single_mut_pointer() && arg.is_primitive() {
                let owned_type: Type = parse_str(arg.base_type()).unwrap();
                return Some(quote! { #owned_type });
            } else {
                return Some(quote! {
                    #type_name
                });
            }
        })
        .filter(|t| !t.is_empty())
        .collect();

    handler.fn_mut_signature = quote! {
       FnMut(#(#fn_mut_args),*) -> #closure_return_type
    };
    handler.closure_type_name = quote! {
       #closure_type_name
    };

    let logger = returns_nothing(handler).then(|| {
        quote! {
            pub struct #logger_type_name;
            impl #closure_type_name for #logger_type_name {
                fn #handle_method_name(&mut self, #(#closure_args_in_logger),*) {
                    log::info!("{}({}\n)",
                        stringify!(#handle_method_name),
                        [#(#log_field_names),*].join(", "),
                    );
                }
            }
        }
    });

    let wrapper_closure_args: Vec<TokenStream> = handler
        .args
        .iter()
        .filter_map(|arg| {
            let name = &arg.name;
            if name == &closure {
                return None;
            }

            let field_name = format_ident!("{}", name);
            let return_type = ReturnType::new(arg, &bindings.wrappers).get_new_return_type(false, false);
            if return_type.is_empty() {
                None
            } else {
                Some(quote! { #field_name })
            }
        })
        .filter(|t| !t.is_empty())
        .collect();

    // Trampolines per handler, picked by arg_classifier:
    // - plain name: logs a panic and carries on (callbacks retained by C, e.g. on the conductor thread)
    // - `_catch`: stores the panic for the Rust wrapper to raise once C returns
    // - `_unwind` (UNWIND_HANDLER_TYPES only): a plain call that lets the panic through at no cost
    // Both catching kinds return `fallback` to C after a panic
    let abi = if unwind {
        quote! { "C-unwind" }
    } else {
        quote! { "C" }
    };
    let return_type_str = closure_return_type.to_token_stream().to_string();
    let fallback = match return_type_str.as_str() {
        "()" => quote! { () },
        "aeron_controlled_fragment_handler_action_t" => {
            quote! { aeron_controlled_fragment_handler_action_t::AERON_ACTION_ABORT }
        }
        "aeron_rb_read_action_t" => quote! { aeron_rb_read_action_t::AERON_RB_ABORT },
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
        Record,
    }
    let trampoline = |name: &Ident, bound: TokenStream, call: TokenStream, on_panic: OnPanic| {
        let once = name.to_string().contains("for_once_closure") || name.to_string().contains("for_borrowed_handler");
        let shared = matches!(on_panic, OnPanic::Record);
        let policy_generic = if once || shared {
            quote! {}
        } else {
            quote! { , P: CallbackPolicy }
        };
        let (callback_access, access_doc) = if once || shared {
            // The context retains its Arc through aeron_close. Unlike a stack
            // callback, this address is only ever borrowed through a shared reference.
            let (mutable, target) = if shared {
                (quote! {}, quote! { ClientErrorHandler<F> })
            } else {
                (quote! { mut }, quote! { F })
            };
            (
                quote! { let closure = unsafe { & #mutable *(#closure_name as *mut #target) }; },
                if shared {
                    quote! { #[doc = "Shared client error recorder retained by the context."] }
                } else {
                    quote! {
                        /// Borrowed callback: `clientd` is the caller's `&mut F` for this call only.
                        /// No `lock()`, `RefCell`, mutex or reference count. `poll`, `poll_fragments`
                        /// and other `_fn` methods use this form
                    }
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
        let callback_access = if shared {
            callback_access
        } else {
            quote! {
                #[cfg(debug_assertions)]
                if #closure_name.is_null() {
                    panic!("closure should not be null")
                }
                #callback_access
            }
        };
        let body = match on_panic {
            OnPanic::Log => quote! { log_panic(stringify!(#name), #fallback, || { #callback_access #call }) },
            OnPanic::Catch => quote! { catch_panic(#fallback, || { #callback_access #call }) },
            OnPanic::Unwind | OnPanic::Record => quote! { #callback_access #call },
        };
        let trace = (!shared).then(|| {
            quote! {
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
            }
        });
        quote! {
            #[allow(dead_code)]
            #(#doc_comments)*
            ///
            #access_doc
            unsafe extern #abi fn #name<F: #bound #policy_generic>(
                #(#args),*
            ) -> #closure_return_type
            {
                #trace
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
    if handler.type_name == "aeron_error_handler_t" {
        trampolines.push(trampoline(
            &format_ident!("{}_shared", fn_name),
            handle_bound.clone(),
            quote! { closure.report(#(#converted_args),*) },
            OnPanic::Record,
        ));
    }
    let mut kinds = vec![("_catch", OnPanic::Catch)];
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
    let native_poll_callback = if matches!(
        handler.type_name.as_str(),
        "aeron_fragment_handler_t" | "aeron_controlled_fragment_handler_t"
    ) {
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
    let client_error = handler.type_name == "aeron_error_handler_t";
    let client_dispatch = client_error.then(|| {
        quote! {
            #[doc(hidden)]
            fn on_client_error(&mut self, code: i32, message: &str) {
                self.handle_aeron_error_handler(code, message);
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
/// [`CONDUCTOR_THREAD_SAFE_FNS`] when borrowed. Plain structs passed to callbacks are data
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
            closure_type_name: quote! {},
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
        } else if wrapper.type_name == "ifaddrs"
            // The interface name keeps its place in Debug now that `ifa_name` is the unsafe getter.
            && let Some(getter) = getters.get(&format!("{name}_owned"))
        {
            result.push(quote! { .field(#name, &#getter) });
        }
    }
    for method in &wrapper.methods {
        let name = &method.struct_method_name;
        let getter = if method.arguments.len() == 1 && method.return_type.is_c_string_any() {
            name.clone()
        } else if matches!(
            method.fn_name.as_str(),
            "aeron_publication_constants"
                | "aeron_exclusive_publication_constants"
                | "aeron_subscription_constants"
                | "aeron_image_constants"
                | "aeron_counter_constants"
                | "aeron_cnc_constants"
                | "aeron_counters_reader_get_buffers"
        ) {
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

/// Generate the driver against the same target's client. The driver headers also include the
/// implementation of the agents, their queues and their callbacks. Only the public surface
/// and the client need callable wrappers. Keep the full type graph for ownership analysis.
pub fn generate_driver_wrappers(driver: &mut CBinding, client: &CBinding, filter: fn(&str) -> bool) -> TokenStream {
    let public = |name: &str| {
        !name.starts_with("aeron_") || client.wrappers.contains_key(name) || DRIVER_PUBLIC_TYPES.contains(&name)
    };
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
        let private = PRIVATE_STRUCTS.contains(&wrapper.type_name.as_str());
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
    crate::generate_component(driver, filter, |name| {
        if public(name) {
            DriverSurface::Public
        } else if referenced.contains(name) {
            DriverSurface::Opaque {
                pointer: pointers.contains(name),
            }
        } else {
            DriverSurface::AllocationTests
        }
    })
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
    let handle_impls = quote! {
        impl<S: ResourceStorage<#type_name>> resource_sealed::Handle for #class_name<S> {}
        impl<S: ResourceStorage<#type_name>> ResourceHandle for #class_name<S> {
            type Native = #type_name;
            type Storage = S;
            type Borrowed = #class_name<Borrowed<#type_name>>;
        }
        impl<S: ResourceStorage<#type_name>> ResourceHandleExt for #class_name<S> {
            #[inline]
            fn resource(&self) -> &S { &self.inner }
            #[inline]
            fn from_resource(inner: S) -> Self { Self { inner,  } }
            #[inline]
            fn from_borrowed(inner: Borrowed<#type_name>) -> Self::Borrowed {
                #class_name { inner,  }
            }
        }
        impl OwnedResourceHandle for #class_name<#owner_storage> {
            #[inline]
            fn from_owned(inner: CResource<#type_name>) -> Self { Self { inner: inner.into(),  } }
        }

    };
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
        } else if wrapper.type_name == "aeron_header_t" {
            "Supply the header that Aeron passed to a fragment handler, and use it only until that handler returns. The getters read its frame without a check."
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

    let async_impls = if wrapper.type_name.starts_with("aeron_async_")
        || wrapper.type_name.starts_with("aeron_archive_async_")
    {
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

            let client_class = wrappers
                .get(
                    new_method
                        .arguments
                        .iter()
                        .skip(1)
                        .next()
                        .unwrap()
                        .c_type
                        .split_whitespace()
                        .last()
                        .unwrap(),
                )
                .unwrap();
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

            let init_args: Vec<TokenStream> = poll_method
                .arguments
                .iter()
                .enumerate()
                .filter_map(|(idx, arg)| {
                    if idx == 0 {
                        Some(quote! { ctx_field })
                    } else {
                        let arg_name = arg.as_ident();
                        let arg_name =
                            ReturnType::new(arg, wrappers).handle_rs_to_c_return(quote! { #arg_name }, false);
                        Some(quote! { #arg_name })
                    }
                })
                .filter(|t| !t.is_empty())
                .collect();

            let new_args: Vec<TokenStream> = poll_method
                .arguments
                .iter()
                .enumerate()
                .filter_map(|(idx, arg)| {
                    if idx == 0 {
                        None
                    } else {
                        let arg_name = arg.as_ident();
                        let arg_type = ReturnType::new(arg, wrappers).get_new_return_type(false, true);
                        if arg_type.clone().into_token_stream().is_empty() {
                            None
                        } else {
                            Some(quote! { #arg_name: #arg_type })
                        }
                    }
                })
                .filter(|t| !t.is_empty())
                .collect();

            let async_init_args: Vec<TokenStream> = new_method
                .arguments
                .iter()
                .enumerate()
                .filter_map(|(idx, arg)| {
                    if idx == 0 {
                        Some(quote! { ctx_field })
                    } else {
                        let arg_name = arg.as_ident();
                        let arg_name =
                            ReturnType::new(arg, wrappers).handle_rs_to_c_return(quote! { #arg_name }, false);
                        Some(quote! { #arg_name })
                    }
                })
                .filter(|t| !t.is_empty())
                .collect();

            // Generate logging for async new method arguments (as token stream)
            let async_log_expr_tokens = CWrapper::generate_arg_logging(&new_method.arguments, &async_init_args);

            let generic_types: Vec<TokenStream> = new_method
                .arguments
                .iter()
                .flat_map(|arg| {
                    ReturnType::new(arg, wrappers)
                        .method_generics_for_where(true, owner_is_shared(&wrapper.type_name))
                        .into_iter()
                })
                .collect_vec();
            let where_clause_async = if generic_types.is_empty() {
                quote! {}
            } else {
                quote! { <#(#generic_types),*> }
            };
            let generic_types: Vec<TokenStream> = poll_method
                .arguments
                .iter()
                .flat_map(|arg| {
                    ReturnType::new(arg, wrappers)
                        .method_generics_for_where(true, owner_is_shared(&wrapper.type_name))
                        .into_iter()
                })
                .collect_vec();
            let where_clause_main = if generic_types.is_empty() {
                quote! {}
            } else {
                quote! { <#(#generic_types),*> }
            };
            let async_new_args: Vec<TokenStream> = new_method
                .arguments
                .iter()
                .enumerate()
                .filter_map(|(idx, arg)| {
                    if idx == 0 {
                        None
                    } else {
                        let arg_name = arg.as_ident();
                        let arg_type = ReturnType::new(arg, wrappers).get_new_return_type(false, true);
                        if arg_type.clone().into_token_stream().is_empty() {
                            None
                        } else {
                            Some(quote! { #arg_name: #arg_type })
                        }
                    }
                })
                .filter(|t| !t.is_empty())
                .collect();

            // `new` signatures are already tokens here, so match the rendered `name : Aeron`
            let client_arg_name = |a: &TokenStream| {
                let a = a.to_string();
                (a.contains(" : Aeron") || a.contains(" : & Aeron"))
                    .then(|| format_ident!("{}", a.split_whitespace().next().unwrap()))
            };
            let async_dependancies = async_new_args
                .iter()
                .filter_map(client_arg_name)
                .map(|var_name| {
                    let callback_snapshot = if handle_is_archive_context(&client_class.type_name) {
                        quote! { result.inner.copy_dependencies_from(&#var_name.inner); }
                    } else {
                        quote! {}
                    };
                    quote! {
                        result.inner.add_handle_dependency(#var_name);
                        #callback_snapshot
                    }
                })
                .collect_vec();

            let archive_context_check = if handle_is_archive_context(&client_class.type_name) {
                quote! { let _client = ctx.retained_aeron()?; }
            } else {
                quote! {}
            };
            let registration_client = if handle_is_archive_context(&client_class.type_name) {
                quote! { &self.retained_aeron()? }
            } else {
                quote! { self }
            };

            // The `Aeron` client argument, if any, keeps retained handlers alive and is passed to
            // `..._cancel(client, async)` on drop and `.cancel()`
            let async_client_var: Option<Ident> = async_new_args.iter().find_map(client_arg_name);

            let mut async_handler_deps: Vec<TokenStream> =
                CWrapper::handler_dependency_registrations(&new_method.arguments);

            // The conductor thread can invoke retained callbacks (e.g. image lifecycle
            // handlers) for as long as the *client* lives, even if this async poller is
            // dropped without ever being polled. Anchor each handler to the client too, so
            // dropping an unpolled poller cannot free a callback C still points at.
            if let Some(client_var) = &async_client_var {
                let client_anchored: Vec<TokenStream> = new_method
                    .arguments
                    .iter()
                    .filter_map(|arg| {
                        if let ArgProcessing::Handler(_) = &arg.processing {
                            if !arg.is_mut_pointer() {
                                let name = arg.as_ident();
                                return Some(quote! {
                                    if let Some(__handler) = #name {
                                        if let Some(__client_inner) = #client_var.inner.as_owned() {
                                            __client_inner.add_dependency(__handler.clone());
                                        }
                                    }
                                });
                            }
                        }
                        None
                    })
                    .collect();
                async_handler_deps.extend(client_anchored);
            }

            let async_new_args_for_client = async_new_args.iter().skip(1).cloned().collect_vec();

            let async_new_args_name_only: Vec<TokenStream> = new_method
                .arguments
                .iter()
                .enumerate()
                .filter_map(|(idx, arg)| {
                    if idx < 2 {
                        None
                    } else {
                        let arg_name = arg.as_ident();
                        let arg_type = ReturnType::new(arg, wrappers).get_new_return_type(false, false);
                        if arg_type.clone().into_token_stream().is_empty() {
                            None
                        } else {
                            Some(quote! { #arg_name })
                        }
                    }
                })
                .filter(|t| !t.is_empty())
                .collect();

            // Which of those arguments are retained callbacks (image handlers), in the same order
            let async_new_arg_is_handler: Vec<bool> = new_method
                .arguments
                .iter()
                .enumerate()
                .filter(|(idx, arg)| {
                    *idx >= 2
                        && !ReturnType::new(arg, wrappers)
                            .get_new_return_type(false, false)
                            .into_token_stream()
                            .is_empty()
                })
                .map(|(_, arg)| matches!(&arg.processing, ArgProcessing::Handler(_)) && !arg.is_mut_pointer())
                .collect();
            debug_assert_eq!(async_new_arg_is_handler.len(), async_new_args_for_client.len());
            // A registration with callbacks gets a plain form that leaves them unset. The form
            // that takes them is `_with_handlers`.
            let has_handlers = async_new_arg_is_handler.contains(&true);
            let plain_args: Vec<&TokenStream> = async_new_args_for_client
                .iter()
                .zip(&async_new_arg_is_handler)
                .filter(|(_, is_handler)| !**is_handler)
                .map(|(arg, _)| arg)
                .collect();
            let plain_calls: Vec<TokenStream> = async_new_args_name_only
                .iter()
                .zip(&async_new_arg_is_handler)
                .map(|(name, is_handler)| {
                    if *is_handler {
                        quote! { Handlers::NONE }
                    } else {
                        name.clone()
                    }
                })
                .collect();
            let plain_async_docs = if handle_is_archive_context(&client_class.type_name) {
                quote! {
                    /// Start an archive connection on the client set with `set_aeron`, and call `poll`
                    /// on the result until it has the archive. After a reconnect, set the new client
                    /// first.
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
            let blocking_registration = quote! {
                let mut idle = BackoffIdleStrategy::new();
                let mut wait = RegistrationWait::new(timeout, &mut idle);
                wait.register(
                    #registration_client,
                    || #async_class_name::new(self, #(#async_new_args_name_only),*),
                    #async_class_name::poll,
                )
            };
            let plain_blocking_registration = if has_handlers {
                let with_handlers = format_ident!("{}_with_handlers", client_type_method_name_without_async);
                let with_handlers_doc = format!(
                    " [`Self::{client_type_method_name_without_async}`] with image callbacks: pass `Handlers::NONE` for one you do not need. They run on the client conductor thread, once per image event."
                );
                quote! {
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
                    /// Wait for registration using exponential backoff. Submission,
                    /// retries and polling share one timeout. Invoker clients run
                    /// their conductor on this thread between attempts.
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
                .zip(async_client_var);
            // An unpolled `aeron_archive_async_connect_t` is freed by `aeron_archive_async_connect_delete`,
            // which Aeron 1.54.4 declares only in an internal header, so it is declared here (the
            // cleanup never passes null). The `_cancel` lookup above does not find it: it needs an
            // `Aeron` client argument and calls `cancel(client, async)`, while archive connect takes
            // a context. Aeron 1.55 makes `aeron_archive_async_connect_close` public: use it then.
            let async_new_cleanup_tokens = if type_name.to_string() == "aeron_archive_async_connect_t" {
                quote! {
                    Some(Box::new(|ptr| unsafe {
                        unsafe extern "C" {
                            fn aeron_archive_async_connect_delete(
                                async_: *mut aeron_archive_async_connect_t,
                            ) -> ::std::os::raw::c_int;
                        }
                        aeron_archive_async_connect_delete(*ptr)
                    }))
                }
            } else if let Some((_, client)) = &cancel {
                quote! { Some(Self::cancel_cleanup(#client)) }
            } else {
                quote! { None }
            };
            // Only poll() may consume a registration. It also transfers parents
            // and invalidates every alias of the native async allocation.
            let main_constructor_visibility = quote! { pub(crate) };
            let transfer_dependencies = if main.type_name == "aeron_archive_t" {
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
                #[inline]
                pub(crate) fn new #where_clause_async (#(#async_new_args),*) -> Result<Self, AeronCError> {
                    #archive_context_check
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
                    #(#async_dependancies)*
                    // Retained callbacks (e.g. image lifecycle handlers) are stored by
                    // the C client; the dependency clones below are propagated to the
                    // final resource when poll() succeeds, keeping them alive until it
                    // closes.
                    #(#async_handler_deps)*
                    Ok(result)
                }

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
        let close_deferred_if_shared = wrapper.type_name == "aeron_t" || wrapper.type_name == "aeron_archive_t";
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

            // Generate additional methods for specific types
            if wrapper.type_name == "aeron_counter_t" {
                additional_impls.push(quote! {
                    impl #class_name {
                        #[inline]
                        pub fn addr_atomic(&self) -> &std::sync::atomic::AtomicI64 {
                            unsafe { std::sync::atomic::AtomicI64::from_ptr(self.addr()) }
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
        TokenStream::from_str(&COMMON_CODE.replace("ergo_aeron_code_gen::", "ergo_aeron::")).unwrap()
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

    let default_impl =
        if wrapper.has_default_method() && !constructor.iter().map(|x| x.to_string()).join("").trim().is_empty() {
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

            let default_value = if wrapper.zeroed_is_valid(wrappers) || wrapper.is_output_slot() {
                quote! {
                    impl Default for #class_name<CResource<#type_name>> {
                        fn default() -> Self {
                            #class_name::new_zeroed_on_heap()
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
    let copy_out_impl = if wrapper.opaque || wrapper.runs_native_threads() {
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

    let lifecycle_helpers = if handle_is_archive_context(&wrapper.type_name) {
        quote! {
        /// Require a Rust-owned client before C can copy this context. Otherwise C
        /// can create and later free a client still referenced by the original context.
        pub(crate) fn retained_aeron(&self) -> Result<Aeron, AeronCError> {
            let pointer = unsafe { aeron_archive_context_get_aeron(self.get_inner()) };
            let client = self
                .inner
                .get_handle_dependency_matching::<Aeron>(pointer)
                .ok_or_else(|| {
                    AeronCError::with_message(
                        -1,
                        "set a Rust-owned Aeron client on the archive context before connecting",
                    )
                })?;
            if self.get_owns_aeron_client() {
                return Err(AeronCError::with_message(
                    -1,
                    "archive context must not own the native client",
                ));
            }
            Ok(client)
        }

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
            #lifecycle_helpers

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
        #common_code
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn api_methods(bindings: &CBinding, native: &str) -> BTreeMap<String, syn::ImplItemFn> {
        let generated = generate_rust_code(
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
                Item::Impl(item) => Some(item.items),
                _ => None,
            })
            .flatten()
            .filter_map(|item| match item {
                ImplItem::Fn(item) => Some((item.sig.ident.to_string(), item)),
                _ => None,
            })
            .collect()
    }

    fn assert_safe(methods: &BTreeMap<String, syn::ImplItemFn>, name: &str, safe: bool) {
        let method = methods
            .get(name)
            .unwrap_or_else(|| panic!("missing {name}; generated {:?}", methods.keys().collect_vec()));
        assert_eq!(matches!(method.sig.safety, syn::Safety::Default), safe, "{name}");
    }

    #[test]
    fn client_return_contracts_distinguish_signed_data_from_failures() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/client.rs");
        let bindings = crate::parse_bindings(&path);
        let contracts = bindings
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
    }

    #[test]
    fn native_value_apis_resolve_scalar_aliases_and_enums() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/media_driver.rs");
        let bindings = crate::parse_bindings(&path);
        for native in [
            "in_addr",
            "sockaddr",
            "timespec",
            "aeron_frame_header_t",
            "aeron_status_message_header_t",
            "aeron_driver_uri_subscription_params_t",
            "aeron_retransmit_action_t",
        ] {
            let methods = api_methods(&bindings, native);
            for name in [
                "new",
                "clone_struct",
                "from_native",
                "new_zeroed_on_heap",
                "new_zeroed_on_stack",
            ] {
                assert_safe(&methods, name, true);
            }
            assert_safe(&methods, "from_ptr", false);
        }
        for native in ["aeron_clock_cache_t", "aeron_cnc_metadata_t"] {
            let methods = api_methods(&bindings, native);
            assert_safe(&methods, "new_zeroed_on_stack", true);
            assert_safe(&methods, "from_native", true);
        }
        let methods = api_methods(&bindings, "aeron_uri_t");
        assert_safe(&methods, "from_native", false);
        assert_safe(&methods, "new_zeroed_on_stack", true);
    }

    #[test]
    fn empty_records_are_distinct_from_live_native_state() {
        let [client, archive, driver] = all_bindings();
        for (bindings, native, empty) in [
            (&client, "aeron_uri_t", true),
            (&client, "aeron_uri_params_t", true),
            (&client, "aeron_mapped_file_t", true),
            (&client, "aeron_mapped_raw_log_t", true),
            (&client, "aeron_idle_strategy_t", true),
            (&driver, "ifaddrs", true),
            (&client, "aeron_uri_string_builder_t", false),
            (&client, "aeron_header_t", false),
            (&archive, "aeron_archive_replication_params_t", false),
            (&driver, "aeron_duty_cycle_tracker_t", false),
        ] {
            let methods = api_methods(bindings, native);
            assert_safe(&methods, "new_zeroed_on_heap", empty);
            assert_safe(&methods, "new_zeroed_on_stack", empty);
        }
        assert_safe(&api_methods(&client, "aeron_idle_strategy_t"), "from_native", true);
    }

    /// C null-checks every callback of these records before calling it
    #[test]
    fn zeroed_archive_callback_records_are_safe() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/archive.rs");
        let bindings = crate::parse_bindings(&path);
        for native in [
            "aeron_archive_credentials_supplier_t",
            "aeron_archive_persistent_subscription_listener_t",
        ] {
            let methods = api_methods(&bindings, native);
            assert_safe(&methods, "new_zeroed_on_heap", true);
            assert_safe(&methods, "new_zeroed_on_stack", true);
        }
    }

    #[test]
    fn temp_dir_docs_say_rust_frees_the_text() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/client.rs");
        let bindings = crate::parse_bindings(&path);
        let wrapper = bindings
            .wrappers
            .values()
            .find(|wrapper| wrapper.methods.iter().any(|method| method.fn_name == "aeron_temp_dir"))
            .expect("a wrapper owns aeron_temp_dir");
        let docs = api_methods(&bindings, &wrapper.type_name)["temp_dir"]
            .to_token_stream()
            .to_string();
        assert!(!docs.contains("freed by the user"), "{docs}");
        assert!(docs.contains("Rust frees"), "{docs}");
    }

    #[test]
    fn invalid_enum_zero_has_no_zeroed_constructor() {
        let source = syn::parse_file("enum E { A = 1 } type Alias = E; struct value_t { tag: Alias }").unwrap();
        let wrapper = CWrapper {
            class_name: "Value".into(),
            type_name: "value_t".into(),
            native_type: "value_t".into(),
            fields: vec![arg("tag", "Alias")],
            native_types: std::sync::Arc::new(crate::NativeTypeMetadata::from_items(&source.items)),
            ..Default::default()
        };
        let bindings = CBinding {
            wrappers: BTreeMap::from([("value_t".into(), wrapper)]),
            ..Default::default()
        };
        let methods = api_methods(&bindings, "value_t");
        assert_safe(&methods, "new", true);
        assert_safe(&methods, "from_native", true);
        assert!(!methods.contains_key("new_zeroed_on_heap"));
        assert!(!methods.contains_key("new_zeroed_on_stack"));
    }

    #[test]
    fn native_pointer_contracts_distinguish_ignored_inputs_and_live_resources() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/media_driver.rs");
        let bindings = crate::parse_bindings(&path);
        let idle = api_methods(&bindings, "aeron_idle_strategy_t");
        for name in ["yielding_idle", "busy_spinning_idle", "noop_idle"] {
            assert_safe(&idle, name, true);
        }
        for name in ["sleeping_idle", "backoff_idle"] {
            assert_safe(&idle, name, false);
        }
        let driver = api_methods(&bindings, "aeron_driver_t");
        for name in [
            "termination_validator_default_allow",
            "termination_validator_default_deny",
        ] {
            assert_safe(&driver, name, true);
        }
        let manager = api_methods(&bindings, "aeron_counters_manager_t");
        // Not a raw lifecycle call, but the manager is a driver internal: `free` reallocates the
        // free list the conductor owns
        assert_safe(&manager, "free", false);
        assert_safe(&manager, "init", false);
        assert_safe(&manager, "aeron_network_publication_close", false);
        let conductor = api_methods(&bindings, "aeron_driver_conductor_t");
        assert_safe(&conductor, "on_client_close", false);
        let context = api_methods(
            &crate::parse_bindings(
                &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../tools/regen/bindings/aarch64-apple-darwin/archive.rs"),
            ),
            "aeron_archive_persistent_subscription_context_t",
        );
        assert_safe(&context, "set_state_counter", false);
    }

    #[test]
    fn scalar_pointer_results_preserve_raw_pointers() {
        for native in ["* mut i64", "* mut u32", "* mut :: std :: os :: raw :: c_int"] {
            let value = arg("value", native);
            let wrappers = BTreeMap::new();
            let result = ReturnType::new(&value, &wrappers);
            assert_eq!(result.get_new_return_type(false, false).to_string(), native);
            assert!(result.get_new_return_type(false, true).to_string().starts_with("& mut"));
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

    #[test]
    fn uri_union_constructor_and_copy_require_unsafe() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/client.rs");
        let bindings = crate::parse_bindings(&path);
        let wrapper = &bindings.wrappers["aeron_uri_t"];
        let generated = generate_rust_code(
            wrapper,
            &bindings.wrappers,
            false,
            false,
            true,
            &bindings.handlers,
            &bindings.constants,
        )
        .to_string();
        assert!(generated.contains("pub unsafe fn new ("));
        assert!(generated.contains("pub unsafe fn clone_struct ("));
    }

    #[test]
    fn debug_avoids_expired_storage_and_reads_text_within_the_call() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/client.rs");
        let bindings = crate::parse_bindings(&path);
        for (name, present, absent) in [
            ("aeron_async_add_publication_t", None, "self . get_"),
            ("aeron_uri_param_t", Some("self . key ()"), "unsafe"),
            (
                "aeron_context_t",
                Some("aeron_context_get_dir (self . get_inner ())"),
                "get_dir_owned",
            ),
        ] {
            let generated = generate_rust_code(
                &bindings.wrappers[name],
                &bindings.wrappers,
                false,
                false,
                true,
                &bindings.handlers,
                &bindings.constants,
            );
            let file = syn::parse2::<syn::File>(generated).unwrap();
            let debug = file
                .items
                .iter()
                .find_map(|item| match item {
                    syn::Item::Impl(i)
                        if i.trait_
                            .as_ref()
                            .is_some_and(|(path, _)| path.segments.last().unwrap().ident == "Debug") =>
                    {
                        Some(i)
                    }
                    _ => None,
                })
                .unwrap()
                .to_token_stream()
                .to_string();
            if let Some(present) = present {
                assert!(debug.contains(present), "{name}: {debug}");
            }
            assert!(!debug.contains(absent), "{name}: {debug}");
        }
    }

    #[test]
    fn debug_redacts_secret_text() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/archive.rs");
        let bindings = crate::parse_bindings(&path);
        for (native, secret) in [
            ("aeron_archive_encoded_credentials_t", "data"),
            ("aeron_archive_control_response_poller_t", "encoded_challenge_buffer"),
        ] {
            let generated = generate_rust_code(
                &bindings.wrappers[native],
                &bindings.wrappers,
                false,
                false,
                true,
                &bindings.handlers,
                &bindings.constants,
            );
            let file = syn::parse2::<syn::File>(generated).unwrap();
            let debug = file
                .items
                .iter()
                .find_map(|item| match item {
                    syn::Item::Impl(item)
                        if item
                            .trait_
                            .as_ref()
                            .is_some_and(|(path, _)| path.segments.last().unwrap().ident == "Debug") =>
                    {
                        Some(item.to_token_stream().to_string())
                    }
                    _ => None,
                })
                .unwrap();
            assert!(!debug.contains(&format!("self . {secret} ()")), "{native}: {debug}");
            assert!(debug.contains("<redacted>"), "{native}: {debug}");
        }
    }

    #[test]
    fn debug_preserves_safe_fields_and_immutable_queries() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/client.rs");
        let bindings = crate::parse_bindings(&path);
        for (native, expected) in [
            ("aeron_frame_header_t", vec!["frame_length", "type_"]),
            ("aeron_publication_t", vec!["get_constants", "channel"]),
            ("aeron_subscription_t", vec!["get_constants"]),
        ] {
            let generated = generate_rust_code(
                &bindings.wrappers[native],
                &bindings.wrappers,
                false,
                false,
                true,
                &bindings.handlers,
                &bindings.constants,
            );
            let file = syn::parse2::<syn::File>(generated).unwrap();
            let debug = file
                .items
                .iter()
                .find_map(|item| match item {
                    syn::Item::Impl(item)
                        if item
                            .trait_
                            .as_ref()
                            .is_some_and(|(path, _)| path.segments.last().unwrap().ident == "Debug") =>
                    {
                        Some(item.to_token_stream().to_string())
                    }
                    _ => None,
                })
                .unwrap();
            for name in expected {
                assert!(debug.contains(&format!("self . {name} ()")), "{native}: {debug}");
            }
            assert!(!debug.contains("_owned"), "{native}: {debug}");
        }
    }

    #[test]
    fn driver_suppliers_require_unsafe() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/media_driver.rs");
        let bindings = crate::parse_bindings(&path);
        let generate = |native: &str| {
            generate_rust_code(
                &bindings.wrappers[native],
                &bindings.wrappers,
                false,
                false,
                true,
                &bindings.handlers,
                &bindings.constants,
            )
            .to_string()
        };
        let context = generate("aeron_driver_context_t");
        for name in [
            "set_unicast_flowcontrol_supplier",
            "set_multicast_flowcontrol_supplier",
            "set_congestioncontrol_supplier",
            "set_name_resolver_supplier",
        ] {
            assert!(context.contains(&format!("pub unsafe fn {name}")), "{name}");
        }
        let driver = generate("aeron_driver_t");
        assert!(!driver.contains("# [derive (Clone)] pub struct AeronDriver"));
    }

    /// The driver supplier rule leaves client and archive callback setters alone. C calls
    /// `is_driver_active`'s `log_func` unchecked, so the wrapper refuses `None`; the one listed
    /// unsafe is a table entry: C trusts the pointer a raw credentials supplier returns, which a
    /// safe `extern "C" fn` can make up
    #[test]
    fn driver_supplier_safety_preserves_client_and_archive_callback_signatures() {
        let cases: &[(&str, &str, &[&str])] = &[
            ("client.rs", "aeron_t", &["set_fprintf_handler", "is_driver_active"]),
            ("archive.rs", "aeron_t", &["set_fprintf_handler", "is_driver_active"]),
            (
                "archive.rs",
                "aeron_archive_context_t",
                &["unsafe fn set_credentials_supplier"],
            ),
        ];
        for (file, native, methods) in cases {
            let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../tools/regen/bindings/aarch64-apple-darwin")
                .join(file);
            let bindings = crate::parse_bindings(&path);
            let generated = generate_rust_code(
                &bindings.wrappers[*native],
                &bindings.wrappers,
                false,
                false,
                true,
                &bindings.handlers,
                &bindings.constants,
            )
            .to_string();
            for name in *methods {
                let name = name
                    .strip_prefix("unsafe fn ")
                    .map_or(format!("pub fn {name}"), |n| format!("pub unsafe fn {n}"));
                assert!(generated.contains(&name), "{file}: {name}");
            }
        }
    }

    #[test]
    fn raw_pointer_methods_and_closure_variants_require_unsafe() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/client.rs");
        let bindings = crate::parse_bindings(&path);
        let generated = generate_rust_code(
            &bindings.wrappers["aeron_uri_t"],
            &bindings.wrappers,
            false,
            false,
            true,
            &bindings.handlers,
            &bindings.constants,
        )
        .to_string();
        assert!(generated.contains("pub unsafe fn parse_params <"));
        assert!(generated.contains("pub unsafe fn parse_params_fn <"));
    }

    #[test]
    fn claim_finishers_require_unsafe() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/client.rs");
        let bindings = crate::parse_bindings(&path);
        let claim = api_methods(&bindings, "aeron_buffer_claim_t");
        for name in ["commit", "abort"] {
            assert_safe(&claim, name, false);
        }
        for name in ["new_zeroed_on_heap", "new_zeroed_on_stack", "length", "frame_header"] {
            assert_safe(&claim, name, true);
        }
    }

    fn all_bindings() -> [CBinding; 3] {
        ["client", "archive", "media_driver"].map(|file| {
            let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join(format!("../tools/regen/bindings/aarch64-apple-darwin/{file}.rs"));
            crate::parse_bindings(&path)
        })
    }

    /// A poll with a closure says what the closure receives: fragments, whole messages or a block
    #[test]
    fn closure_polls_are_named_after_what_the_closure_receives() {
        let mut found = BTreeSet::new();
        for bindings in &all_bindings() {
            for native in bindings.wrappers.keys() {
                for (name, method) in api_methods(bindings, native) {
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
        let [client, ..] = all_bindings();
        let trampolines = |name: &str| {
            let mut handler = client.handlers.iter().find(|h| h.type_name == name).unwrap().clone();
            generate_handlers(&mut handler, &client).to_string()
        };
        for name in UNWIND_HANDLER_TYPES {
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
        let source = ["aeron_subscription.c", "aeron_image.c"]
            .map(|file| std::fs::read_to_string(format!("{dir}/{file}")).unwrap())
            .concat();
        for name in NEVER_FAILING_FNS {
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

    /// The tables name types that exist, so a typo or a C rename cannot silently turn a
    /// classification off
    #[test]
    fn safety_tables_name_real_types() {
        let types = all_bindings();
        for (name, reason) in OUTPUT_SLOT_TYPES.iter().chain(NATIVE_THREAD_TYPES) {
            assert!(!reason.is_empty(), "{name}");
            assert!(
                types.iter().any(|bindings| bindings.wrappers.contains_key(*name)),
                "{name} is in no bindings file"
            );
        }
    }

    /// A row for a C function that Aeron renamed or dropped does nothing, so it must go
    #[test]
    fn function_tables_name_real_functions() {
        let all = all_bindings();
        let functions: BTreeSet<_> = all
            .iter()
            .flat_map(|bindings| bindings.wrappers.values())
            .flat_map(|wrapper| &wrapper.methods)
            .map(|method| method.fn_name.as_str())
            .collect();
        for (name, _) in REPLACED_FNS {
            assert!(functions.contains(name), "{name} is in no bindings file");
        }
    }

    /// A new output slot, a new native object with a `start` (such as `aeron_agent_start`'s
    /// owner), or a new context a starter takes is flagged until it is audited and listed. The
    /// detectors only find candidates, so the tables may list more than they flag
    #[test]
    fn candidates_found_by_the_old_rules_are_in_the_tables() {
        let mut thread_owners = 0;
        for bindings in &all_bindings() {
            for wrapper in bindings.wrappers.values() {
                if looks_like_output_slot(wrapper, &bindings.wrappers) {
                    assert!(
                        wrapper.is_output_slot(),
                        "{} looks like an output slot: audit it and add it to OUTPUT_SLOT_TYPES",
                        wrapper.type_name
                    );
                }
                if looks_like_native_thread_owner(wrapper, &bindings.wrappers) {
                    thread_owners += 1;
                    assert!(
                        wrapper.runs_native_threads(),
                        "{} starts native threads or is a starter's context: audit it and add it to NATIVE_THREAD_TYPES",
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
        for bindings in &all_bindings() {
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
        let [client, archive, driver] = all_bindings();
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
            let left: Vec<_> = api_methods(bindings, native)
                .into_keys()
                .filter(|name| name.contains("idle_strategy"))
                .collect();
            assert!(left.is_empty(), "{native}: {left:?}");
        }
        // The Archive context takes a callback that it keeps alive, so its setter is safe
        assert_safe(
            &api_methods(&archive, "aeron_archive_context_t"),
            "set_idle_strategy",
            true,
        );
    }

    /// The invoker setter takes responsibility for all subsequent calls and drops.
    #[test]
    fn conductor_thread_opt_in_requires_unsafe() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/client.rs");
        let bindings = crate::parse_bindings(&path);
        let context = api_methods(&bindings, "aeron_context_t");
        assert_safe(&context, "set_use_conductor_agent_invoker", false);
        let docs = context["set_use_conductor_agent_invoker"].to_token_stream().to_string();
        assert_eq!(docs.matches("# Safety").count(), 1);
        assert!(docs.contains("before `Aeron::new`"));
        assert!(docs.contains("every client call"));
        assert!(docs.contains("drop or close"));
        assert!(docs.contains("thread that calls `main_do_work`"));
        let client = api_methods(&bindings, "aeron_t");
        // C refuses `main_do_work` outside agent-invoker mode. The worst a misplaced idle call
        // does is wait for the wrong time, so both are safe and the docs state the rule
        assert_safe(&client, "main_idle_strategy", true);
        assert_safe(&client, "main_do_work", true);
        assert!(
            client["main_idle_strategy"]
                .to_token_stream()
                .to_string()
                .contains("only in agent-invoker mode")
        );
    }

    /// C walks the caller's buffer as counter records or loss report entries and trusts the
    /// lengths it finds there
    #[test]
    fn buffer_walks_require_unsafe() {
        let [_, _, driver] = all_bindings();
        for (native, name) in [
            ("aeron_counters_reader_t", "foreach_metadata"),
            ("aeron_loss_reporter_t", "read"),
        ] {
            let methods = api_methods(&driver, native);
            for name in [name.to_string(), format!("{name}_fn")] {
                assert_safe(&methods, &name, false);
                let docs = methods[&name].to_token_stream().to_string();
                assert_eq!(docs.matches("# Safety").count(), 1, "{name}");
                assert!(docs.contains("complete mapping"), "{name}");
            }
        }
    }

    /// A count beside a struct pointer means an array, and only the caller knows its length. The
    /// one length that follows from a Rust type is the byte size of a single struct
    #[test]
    fn only_a_byte_size_is_derived_beside_a_struct_pointer() {
        let mut counts = BTreeSet::new();
        let mut sizes = 0;
        for bindings in &all_bindings() {
            for wrapper in bindings.wrappers.values() {
                for method in &wrapper.methods {
                    for pair in method.arguments.windows(2) {
                        if !pair[0].is_any_pointer() || !bindings.wrappers.contains_key(pair[0].base_type()) {
                            continue;
                        }
                        match derived_arg(&method.fn_name, &pair[1].name) {
                            Some(value) if value.to_string().contains("size_of") => sizes += 1,
                            Some(_) => {
                                counts.insert(format!("{}({})", method.fn_name, pair[1].name));
                            }
                            None => {}
                        }
                    }
                }
            }
        }
        assert!(
            counts.is_empty(),
            "the wrapper fixes the length of an array: {counts:#?}"
        );
        assert!(sizes > 0, "no derived size was checked");
    }

    /// C takes an array of structs and its count, so the caller gives the count
    #[test]
    fn struct_array_calls_take_a_count_and_require_unsafe() {
        let [client, _, driver] = all_bindings();
        for (bindings, native, name, count, contract) in [
            (&driver, "pollfd", "aeron_poll", "nfds", "nfds"),
            (
                &client,
                "aeron_publication_t",
                "local_sockaddrs",
                "address_vec_len",
                "iov_len",
            ),
            (
                &client,
                "aeron_exclusive_publication_t",
                "local_sockaddrs",
                "address_vec_len",
                "iov_len",
            ),
            (
                &client,
                "aeron_subscription_t",
                "local_sockaddrs",
                "address_vec_len",
                "iov_len",
            ),
            (
                &client,
                "aeron_counters_reader_t",
                "aeron_local_sockaddr_find_addrs",
                "address_vec_len",
                "iov_len",
            ),
        ] {
            let methods = api_methods(bindings, native);
            assert_safe(&methods, name, false);
            let signature = methods[name].sig.inputs.to_token_stream().to_string();
            assert!(signature.contains(count), "{name}: {signature}");
            let docs = methods[name].to_token_stream().to_string();
            assert_eq!(docs.matches("# Safety").count(), 1, "{name}");
            assert!(docs.contains(contract), "{name}: {docs}");
        }
    }

    /// The wrapper fills in an argument whose only valid value follows from the Rust type, and
    /// passes a diagnostic as text rather than as a printf format
    #[test]
    fn derived_arguments_leave_the_signature() {
        let [client, _, driver] = all_bindings();
        let arguments = |bindings: &CBinding, native: &str, name: &str| {
            let methods = api_methods(bindings, native);
            assert_safe(&methods, name, true);
            methods[name].sig.inputs.to_token_stream().to_string()
        };
        assert_eq!(
            arguments(&driver, "aeron_t", "socket_bind"),
            "fd : aeron_socket_t , address : & Sockaddr"
        );
        for name in ["err_set", "err_append"] {
            let signature = arguments(&client, "aeron_t", name);
            assert!(signature.contains("message : & std :: ffi :: CStr"), "{signature}");
        }
    }

    /// Every checked call drops the reasons its check covers, so only other reasons (raw
    /// pointers, driver internals) can keep it `unsafe`, and each emitted form runs the check
    #[test]
    fn checked_calls_drop_the_reasons_they_check() {
        let dir =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tools/regen/bindings/aarch64-apple-darwin");
        let all = ["media_driver", "archive"].map(|file| crate::parse_bindings(&dir.join(format!("{file}.rs"))));
        for (fn_name, condition, _) in CHECKED_FNS {
            let mut wrapped = 0;
            for bindings in &all {
                for (native, wrapper) in &bindings.wrappers {
                    for method in wrapper.methods.iter().filter(|method| method.fn_name == *fn_name) {
                        let reasons = MethodUnsafety::new(native, method, &bindings.wrappers, &[], &BTreeSet::new()).0;
                        assert!(
                            !reasons.iter().any(|reason| matches!(
                                reason,
                                UnsafeReason::Variadic
                                    | UnsafeReason::StructArray
                                    | UnsafeReason::TrustedLength
                                    | UnsafeReason::UncheckedBuffer(_)
                            )),
                            "{fn_name} on {native}: {reasons:?}"
                        );
                        wrapped += 1;
                    }
                }
            }
            assert!(wrapped > 0, "{fn_name} has no wrapper");
            assert!(TokenStream::from_str(condition).is_ok(), "{fn_name}: {condition}");
        }
    }

    fn unsafe_reasons(file: &str, native: &str, fn_name: &str) -> Vec<UnsafeReason> {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../tools/regen/bindings/aarch64-apple-darwin/{file}.rs"));
        let bindings = crate::parse_bindings(&path);
        let method = bindings.wrappers[native]
            .methods
            .iter()
            .find(|method| method.fn_name == fn_name)
            .unwrap_or_else(|| panic!("missing {fn_name} on {native}"));
        // No Rust arguments, so the raw pointer rule cannot hide the rule under test
        MethodUnsafety::new(native, method, &bindings.wrappers, &[], &BTreeSet::new()).0
    }

    /// Every C call of the driver's internal objects is `unsafe`, such as the sender proxy's
    /// `on_resolution_change`, the resource agent's `on_free_log_buffer` and the conductor's
    /// `on_add_send_destination`, and each listed type is real and has calls
    #[test]
    fn driver_internal_calls_require_unsafe() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/media_driver.rs");
        let bindings = crate::parse_bindings(&path);
        for native in DRIVER_INTERNAL_TYPES {
            let wrapper = bindings
                .wrappers
                .get(*native)
                .unwrap_or_else(|| panic!("{native} missing"));
            assert!(!wrapper.methods.is_empty(), "{native} has no calls");
            for method in &wrapper.methods {
                let reasons = MethodUnsafety::new(native, method, &bindings.wrappers, &[], &BTreeSet::new()).0;
                assert!(
                    reasons.contains(&UnsafeReason::DriverInternal),
                    "{} on {native}: {reasons:?}",
                    method.fn_name
                );
            }
        }
    }

    /// Every type with calls that only the media driver's bindings wrap is classified, as the
    /// driver's public API or as one of its internals, so a new driver type cannot stay safe
    /// unreviewed
    #[test]
    fn driver_only_types_are_classified() {
        let dir =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tools/regen/bindings/aarch64-apple-darwin");
        let client = crate::parse_bindings(&dir.join("client.rs"));
        let driver = crate::parse_bindings(&dir.join("media_driver.rs"));
        let unclassified: Vec<_> = driver
            .wrappers
            .iter()
            .filter(|(name, wrapper)| !wrapper.methods.is_empty() && !client.wrappers.contains_key(*name))
            .map(|(name, _)| name.as_str())
            .filter(|name| !DRIVER_INTERNAL_TYPES.contains(name) && !DRIVER_PUBLIC_TYPES.contains(name))
            .collect();
        assert!(unclassified.is_empty(), "unclassified driver types: {unclassified:?}");
    }

    /// Every wrapper of a table entry carries that entry's text, wherever the parser put it
    #[test]
    fn unchecked_buffer_calls_require_unsafe() {
        let all: Vec<_> = ["media_driver", "archive"]
            .map(|file| {
                crate::parse_bindings(
                    &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                        .join(format!("../tools/regen/bindings/aarch64-apple-darwin/{file}.rs")),
                )
            })
            .into_iter()
            .collect();
        for (fn_name, text) in UNCHECKED_BUFFER_FNS {
            if CHECKED_FNS.iter().any(|(name, _, _)| name == fn_name) {
                continue;
            }
            let mut wrapped = 0;
            for bindings in &all {
                for (native, wrapper) in &bindings.wrappers {
                    for method in wrapper.methods.iter().filter(|method| method.fn_name == *fn_name) {
                        let reasons = MethodUnsafety::new(native, method, &bindings.wrappers, &[], &BTreeSet::new()).0;
                        assert!(
                            reasons.contains(&UnsafeReason::UncheckedBuffer(text)),
                            "{fn_name} on {native}: {reasons:?}"
                        );
                        wrapped += 1;
                    }
                }
            }
            assert!(wrapped > 0, "{fn_name} has no wrapper");
        }
    }

    /// Rules that look at the C arguments, and the cases each must leave alone
    #[test]
    fn argument_shapes_set_their_unsafe_reason() {
        for (file, native, fn_name, reason, applies) in [
            ("client", "aeron_t", "aeron_fprintf", UnsafeReason::Variadic, true),
            // The wrapper passes the message as the argument of `%s`
            ("client", "aeron_t", "aeron_err_set", UnsafeReason::Variadic, false),
            (
                "client",
                "aeron_publication_t",
                "aeron_publication_offerv",
                UnsafeReason::StructArray,
                true,
            ),
            // The count follows the handle, and the claim is not an array
            (
                "client",
                "aeron_publication_t",
                "aeron_publication_try_claim",
                UnsafeReason::StructArray,
                false,
            ),
            // A prefix length is a bit count that the wrapper bounds
            (
                "media_driver",
                "in_addr",
                "aeron_ipv4_does_prefix_match",
                UnsafeReason::StructArray,
                false,
            ),
            (
                "media_driver",
                "aeron_counters_manager_t",
                "aeron_counters_manager_update_label",
                UnsafeReason::TrustedLength,
                true,
            ),
            // A bare `length` beside a pointer: C copies `length` bytes from `value`
            (
                "media_driver",
                "aeron_counters_manager_t",
                "aeron_counters_manager_append_to_label",
                UnsafeReason::TrustedLength,
                true,
            ),
            // `length` is the NAK's range; the only pointer beside it is the callback's clientd
            (
                "media_driver",
                "aeron_retransmit_handler_t",
                "aeron_retransmit_handler_on_nak",
                UnsafeReason::TrustedLength,
                false,
            ),
            // The parser folds `buffer` and `buffer_len` into one slice
            (
                "client",
                "aeron_uri_string_builder_t",
                "aeron_uri_string_builder_sprint",
                UnsafeReason::TrustedLength,
                false,
            ),
            // Received frames: C reads their headers unchecked, and may write a timestamp
            (
                "media_driver",
                "aeron_udp_destination_tracker_t",
                "aeron_udp_destination_tracker_on_status_message",
                UnsafeReason::ReceivedFrame,
                true,
            ),
            (
                "media_driver",
                "aeron_publication_image_t",
                "aeron_publication_image_insert_packet",
                UnsafeReason::ReceivedFrame,
                true,
            ),
            (
                "media_driver",
                "aeron_data_packet_dispatcher_t",
                "aeron_data_packet_dispatcher_on_data",
                UnsafeReason::ReceivedFrame,
                true,
            ),
            // A text buffer beside an address is output, not a frame
            (
                "media_driver",
                "aeron_t",
                "aeron_format_source_identity",
                UnsafeReason::ReceivedFrame,
                false,
            ),
        ] {
            let reasons = unsafe_reasons(file, native, fn_name);
            assert_eq!(reasons.contains(&reason), applies, "{fn_name}: {reasons:?}");
        }
    }

    /// The constants forwarders replace a hand-written `stream_id` and `registration_id`, so a
    /// hand-written method of that name would silently suppress them again
    #[test]
    fn subscription_forwards_its_primitive_constants() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/client.rs");
        let bindings = crate::parse_bindings(&path);
        let subscription = api_methods(&bindings, "aeron_subscription_t");
        for name in ["stream_id", "registration_id"] {
            assert_safe(&subscription, name, true);
        }
    }

    /// C checks neither how the driver was started nor which thread runs its conductor, so the
    /// plain driver has no way to do either
    #[test]
    fn the_driver_gets_no_generated_start_or_main_loop() {
        let [_, _, driver] = all_bindings();
        let driver = api_methods(&driver, "aeron_driver_t");
        for name in ["start", "main_do_work", "main_idle_strategy"] {
            assert!(!driver.contains_key(name), "{name}");
        }
    }

    /// A renamed or removed entry would drop its docs or check without failing anything else
    #[test]
    fn conductor_thread_lists_name_real_functions() {
        let all = ["media_driver", "archive"].map(|file| {
            crate::parse_bindings(
                &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join(format!("../tools/regen/bindings/aarch64-apple-darwin/{file}.rs")),
            )
        });
        let functions: BTreeSet<_> = all
            .iter()
            .flat_map(|bindings| bindings.wrappers.values())
            .flat_map(|wrapper| &wrapper.methods)
            .map(|method| method.fn_name.as_str())
            .collect();
        for name in CAVEAT_FNS
            .iter()
            .chain(COST_FNS)
            .map(|(name, _)| name)
            .chain(IGNORED_NATIVE_POINTERS)
            .chain(ADDRESS_OUTPUT_ARGS.iter().map(|(name, _)| name))
            .chain(C_ALLOCATED_TEXT_FNS)
            .chain(OS_ERROR_TEXT_FNS)
            .chain(CHECKED_FNS.iter().map(|(name, _, _)| name))
            .chain(UNCHECKED_BUFFER_FNS.iter().map(|(name, _)| name))
            .chain(CONDUCTOR_THREAD_SAFE_FNS)
        {
            assert!(functions.contains(name), "{name}");
        }
    }

    /// Only an owning handle can keep a callback alive, so borrowed handles do not have the
    /// setters at all
    #[test]
    fn retaining_callback_setters_need_the_owning_handle() {
        let [client, archive, driver] = all_bindings();
        for (bindings, native, setter) in [
            (&client, "aeron_context_t", "set_error_handler"),
            (&client, "aeron_context_t", "set_on_new_publication"),
            (&archive, "aeron_archive_context_t", "set_error_handler"),
            (&driver, "aeron_driver_context_t", "set_driver_termination_hook"),
        ] {
            let generated = generate_rust_code(
                &bindings.wrappers[native],
                &bindings.wrappers,
                false,
                false,
                true,
                &bindings.handlers,
                &bindings.constants,
            );
            let owners = syn::parse2::<syn::File>(generated)
                .unwrap()
                .items
                .into_iter()
                .filter_map(|item| match item {
                    Item::Impl(item) => Some(item),
                    _ => None,
                })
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

    /// Every native `*_release` drops a reference that an owner or the driver took
    #[test]
    fn release_calls_require_unsafe() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/media_driver.rs");
        let bindings = crate::parse_bindings(&path);
        assert_safe(
            &api_methods(&bindings, "aeron_publication_image_t"),
            "receiver_release",
            false,
        );
        assert_safe(&api_methods(&bindings, "aeron_image_t"), "release", false);
        let subscription = api_methods(&bindings, "aeron_subscription_t");
        assert_safe(&subscription, "image_retain", true);
        assert_safe(&subscription, "image_release", false);
    }

    #[test]
    fn driver_keeps_only_reachable_platform_records() -> Result<(), syn::Error> {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/x86_64-unknown-linux-gnu");
        let client = crate::parse_bindings(&dir.join("client.rs"));
        let mut driver = crate::parse_bindings(&dir.join("media_driver.rs"));
        let generated = generate_driver_wrappers(&mut driver, &client, |name| {
            !name.starts_with("aeron_") && !name.contains("pthread") && !name.contains("_t_")
        });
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

    #[test]
    fn addresses_can_be_copied_but_references_must_keep_their_owner() {
        let [client, archive, driver] = all_bindings();
        for (bindings, native) in [
            (&client, "aeron_counters_reader_buffers_t"),
            (&client, "aeron_mapped_file_t"),
            (&archive, "aeron_mapped_file_t"),
            (&driver, "aeron_mapped_file_t"),
            (&driver, "aeron_position_t"),
        ] {
            let record = api_methods(bindings, native);
            for name in ["new", "from_native", "clone_struct"] {
                assert_safe(&record, name, true);
            }
            assert_safe(&record, "from_ptr", false);
            assert_safe(&record, "get_inner_mut", false);
            if native == "aeron_mapped_file_t" {
                for name in [
                    "aeron_map_new_file",
                    "aeron_map_existing_file",
                    "aeron_map_readonly_file",
                ] {
                    assert_safe(&record, name, true);
                }
                assert_safe(&record, "aeron_unmap", false);
            }
        }
        let mapping = api_methods(&driver, "aeron_mapped_file_t");
        assert_safe(&mapping, "aeron_is_driver_active_with_cnc", false);
        // A socket iovec also stores a void pointer and a length, but sendmsg reads the data.
        let iovec = api_methods(&driver, "iovec");
        for name in ["new", "from_native", "clone_struct"] {
            assert_safe(&iovec, name, false);
        }
        assert_safe(
            &api_methods(&client, "aeron_counters_reader_t"),
            "get_buffers_into",
            true,
        );
        assert_safe(&api_methods(&client, "aeron_publication_t"), "constants", false);
        assert_safe(&api_methods(&client, "aeron_t"), "msync", true);
        let constants = api_methods(&client, "aeron_subscription_constants_t");
        assert_safe(&constants, "new", true);
        assert_safe(&constants, "from_native", false);
        assert_safe(&constants, "clone_struct", false);
        for native in ["aeron_iovec_t", "aeron_mapped_buffer_t", "aeron_uri_param_t"] {
            let record = api_methods(&client, native);
            assert_safe(&record, "from_native", false);
            assert_safe(&record, "clone_struct", false);
        }
    }

    #[test]
    fn pointer_contracts_describe_what_c_reads_and_writes() {
        let [client, archive, driver] = all_bindings();
        let aeron = api_methods(&client, "aeron_t");
        let uri = api_methods(&client, "aeron_uri_t");
        let params = api_methods(&client, "aeron_uri_params_t");
        let net = api_methods(&driver, "aeron_t");
        let context = api_methods(&archive, "aeron_archive_persistent_subscription_context_t");
        for (methods, name, contract) in [
            (&uri, "parse_decimal", "`value` must point to writable"),
            (
                &aeron,
                "thread_get_affinity",
                "`cpu_affinity` must point to a writable byte",
            ),
            (&aeron, "res_header_entry_length", "`remaining` readable bytes"),
            (&params, "aeron_uri_get_ats", "`uri_ats_status` must point to writable"),
            (&params, "aeron_uri_find_param_value", "full parameter array"),
            (&net, "getsockopt", "`optlen`"),
            (&net, "find_interface", "`if_index`"),
            (&net, "find_unicast_interface", "`interface_index`"),
            (&net, "find_interface", "out-of-order delimiters"),
            (&aeron, "fprintf", "writable C stream"),
            (&aeron, "fprintf", "no conversions except"),
            (&context, "set_listener", "`listener` must point to"),
            (&context, "set_listener", "through subscription close"),
            (&aeron, "free", "Free it exactly once"),
        ] {
            assert_safe(methods, name, false);
            let docs = methods[name].to_token_stream().to_string();
            assert_eq!(docs.matches(contract).count(), 1, "{name}: {docs}");
        }
    }

    #[test]
    fn each_unsafe_method_has_one_safety_section() {
        let [client, archive, driver] = all_bindings();
        for (bindings, native, name) in [
            (&client, "aeron_t", "fprintf"),
            (&client, "aeron_buffer_claim_t", "abort"),
            (&client, "aeron_publication_t", "offerv_fn"),
            (
                &archive,
                "aeron_archive_persistent_subscription_context_t",
                "set_listener",
            ),
            (&driver, "aeron_t", "find_interface"),
        ] {
            let methods = api_methods(bindings, native);
            assert_safe(&methods, name, false);
            let docs = methods[name].to_token_stream().to_string();
            assert_eq!(docs.matches("# Safety").count(), 1, "{name}");
        }
    }

    /// The structs that Aeron keeps private get no field getters, and a renamed one fails here
    #[test]
    fn private_structs_have_no_field_getters() {
        let [_, archive, driver] = all_bindings();
        for native in PRIVATE_STRUCTS {
            let bindings = if native.contains("archive") { &archive } else { &driver };
            let wrapper = &bindings.wrappers[*native];
            assert!(!wrapper.fields.is_empty(), "{native}");
            let methods = api_methods(bindings, native);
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
        let [_, archive, driver] = all_bindings();
        for function in UNDOCUMENTED_NULLABLE_FNS {
            let methods = driver.wrappers.values().flat_map(|wrapper| &wrapper.methods);
            assert!(
                methods
                    .into_iter()
                    .any(|method| method.fn_name == *function && method.docs.is_empty()),
                "{function}"
            );
        }
        for function in SILENT_PARSE_FNS {
            let mut methods = driver.wrappers.values().flat_map(|wrapper| &wrapper.methods);
            assert!(methods.any(|method| method.fn_name == *function), "{function}");
        }
        for (native, field) in NULLABLE_NUMBERS {
            let getter = &api_methods(&archive, native)[*field].sig.output;
            assert!(
                getter.to_token_stream().to_string().starts_with("-> Option <"),
                "{native}.{field}"
            );
        }
        for (native, field) in NULLABLE_FIELDS {
            let getter = &api_methods(&archive, native)[*field].sig.output;
            assert!(
                getter.to_token_stream().to_string().contains("Option < Ref"),
                "{native}.{field}"
            );
        }
        for function in NULLABLE_GETTERS {
            let methods = archive.wrappers.values().flat_map(|wrapper| &wrapper.methods);
            assert!(
                methods.into_iter().any(|method| method.fn_name == *function),
                "{function}"
            );
        }
        for (function, _) in NULLABLE_OUTPUTS {
            let native = archive.wrappers.values().find_map(|wrapper| {
                let method = wrapper.methods.iter().find(|method| method.fn_name == *function)?;
                Some((&wrapper.type_name, &method.struct_method_name))
            });
            let (native, name) = native.unwrap_or_else(|| panic!("{function} has no wrapper"));
            let output = &api_methods(&archive, native)[name.as_str()].sig.output;
            assert!(
                output.to_token_stream().to_string().contains("Result < Option <"),
                "{function}"
            );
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
        for file in ["client", "archive", "media_driver"] {
            let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join(format!("../tools/regen/bindings/aarch64-apple-darwin/{file}.rs"));
            let bindings = crate::parse_bindings(&path);
            let lent = bindings
                .wrappers
                .values()
                .filter(|wrapper| lent_to_conductor_callbacks(wrapper, &bindings.handlers))
                .map(|wrapper| wrapper.type_name.as_str())
                .collect_vec();
            assert_eq!(lent, ["aeron_image_t", "aeron_subscription_t"], "{file}");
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
                .into(),
                "{file}"
            );
            let image = owner_thread_methods(&bindings, "aeron_image_t");
            assert!(image.contains("reject") && image.contains("poll"), "{image:?}");
            let shared = api_methods(&bindings, "aeron_image_t");
            for name in [
                "get_constants",
                "position",
                "is_closed",
                "is_end_of_stream",
                "active_transport_count",
            ] {
                assert!(!image.contains(name) && shared.contains_key(name), "{name}");
            }
            assert_safe(&shared, "release", false);
        }
    }

    /// These objects' threads change them while they run, so nothing copies one out
    #[test]
    fn only_clients_and_drivers_run_native_threads() {
        for (file, expected) in [
            ("client.rs", vec!["aeron_context_t", "aeron_t"]),
            ("archive.rs", vec!["aeron_context_t", "aeron_t"]),
            (
                "media_driver.rs",
                vec!["aeron_context_t", "aeron_driver_context_t", "aeron_driver_t", "aeron_t"],
            ),
        ] {
            let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../tools/regen/bindings/aarch64-apple-darwin")
                .join(file);
            let bindings = crate::parse_bindings(&path);
            let running = bindings
                .wrappers
                .values()
                .filter(|wrapper| wrapper.runs_native_threads())
                .map(|wrapper| wrapper.type_name.as_str())
                .collect_vec();
            assert_eq!(running, expected, "{file}");
        }
        // values that C neither allocates nor runs keep their safe copies
        let [_, _, driver] = all_bindings();
        assert_safe(&api_methods(&driver, "aeron_header_values_t"), "frame", true);
    }

    #[test]
    fn archive_ownership_transfers_are_not_generated_as_borrowed_getters() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/regen/bindings/aarch64-apple-darwin/archive.rs");
        let bindings = crate::parse_bindings(&path);
        let generated = generate_rust_code(
            &bindings.wrappers["aeron_archive_t"],
            &bindings.wrappers,
            false,
            false,
            true,
            &bindings.handlers,
            &bindings.constants,
        )
        .to_string();
        assert!(!generated.contains("fn get_and_own_"));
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
