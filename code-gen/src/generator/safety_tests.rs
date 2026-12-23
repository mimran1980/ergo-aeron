//! Which generated methods are `unsafe`, and what their docs ask of the caller.
//!
//! Add a test of a rule on made-up declarations, as [`thing`] has them. Then no name of Aeron's
//! matters. To pin one of Aeron's own methods, add a row to [`METHODS`].

use super::*;
use crate::test_bindings::{all, all_methods, client, declared, driver, is_safe, methods};
use Safety::{Safe, Unsafe};

/// `aeron_thing_t`, a type that only C can see into, with these functions
fn thing(functions: &str) -> CBinding {
    declared(&format!(
        "pub struct aeron_thing_stct {{ _unused: [u8; 0usize] }}
        pub type aeron_thing_t = aeron_thing_stct;
        pub struct aeron_part_stct {{ pub base: *mut u8, pub size: usize }}
        pub type aeron_part_t = aeron_part_stct;
        extern \"C\" {{ {functions} }}"
    ))
}

fn reasons(bindings: &CBinding, native: &str, method: &Method) -> Vec<UnsafeReason> {
    // No Rust arguments, so the rule about raw pointers cannot hide the rule under test
    MethodUnsafety::new(native, method, &bindings.wrappers, &[], &BTreeSet::new()).0
}

#[test]
fn the_arguments_decide_what_the_caller_must_promise() {
    use UnsafeReason::*;
    let cases: &[(&str, &[UnsafeReason])] = &[
        ("id: i64", &[]),
        ("format: *const c_char, ...", &[Variadic]),
        // A diagnostic. The wrapper passes the text as the argument of `%s`
        ("line_number: c_int, format: *const c_char, ...", &[]),
        ("parts: *mut aeron_part_t, parts_count: usize", &[StructArray]),
        // The length is that of the claim, which is one part
        ("length: usize, claim: *mut aeron_part_t", &[]),
        // The number of bits of a prefix. The wrapper bounds it, as `ipv4` says how long an address is
        ("part: *mut aeron_part_t, prefixlen: usize", &[]),
        ("label_length: usize, label: *const c_char", &[TrustedLength]),
        ("length: usize, value: *const c_char", &[TrustedLength]),
        // The range that a receiver lost. Only the callback's state is a pointer
        ("length: usize, term_length: usize, resend_clientd: *mut c_void", &[]),
        // One slice
        ("buffer: *mut c_char, buffer_len: usize", &[]),
    ];
    for (arguments, expected) in cases {
        let bindings = thing(&format!(
            "pub fn aeron_thing_ipv4_take(thing: *mut aeron_thing_t, {arguments}) -> c_int;"
        ));
        let method = &bindings.wrappers["aeron_thing_t"].methods[0];
        assert_eq!(reasons(&bindings, "aeron_thing_t", method), *expected, "{arguments}");
    }
}

/// The owning handle makes these calls itself
#[test]
fn a_call_that_ends_a_life_requires_unsafe() {
    for (function, arguments, expected) in [
        ("aeron_thing_delete", "", Unsafe),
        ("aeron_thing_destroy", "", Unsafe),
        ("aeron_thing_free", "", Unsafe),
        ("aeron_thing_unmap", "", Unsafe),
        ("aeron_thing_part_close", "", Unsafe),
        ("aeron_thing_part_release", "", Unsafe),
        ("aeron_thing_add_part_cancel", "", Unsafe),
        ("aeron_thing_async_remove_part", "", Unsafe),
        // It builds the object again while others use it
        ("aeron_thing_init", ", size: i64", Unsafe),
        // It takes a reference
        ("aeron_thing_part_retain", "", Safe),
        // It says what a later close does
        ("aeron_thing_revoke_on_close", "", Safe),
    ] {
        let bindings = thing(&format!(
            "pub fn {function}(thing: *mut aeron_thing_t{arguments}) -> c_int;"
        ));
        let method = &bindings.wrappers["aeron_thing_t"].methods[0];
        let raw = reasons(&bindings, "aeron_thing_t", method).contains(&UnsafeReason::RawLifecycle);
        assert_eq!(raw, expected == Unsafe, "{function}");
    }
}

