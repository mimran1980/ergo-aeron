//! Consumer tests for generated value APIs and stateless native calls.
use ergo_aeron::*;

#[cfg(feature = "internals")]
#[test]
fn initialized_headers_can_be_wrapped_and_copied_without_unsafe() {
    let native = bindings::aeron_frame_header_t {
        frame_length: 128,
        version: 1,
        flags: 0xc0,
        type_: 7,
    };
    let copy = {
        let header = AeronFrameHeader::from_native(native);
        header.clone_struct()
    };
    assert_eq!(copy.frame_length(), 128);
    assert_eq!(copy.version(), 1);
    assert_eq!(copy.flags(), 0xc0);
    assert_eq!(copy.type_(), 7);
    let zero = AeronFrameHeader::new_zeroed_on_stack();
    assert_eq!(zero.frame_length(), 0);
}

#[test]
fn subscription_constants_own_their_channel() -> Result<(), Box<dyn std::error::Error>> {
    let constants = {
        let channel = std::ffi::CString::new("aeron:ipc")?;
        let constants = AeronSubscriptionConstants::new(&channel, None, None, 17, 42, 0)?;
        assert_ne!(constants.get_inner_ref().channel, channel.as_ptr());
        constants
    };
    assert_eq!(constants.channel(), "aeron:ipc");
    assert!(constants.on_available_image().is_none());
    assert!(constants.on_unavailable_image().is_none());
    Ok(())
}

#[test]
fn buffer_records_copy_only_addresses() -> Result<(), AeronCError> {
    let mut values = [0_u8; 8];
    let mut metadata = [0_u8; 16];
    let buffers =
        AeronCountersReaderBuffers::new(values.as_mut_ptr(), metadata.as_mut_ptr(), values.len(), metadata.len())?;
    let copy = buffers.clone_struct();
    drop(buffers);
    assert_eq!(copy.values(), values.as_mut_ptr());
    assert_eq!(copy.metadata(), metadata.as_mut_ptr());
    assert_eq!(copy.values_length(), values.len());
    assert_eq!(copy.metadata_length(), metadata.len());
    Ok(())
}

#[test]
fn mapped_file_copies_an_address_without_accessing_it() -> Result<(), AeronCError> {
    let addr = std::ptr::without_provenance_mut(1);
    let file = AeronMappedFile::new(addr, 4096)?;
    let inline = AeronMappedFile::from_native(file.into());
    let copy = inline.clone_struct();
    assert_eq!(copy.addr(), addr);
    assert_eq!(copy.length(), 4096);
    Ok(())
}

#[test]
fn an_empty_mapped_file_is_usable_without_initialisation() {
    assert!(AeronMappedFile::new_zeroed_on_stack().addr().is_null());
}

#[cfg(feature = "internals")]
#[test]
fn empty_native_records_are_usable_without_initialisation() -> Result<(), AeronCError> {
    let params = AeronUriParams::new_zeroed_on_stack();
    assert_eq!(params.length(), 0);
    assert_eq!(params.aeron_uri_get_int32(c"missing")?, None);
    assert!(AeronIdleStrategy::new_zeroed_on_heap().idle().is_none());
    Ok(())
}

#[cfg(feature = "internals")]
#[test]
fn stateless_idle_calls_accept_unused_pointers() {
    let idle: [fn(*mut std::ffi::c_void, i32); 3] = [
        AeronIdleStrategy::yielding_idle,
        AeronIdleStrategy::busy_spinning_idle,
        AeronIdleStrategy::noop_idle,
    ];
    for state in [std::ptr::null_mut(), std::ptr::without_provenance_mut(1)] {
        for work in [0, 1] {
            for idle in idle {
                idle(state, work);
            }
        }
    }
}

#[test]
fn connecting_to_a_directory_with_a_nul_is_an_error() {
    let error = Aeron::connect_dir("a\0b").expect_err("C text ends at the NUL");
    assert!(error.to_string().contains("NUL"), "{error}");
}

#[cfg(feature = "internals")]
#[test]
fn temporary_directory_text_borrows_the_caller_buffer() {
    fn temporary_directory(buffer: &mut [u8]) -> &str {
        Aeron::tmpdir(buffer)
    }
    let mut buffer = [0u8; 4096];
    assert!(!temporary_directory(&mut buffer).is_empty());
    // Windows reports failure for an empty buffer. POSIX returns its constant path.
    let _ = temporary_directory(&mut []);
}
