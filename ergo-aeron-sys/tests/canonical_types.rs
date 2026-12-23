//! A raw user passes one client handle to the archive and driver functions, so every module must
//! name the same type, with the layout of the one definition in `aeron`.

use std::any::TypeId;
use std::mem::size_of;

use ergo_aeron_sys::{aeron, client};

#[test]
fn the_client_module_names_the_canonical_types() {
    assert_eq!(TypeId::of::<client::aeron_t>(), TypeId::of::<aeron::aeron_t>());
    assert_eq!(
        TypeId::of::<client::aeron_context_t>(),
        TypeId::of::<aeron::aeron_context_t>()
    );
    // The client header only declares this struct; the canonical bindings see its fields.
    assert_eq!(
        size_of::<client::aeron_counters_reader_stct>(),
        size_of::<aeron::aeron_counters_reader_stct>()
    );
    assert!(size_of::<client::aeron_counters_reader_stct>() > 0);
}

#[cfg(feature = "archive")]
#[test]
fn a_client_handle_is_an_archive_handle() {
    use ergo_aeron_sys::archive;
    assert_eq!(TypeId::of::<archive::aeron_t>(), TypeId::of::<client::aeron_t>());
    let handle: *mut client::aeron_t = std::ptr::null_mut();
    // Compiles only when `aeron_archive_context_set_aeron` takes the client's own `aeron_t`
    let _set: unsafe extern "C" fn(*mut archive::aeron_archive_context_t, *mut client::aeron_t) -> i32 =
        archive::aeron_archive_context_set_aeron;
    assert!(handle.is_null());
}

#[cfg(feature = "media-driver")]
#[test]
fn the_driver_and_client_share_their_types() {
    use ergo_aeron_sys::media_driver;
    assert_eq!(TypeId::of::<media_driver::aeron_t>(), TypeId::of::<client::aeron_t>());
    assert_eq!(
        TypeId::of::<media_driver::aeron_counters_reader_t>(),
        TypeId::of::<client::aeron_counters_reader_t>()
    );
}