/// C calls a supplier with no state of Rust's, so nothing can stand between them
#[test]
fn a_callback_without_state_requires_unsafe() {
    let bindings = declared(
        "pub struct aeron_thing_context_stct { _unused: [u8; 0usize] }
        pub type aeron_thing_context_t = aeron_thing_context_stct;
        pub type aeron_thing_part_supplier_func_t = Option<unsafe extern \"C\" fn(id: i64) -> i64>;
        pub type aeron_thing_listener_t = Option<unsafe extern \"C\" fn(clientd: *mut c_void, id: i64)>;
        extern \"C\" {
            pub fn aeron_thing_context_set_part_supplier(
                context: *mut aeron_thing_context_t, supplier: aeron_thing_part_supplier_func_t) -> c_int;
            pub fn aeron_thing_context_set_listener(
                context: *mut aeron_thing_context_t, listener: aeron_thing_listener_t, clientd: *mut c_void) -> c_int;
        }",
    );
    let context = methods(&bindings, "aeron_thing_context_t");
    assert!(!is_safe(&context["set_part_supplier"]));
    assert!(is_safe(&context["set_listener"]));
}

/// Rust can make or copy a record of numbers, but cannot vouch for an address in one. A record with
/// an enum that has no value 0 cannot start empty
#[test]
fn the_fields_of_a_record_decide_who_can_make_it() {
    for (field, make, empty) in [
        ("i64", Safe, true),
        ("[i32; 4usize]", Safe, true),
        ("aeron_choice_t", Unsafe, true),
        ("aeron_kind_t", Safe, false),
    ] {
        let bindings = declared(&format!(
            "pub union aeron_choice_t {{ pub name: *const c_char, pub id: i64 }}
            pub enum aeron_kind_en {{ AERON_KIND_FIRST = 1 }}
            pub type aeron_kind_t = aeron_kind_en;
            pub struct aeron_record_stct {{ pub id: i64, pub value: {field} }}
            pub type aeron_record_t = aeron_record_stct;"
        ));
        let record = methods(&bindings, "aeron_record_t");
        for name in ["new", "from_native", "clone_struct"] {
            assert_eq!(is_safe(&record[name]), make == Safe, "{name} with {field}");
        }
        assert_eq!(record.contains_key("new_zeroed_on_heap"), empty, "{field}");
        assert_eq!(record.contains_key("new_zeroed_on_stack"), empty, "{field}");
    }
}

/// The wrapper checks what the call needs, so only other reasons, such as a raw pointer, can keep it
/// `unsafe`
#[test]
fn a_checked_call_drops_the_reasons_that_the_check_covers() {
    let mut checked = 0;
    for bindings in &all() {
        for (native, wrapper) in &bindings.wrappers {
            for method in wrapper.methods.iter().filter(|method| method.need().is_some()) {
                let reasons = reasons(bindings, native, method);
                assert!(
                    !reasons.iter().any(|reason| matches!(
                        reason,
                        UnsafeReason::Variadic
                            | UnsafeReason::StructArray
                            | UnsafeReason::TrustedLength
                            | UnsafeReason::TrustsCaller(_)
                    )),
                    "{} on {native}: {reasons:?}",
                    method.fn_name
                );
                assert!(argument_check(method).is_some());
                checked += 1;
            }
        }
    }
    assert!(checked > 0, "no call was checked");
}

