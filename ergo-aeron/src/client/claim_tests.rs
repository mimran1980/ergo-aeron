//! Check that the guard's commit, abort and drop leave the frame that Aeron's own functions leave.
use super::*;

fn frame() -> aeron_data_header_t {
    aeron_data_header_t {
        frame_header: aeron_frame_header_t {
            frame_length: -64,
            version: 0,
            flags: 0xc0,
            type_: 1,
        },
        session_id: 17,
        stream_id: 29,
        term_id: 41,
        reserved_value: 0x123456789,
        ..Default::default()
    }
}

fn claim<'a>(header: &'a mut aeron_data_header_t, payload: &'a mut [u8]) -> AeronClaim<'a> {
    AeronClaim {
        native: aeron_buffer_claim_t {
            frame_header: std::ptr::from_mut(header).cast(),
            data: payload.as_mut_ptr(),
            length: payload.len(),
        },
        position: 1234,
        _publication: std::marker::PhantomData,
    }
}

/// The frame a commit leaves: the length is published, everything else is untouched
fn committed(length: usize) -> aeron_data_header_t {
    let mut expected = frame();
    expected.frame_header.frame_length = (length + AERON_DATA_HEADER_LENGTH) as i32;
    expected
}

/// The frame an abort leaves: a padding frame of the same length
fn aborted(length: usize) -> aeron_data_header_t {
    let mut expected = committed(length);
    expected.frame_header.type_ = AERON_HDR_TYPE_PAD;
    expected
}

#[test]
fn guard_commit_abort_and_drop_update_the_frame() {
    for length in [0, 1, 32, 1024] {
        let mut payload = vec![7; length];

        let mut header = frame();
        assert_eq!(claim(&mut header, &mut payload).commit(), 1234);
        assert_eq!(header, committed(length), "commit, length={length}");

        // `commit` makes this C function's store itself, so the two must leave the same frame
        let mut header = frame();
        let guard = claim(&mut header, &mut payload);
        let mut native = guard.native;
        std::mem::forget(guard);
        // SAFETY: the claim points at the local frame and payload
        assert_eq!(unsafe { aeron_buffer_claim_commit(&mut native) }, 0);
        assert_eq!(header, committed(length), "C's commit, length={length}");

        let mut header = frame();
        claim(&mut header, &mut payload).abort();
        assert_eq!(header, aborted(length), "abort, length={length}");

        let mut header = frame();
        drop(claim(&mut header, &mut payload));
        assert_eq!(header, aborted(length), "drop, length={length}");
    }
}

#[test]
fn unwinding_aborts_the_claim() {
    let mut header = frame();
    let mut payload = [0; 32];
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = claim(&mut header, &mut payload);
        panic!("abort during unwind");
    }));
    assert!(result.is_err());
    assert_eq!(header, aborted(payload.len()));
}
