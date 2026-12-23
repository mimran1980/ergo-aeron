//! Native enums carry their Rust names and checked integer conversions in this crate, the only
//! one where Rust's orphan rule allows those impls.

use ergo_aeron_sys::client::{aeron_controlled_fragment_handler_action_en, aeron_uri_type_enum};

#[test]
fn native_enums_have_rust_names() {
    assert_eq!(aeron_uri_type_enum::Udp, aeron_uri_type_enum::AERON_URI_UDP);
    assert_eq!(
        aeron_controlled_fragment_handler_action_en::Continue,
        aeron_controlled_fragment_handler_action_en::AERON_ACTION_CONTINUE
    );
}

#[test]
fn native_enums_convert_to_and_from_their_integer() {
    let ipc = aeron_uri_type_enum::AERON_URI_IPC as u32;
    assert_eq!(aeron_uri_type_enum::try_from(ipc), Ok(aeron_uri_type_enum::Ipc));
    assert_eq!(aeron_uri_type_enum::try_from(u32::MAX), Err(u32::MAX));
    assert_eq!(
        u32::from(aeron_uri_type_enum::Unknown),
        aeron_uri_type_enum::AERON_URI_UNKNOWN as u32
    );
}

#[cfg(feature = "archive")]
#[test]
fn archive_enums_convert_from_their_integer() {
    use ergo_aeron_sys::archive::aeron_archive_client_recording_signal_en as Signal;
    assert_eq!(
        Signal::try_from(Signal::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_STOP as i32),
        Ok(Signal::Stop)
    );
}

#[cfg(feature = "media-driver")]
#[test]
fn media_driver_enums_have_rust_names() {
    use ergo_aeron_sys::media_driver::aeron_threading_mode_enum;
    assert_eq!(
        aeron_threading_mode_enum::Shared,
        aeron_threading_mode_enum::AERON_THREADING_MODE_SHARED
    );
}