/// A new context lacks some callbacks. Where Aeron's C source calls one without a check for null, the
/// wrapper must be `unsafe`
#[test]
fn a_call_of_an_unchecked_callback_requires_unsafe() {
    let source: String = [
        "aeron-client/src/main/c/aeron_context.c",
        "aeron-archive/src/main/c/client/aeron_archive_context.c",
        "aeron-archive/src/main/c/client/aeron_archive_persistent_subscription.c",
        "aeron-driver/src/main/c/aeron_driver.c",
        "aeron-driver/src/main/c/aeron_driver_context.c",
    ]
    .map(|file| {
        std::fs::read_to_string(format!("{}/../ergo-aeron-src/aeron/{file}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    })
    .concat();
    let bindings = all();
    let mut found = BTreeSet::new();
    let mut safe = vec![];
    for bindings in &bindings {
        for (native, wrapper) in bindings.wrappers.iter().filter(|(name, _)| family::is_context(name)) {
            for method in wrapper
                .methods
                .iter()
                .filter(|method| method.struct_method_name != "close")
            {
                let Some((_, body)) = source.split_once(&format!(" {}(", method.fn_name)) else {
                    continue;
                };
                let body = body.split("\n}\n").next().unwrap();
                let context = &method.arguments[0].name;
                let calls = regex::Regex::new(&format!(r"\b{context}->(\w+)\(")).unwrap();
                let is_checked = |field: &str| {
                    ["==", "!="]
                        .iter()
                        .any(|operator| body.contains(&format!("NULL {operator} {context}->{field}")))
                };
                if calls.captures_iter(body).any(|call| !is_checked(&call[1])) {
                    found.insert(&*method.fn_name);
                    if reasons(bindings, native, method).is_empty() {
                        safe.push(&*method.fn_name);
                    }
                }
            }
        }
    }
    assert!(safe.is_empty(), "{safe:#?}");
    assert!(
        found.contains("aeron_archive_context_idle"),
        "the search finds nothing: {found:?}"
    );
}

/// Every wrapper of a call that trusts its input has the text of its row, wherever the parser put it
#[test]
fn a_call_that_trusts_its_input_requires_unsafe() {
    let mut checked = 0;
    for bindings in &all() {
        for (native, wrapper) in &bindings.wrappers {
            for method in &wrapper.methods {
                let Some(text) = method.trusts() else { continue };
                let reasons = reasons(bindings, native, method);
                assert!(
                    reasons.contains(&UnsafeReason::TrustsCaller(text)),
                    "{} on {native}: {reasons:?}",
                    method.fn_name
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 0, "no call was checked");
}

/// Every C call of the driver's internal objects is `unsafe`, such as the sender proxy's
/// `on_resolution_change`, the resource agent's `on_free_log_buffer` and the conductor's
/// `on_add_send_destination`. A type that only the driver has is internal unless c_facts.rs says
/// that it is public, so a new one cannot be safe before a review
#[test]
fn driver_internal_calls_require_unsafe() {
    let (client, driver) = (client(), driver());
    let mut checked = 0;
    for (native, wrapper) in &driver.wrappers {
        let reviewed = client.wrappers.contains_key(native) || type_has(native, TypeFact::DriverPublic);
        assert_eq!(
            wrapper.driver_internal,
            native.starts_with("aeron_") && !reviewed,
            "{native}"
        );
        for method in wrapper.methods.iter().filter(|_| wrapper.driver_internal) {
            let reasons = reasons(&driver, native, method);
            assert!(
                reasons.contains(&UnsafeReason::DriverInternal),
                "{} on {native}: {reasons:?}",
                method.fn_name
            );
            checked += 1;
        }
    }
    assert!(
        checked > 100,
        "only {checked} calls of the driver's internals were found"
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Safety {
    Safe,
    Unsafe,
}

const MAKE: &str = "new from_native clone_struct";
const EMPTY: &str = "new_zeroed_on_heap new_zeroed_on_stack";

/// Methods of Aeron's own types that must stay as they are: `(C types, methods, safety, reason)`.
/// Names are separated by spaces. A row holds in the bindings of the client, the Archive and the
/// driver, wherever they have the method
#[rustfmt::skip]
const METHODS: &[(&str, &str, Safety, &str)] = &[
    // Make or copy a record
    ("aeron_frame_header_t aeron_status_message_header_t aeron_retransmit_action_t", MAKE, Safe, "only numbers"),
    ("aeron_driver_uri_subscription_params_t in_addr sockaddr timespec", MAKE, Safe, "only numbers"),
    ("aeron_clock_cache_t aeron_cnc_metadata_t", "from_native", Safe, "only numbers"),
    ("aeron_counters_reader_buffers_t aeron_mapped_file_t aeron_position_t", MAKE, Safe, "no safe call follows its addresses"),
    ("aeron_idle_strategy_t", "from_native", Safe, "no safe call uses its callbacks"),
    ("aeron_subscription_constants_t", "new", Safe, "it takes its text and callbacks as Rust values"),
    ("aeron_subscription_constants_t", "from_native clone_struct", Unsafe, "its text belongs to the subscription"),
    ("aeron_iovec_t iovec", "from_native clone_struct", Unsafe, "a send reads the bytes that it points to"),
    ("iovec", "new", Unsafe, "a send reads the bytes that it points to"),
    ("aeron_mapped_buffer_t aeron_uri_param_t", "from_native clone_struct", Unsafe, "a getter reads what it points to"),
    ("aeron_uri_t", MAKE, Unsafe, "its union has pointers"),

    // Make an empty record
    ("aeron_frame_header_t aeron_status_message_header_t aeron_retransmit_action_t", EMPTY, Safe, "only numbers"),
    ("aeron_driver_uri_subscription_params_t in_addr sockaddr timespec", EMPTY, Safe, "only numbers"),
    ("aeron_clock_cache_t aeron_cnc_metadata_t", "new_zeroed_on_stack", Safe, "only numbers"),
    ("aeron_buffer_claim_t", EMPTY, Safe, "a claim fills it"),
    ("aeron_mapped_file_t aeron_mapped_raw_log_t", EMPTY, Safe, "a map call fills it"),
    ("aeron_uri_t aeron_uri_params_t ifaddrs aeron_idle_strategy_t", EMPTY, Safe, "C accepts an empty one"),
    ("aeron_archive_credentials_supplier_t", EMPTY, Safe, "C checks each callback for null"),
    ("aeron_archive_persistent_subscription_listener_t", EMPTY, Safe, "C checks each callback for null"),
    ("aeron_uri_string_builder_t aeron_header_t", EMPTY, Unsafe, "C follows its pointers without a check"),
    ("aeron_archive_replication_params_t aeron_duty_cycle_tracker_t", EMPTY, Unsafe, "C follows its pointers without a check"),

    // Wrap or lend the C pointer
    ("aeron_frame_header_t aeron_status_message_header_t aeron_retransmit_action_t", "from_ptr", Unsafe, "the pointer can be wrong"),
    ("aeron_driver_uri_subscription_params_t in_addr sockaddr timespec", "from_ptr", Unsafe, "the pointer can be wrong"),
    ("aeron_counters_reader_buffers_t aeron_mapped_file_t aeron_position_t", "from_ptr", Unsafe, "the pointer can be wrong"),
    ("aeron_counters_reader_buffers_t aeron_mapped_file_t aeron_position_t", "get_inner_mut", Unsafe, "the caller can change its addresses"),

    // End a life
    ("aeron_buffer_claim_t", "commit abort", Unsafe, "it follows a pointer into the log, which can be gone"),
    ("aeron_image_t", "release", Unsafe, "the handle releases it"),
    ("aeron_subscription_t", "image_release", Unsafe, "the image's handle releases it"),
    ("aeron_subscription_t", "image_retain", Safe, "it only takes a reference"),
    ("aeron_mapped_file_t", "aeron_unmap", Unsafe, "others can still use the mapping"),
    ("aeron_t", "free", Unsafe, "the pointer can be wrong or freed already"),

    // Read or write through a raw pointer, or trust a length
    ("aeron_uri_t", "parse_decimal parse_params parse_params_fn", Unsafe, "it writes through a raw pointer"),
    ("aeron_uri_params_t", "aeron_uri_find_param_value aeron_uri_get_ats", Unsafe, "it has a raw pointer argument"),
    ("aeron_t", "fprintf find_interface find_unicast_interface getsockopt", Unsafe, "it has a raw pointer argument"),
    ("aeron_t", "res_header_entry_length thread_get_affinity", Unsafe, "it has a raw pointer argument"),
    ("aeron_publication_t", "offerv offerv_fn", Unsafe, "it reads as many parts as the caller says"),
    ("aeron_publication_t aeron_exclusive_publication_t aeron_subscription_t", "local_sockaddrs", Unsafe, "it fills as many parts as the caller says"),
    ("aeron_counters_reader_t", "aeron_local_sockaddr_find_addrs", Unsafe, "it fills as many parts as the caller says"),
    ("pollfd", "aeron_poll", Unsafe, "it reads as many entries as the caller says"),
    ("aeron_counters_reader_t", "foreach_metadata foreach_metadata_fn", Unsafe, "it trusts the lengths in the buffer"),
    ("aeron_loss_reporter_t", "read read_fn", Unsafe, "it trusts the lengths in the buffer"),
    ("aeron_t", "error_log_read error_log_read_fn error_log_exists", Unsafe, "it trusts the lengths in the buffer"),
    ("aeron_cnc_t", "error_log_read error_log_read_fn", Safe, "it reads the driver's own complete log"),
    ("aeron_mapped_file_t", "aeron_is_driver_active_with_cnc", Unsafe, "it reads the mapping"),
    ("aeron_publication_t", "constants", Unsafe, "the caller's record can outlive the publication's text"),
    ("aeron_counters_reader_t", "get_buffers_into", Safe, "no safe call follows the addresses in the record"),
    ("aeron_buffer_claim_t", "length frame_header", Safe, "it follows no pointer"),
    ("aeron_header_values_t", "frame", Safe, "the frame is part of the record"),
    ("aeron_mapped_file_t", "aeron_map_new_file aeron_map_existing_file aeron_map_readonly_file", Safe, "it replaces the addresses"),
    ("aeron_t", "msync", Safe, "the system checks the range"),
    ("aeron_t", "socket_bind", Safe, "the wrapper passes the size of the address"),
    ("aeron_t", "err_set err_append", Safe, "the wrapper passes the message as text"),
    ("aeron_subscription_t", "stream_id registration_id", Safe, "it reads the constants"),
    ("aeron_idle_strategy_t", "yielding_idle busy_spinning_idle noop_idle", Safe, "it ignores its state"),
    ("aeron_idle_strategy_t", "sleeping_idle backoff_idle", Unsafe, "it reads its state through a raw pointer"),
    ("aeron_driver_t", "termination_validator_default_allow termination_validator_default_deny", Safe, "it ignores its state"),

    // Set a callback, or the thread that runs them
    ("aeron_t", "set_fprintf_handler is_driver_active", Safe, "the wrapper holds the callback"),
    ("aeron_driver_context_t", "set_unicast_flowcontrol_supplier set_multicast_flowcontrol_supplier", Unsafe, "C calls it without state"),
    ("aeron_driver_context_t", "set_congestioncontrol_supplier set_name_resolver_supplier", Unsafe, "C calls it without state"),
    ("aeron_archive_context_t", "set_credentials_supplier", Unsafe, "C trusts the pointer that the supplier returns"),
    ("aeron_archive_persistent_subscription_context_t", "set_listener", Unsafe, "it copies raw callbacks"),
    ("aeron_archive_persistent_subscription_context_t", "set_state_counter", Unsafe, "C frees the counter"),
    ("aeron_context_t", "set_use_conductor_agent_invoker", Unsafe, "every later call then has a thread rule"),
    ("aeron_t", "main_do_work", Safe, "C refuses it outside invoker mode"),
    ("aeron_t", "main_idle_strategy", Safe, "in the wrong mode it only waits for the wrong time"),

    // The driver's threads own these
    ("aeron_counters_manager_t", "init free aeron_network_publication_close", Unsafe, "internal to the driver"),
    ("aeron_driver_conductor_t", "on_client_close", Unsafe, "internal to the driver"),
    ("aeron_publication_image_t", "receiver_release", Unsafe, "internal to the driver"),
];

#[test]
fn methods_keep_their_safety() {
    let bindings = all();
    let mut generated: BTreeMap<(usize, &str), _> = BTreeMap::new();
    let mut wrong = vec![];
    for (types, names, safety, reason) in METHODS {
        for native in types.split(' ') {
            for name in names.split(' ') {
                let mut found = false;
                for (index, bindings) in bindings.iter().enumerate() {
                    if !bindings.wrappers.contains_key(native) {
                        continue;
                    }
                    let methods = generated
                        .entry((index, native))
                        .or_insert_with(|| all_methods(bindings, native));
                    let Some(method) = methods.get(name) else { continue };
                    found = true;
                    let public = matches!(method.vis, syn::Visibility::Public(_));
                    if !public || is_safe(method) != (*safety == Safe) {
                        wrong.push(format!("{native}::{name} must be public and {safety:?}: {reason}"));
                    }
                }
                if !found {
                    wrong.push(format!("{native}::{name} does not exist"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// What the docs of these methods must say: `(C type, method, texts)`
const CONTRACTS: &[(&str, &str, &[&str])] = &[
    ("aeron_uri_t", "parse_decimal", &["`value` must point to writable"]),
    (
        "aeron_t",
        "thread_get_affinity",
        &["`cpu_affinity` must point to a writable byte"],
    ),
    ("aeron_t", "res_header_entry_length", &["`remaining` readable bytes"]),
    (
        "aeron_uri_params_t",
        "aeron_uri_get_ats",
        &["`uri_ats_status` must point to writable"],
    ),
    (
        "aeron_uri_params_t",
        "aeron_uri_find_param_value",
        &["full parameter array"],
    ),
    ("aeron_t", "getsockopt", &["`optlen`"]),
    ("aeron_t", "find_interface", &["`if_index`", "out-of-order delimiters"]),
    ("aeron_t", "find_unicast_interface", &["`interface_index`"]),
    ("aeron_t", "fprintf", &["writable C stream", "no conversions except"]),
    (
        "aeron_archive_persistent_subscription_context_t",
        "set_listener",
        &["`listener` must point to", "through subscription close"],
    ),
    ("aeron_t", "free", &["Free it exactly once"]),
    ("aeron_counters_reader_t", "foreach_metadata", &["complete mapping"]),
    ("aeron_counters_reader_t", "foreach_metadata_fn", &["complete mapping"]),
    ("aeron_loss_reporter_t", "read", &["complete mapping"]),
    ("aeron_loss_reporter_t", "read_fn", &["complete mapping"]),
    ("aeron_t", "error_log_read", &["complete error log"]),
    ("aeron_t", "error_log_read_fn", &["complete error log"]),
    ("aeron_t", "error_log_exists", &["complete error log"]),
    ("pollfd", "aeron_poll", &["with `nfds` as its length"]),
    ("aeron_publication_t", "local_sockaddrs", &["trusting `iov_len`"]),
    (
        "aeron_exclusive_publication_t",
        "local_sockaddrs",
        &["trusting `iov_len`"],
    ),
    ("aeron_subscription_t", "local_sockaddrs", &["trusting `iov_len`"]),
    (
        "aeron_counters_reader_t",
        "aeron_local_sockaddr_find_addrs",
        &["trusting `iov_len`"],
    ),
    (
        "aeron_context_t",
        "set_use_conductor_agent_invoker",
        &[
            "before `Aeron::new`",
            "every client call",
            "drop or close",
            "thread that calls `main_do_work`",
        ],
    ),
    // Safe, but it has a rule
    ("aeron_t", "main_idle_strategy", &["only in agent-invoker mode"]),
];

#[test]
fn docs_say_what_the_caller_must_do() {
    let bindings = all();
    for (native, name, texts) in CONTRACTS {
        let method = bindings
            .iter()
            .filter(|bindings| bindings.wrappers.contains_key(*native))
            .find_map(|bindings| all_methods(bindings, native).remove(*name))
            .unwrap_or_else(|| panic!("{native}::{name} does not exist"));
        let docs = method
            .attrs
            .iter()
            .map(|attr| attr.to_token_stream().to_string())
            .join("\n");
        for text in *texts {
            assert_eq!(docs.matches(text).count(), 1, "{native}::{name}: {text}\n{docs}");
        }
    }
}

/// A call that waits says so, and names the one that does not
#[test]
fn a_blocking_call_names_the_one_that_does_not_block() {
    let bindings = all();
    let mut checked = 0;
    for bindings in &bindings {
        for native in bindings.wrappers.keys() {
            let methods = methods(bindings, native);
            for (name, method) in &methods {
                let instead = match name.as_str() {
                    "poll_blocking" => "poll".to_owned(),
                    name => format!("async_{name}"),
                };
                if methods.contains_key(&instead) {
                    let first = method.attrs.iter().find(|attr| attr.path().is_ident("doc"));
                    let first = first.to_token_stream().to_string();
                    assert!(first.contains("Blocks the thread"), "{native}::{name}: {first}");
                    assert!(
                        first.contains(&format!("[`Self::{instead}`]")),
                        "{native}::{name}: {first}"
                    );
                    checked += 1;
                }
            }
        }
    }
    assert!(checked > 20, "only {checked} blocking calls were found");

    let archive = methods(&bindings[1], "aeron_archive_t");
    for (name, waits) in [("start_replay", true), ("poll_for_recording_signals", false)] {
        let docs = archive[name]
            .attrs
            .iter()
            .map(|attr| attr.to_token_stream().to_string())
            .join("\n");
        assert_eq!(docs.contains(ARCHIVE_REQUEST), waits, "{name}: {docs}");
    }
}

#[test]
fn each_unsafe_method_has_one_safety_section() {
    let mut checked = 0;
    for bindings in &all() {
        for native in bindings.wrappers.keys() {
            for (name, method) in methods(bindings, native) {
                if is_safe(&method) || !matches!(method.vis, syn::Visibility::Public(_)) {
                    continue;
                }
                let docs = method
                    .attrs
                    .iter()
                    .map(|attr| attr.to_token_stream().to_string())
                    .join("\n");
                assert_eq!(docs.matches("# Safety").count(), 1, "{native}::{name}: {docs}");
                checked += 1;
            }
        }
    }
    assert!(checked > 100, "only {checked} unsafe methods were found");
}

/// `default()` cannot report an error, so a type whose `_init` may fail has none
#[test]
fn defaults_come_only_from_an_init_that_cannot_fail() {
    let thing = "pub struct aeron_thing_stct { pub length: i64 }
        pub type aeron_thing_t = aeron_thing_stct;";
    let init = "extern \"C\" { pub fn aeron_thing_init(thing: *mut aeron_thing_t) -> c_int; }";
    let has_default = |bindings: &crate::CBinding, native: &str| {
        let code = crate::test_bindings::wrapper(bindings, native)
            .to_token_stream()
            .to_string();
        code.contains("impl Default for")
    };
    assert!(has_default(&declared(thing), "aeron_thing_t"));
    assert!(!has_default(&declared(&format!("{thing}{init}")), "aeron_thing_t"));
    assert!(has_default(
        &crate::test_bindings::archive(),
        "aeron_archive_replay_params_t"
    ));
}

/// `(C type, method, part of its signature)`. The wrapper fills in what follows from a Rust type,
/// leaves to the caller what only the caller knows, and says how long a result lives
#[test]
fn signatures_have_these_parts() {
    let bindings = all();
    for (native, name, part) in [
        // The conductor thread can hold the image that fills its constants, so they lend the handle
        (
            "aeron_image_constants_t",
            "subscription",
            "-> Option < AeronSubscription < Lent <",
        ),
        // The record keeps these open
        (
            "aeron_archive_replication_params_t",
            "encoded_credentials",
            "-> Option < Ref <",
        ),
        // C takes an array, and only the caller knows how long it is
        ("pollfd", "aeron_poll", "nfds :"),
        ("aeron_publication_t", "local_sockaddrs", "address_vec_len :"),
        ("aeron_exclusive_publication_t", "local_sockaddrs", "address_vec_len :"),
        ("aeron_subscription_t", "local_sockaddrs", "address_vec_len :"),
        (
            "aeron_counters_reader_t",
            "aeron_local_sockaddr_find_addrs",
            "address_vec_len :",
        ),
        // The size of the address is that of its type
        ("aeron_t", "socket_bind", "(fd : aeron_socket_t , address : & Sockaddr)"),
        // The message is text, not a format
        ("aeron_t", "err_set", "message : & std :: ffi :: CStr"),
        ("aeron_t", "err_append", "message : & std :: ffi :: CStr"),
        // A `Handler`, or a closure
        ("aeron_uri_t", "parse_params", "fn parse_params <"),
        ("aeron_uri_t", "parse_params_fn", "fn parse_params_fn <"),
        ("aeron_uri_t", "new", "fn new ("),
        ("aeron_uri_t", "clone_struct", "fn clone_struct ("),
    ] {
        let method = bindings
            .iter()
            .filter(|bindings| bindings.wrappers.contains_key(native))
            .find_map(|bindings| all_methods(bindings, native).remove(name))
            .unwrap_or_else(|| panic!("{native}::{name} does not exist"));
        let signature = method.sig.to_token_stream().to_string();
        assert!(signature.contains(part), "{native}: {signature}");
    }
}
