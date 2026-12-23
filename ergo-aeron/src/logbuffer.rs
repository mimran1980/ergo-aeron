//! Convert between a stream position and a term ID and offset.
//! Use the stream's initial term ID and `position_bits_to_shift` (the base-2
//! logarithm of its term length in bytes). Term IDs wrap from i32::MAX to i32::MIN.

// These inline functions have external definitions in aeron_logbuffer_descriptor.c.
unsafe extern "C" {
    fn aeron_logbuffer_compute_position(term_id: i32, offset: i32, shift: usize, initial: i32) -> i64;
    fn aeron_logbuffer_compute_term_begin_position(term_id: i32, shift: usize, initial: i32) -> i64;
    fn aeron_logbuffer_compute_term_id_from_position(position: i64, shift: usize, initial: i32) -> i32;
    fn aeron_logbuffer_compute_term_offset_from_position(position: i64, shift: usize) -> i32;
}

/// Get the stream position in bytes of an offset within a term.
pub fn compute_position(term_id: i32, term_offset: i32, position_bits_to_shift: usize, initial_term_id: i32) -> i64 {
    // SAFETY: the stream's term count and shift give a position that fits in i64.
    unsafe { aeron_logbuffer_compute_position(term_id, term_offset, position_bits_to_shift, initial_term_id) }
}

/// Get the stream position of the first byte in a term.
pub fn compute_term_begin_position(term_id: i32, position_bits_to_shift: usize, initial_term_id: i32) -> i64 {
    // SAFETY: the stream's term count and shift give a position that fits in i64.
    unsafe { aeron_logbuffer_compute_term_begin_position(term_id, position_bits_to_shift, initial_term_id) }
}

/// Find the term containing a stream position.
pub fn compute_term_id_from_position(position: i64, position_bits_to_shift: usize, initial_term_id: i32) -> i32 {
    // SAFETY: Aeron term shifts range from 16 to 30. C adds the term count with wrapping.
    unsafe { aeron_logbuffer_compute_term_id_from_position(position, position_bits_to_shift, initial_term_id) }
}

/// Find the byte offset within the term containing a stream position.
pub fn compute_term_offset_from_position(position: i64, position_bits_to_shift: usize) -> i32 {
    // SAFETY: Aeron term shifts range from 16 to 30, within the width of C's mask.
    unsafe { aeron_logbuffer_compute_term_offset_from_position(position, position_bits_to_shift) }
}
