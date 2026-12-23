//! The raw bindings are `ergo-aeron-sys`'s own types, not a second copy: Aeron's externs are
//! declared once (ADR 0004), and values pass between the two crates without conversion.

use std::any::TypeId;

#[test]
fn client_bindings_are_the_sys_crate_types() {
    assert_eq!(
        TypeId::of::<ergo_aeron::bindings::aeron_context_t>(),
        TypeId::of::<ergo_aeron_sys::aeron::aeron_context_t>()
    );
    assert_eq!(
        TypeId::of::<ergo_aeron::bindings::aeron_uri_type_t>(),
        TypeId::of::<ergo_aeron_sys::aeron::aeron_uri_type_t>()
    );
}

#[test]
fn archive_bindings_are_the_sys_crate_types() {
    assert_eq!(
        TypeId::of::<ergo_aeron::bindings::aeron_archive_context_t>(),
        TypeId::of::<ergo_aeron_sys::aeron::aeron_archive_context_t>()
    );
    assert_eq!(
        TypeId::of::<ergo_aeron::bindings::aeron_archive_client_recording_signal_t>(),
        TypeId::of::<ergo_aeron_sys::aeron::aeron_archive_client_recording_signal_t>()
    );
}

#[test]
fn media_driver_bindings_are_the_sys_crate_types() {
    assert_eq!(
        TypeId::of::<ergo_aeron::bindings::aeron_driver_context_t>(),
        TypeId::of::<ergo_aeron_sys::aeron::aeron_driver_context_t>()
    );
    assert_eq!(
        TypeId::of::<ergo_aeron::bindings::aeron_threading_mode_t>(),
        TypeId::of::<ergo_aeron_sys::aeron::aeron_threading_mode_t>()
    );
}
