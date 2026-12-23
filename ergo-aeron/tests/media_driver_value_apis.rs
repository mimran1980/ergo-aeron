//! Consumer tests for native records and driver callbacks with no pointer access.
use ergo_aeron::*;

#[test]
fn unlimited_counter_label_length_returns_the_complete_label() -> Result<(), AeronCError> {
    const LIMIT: usize = bindings::AERON_COUNTER_MAX_LABEL_LENGTH;
    let mut metadata = bindings::aeron_counter_metadata_descriptor_t {
        state: bindings::AERON_COUNTER_RECORD_ALLOCATED,
        type_id: 0,
        free_for_reuse_deadline_ms: 0,
        key: [0; 112],
        label_length: LIMIT as i32,
        label: [b'x'; LIMIT],
    };
    let mut values = [0_u64; 16];
    let mut native = bindings::aeron_counters_reader_t {
        values: values.as_mut_ptr().cast(),
        metadata: std::ptr::from_mut(&mut metadata).cast(),
        values_length: std::mem::size_of_val(&values),
        metadata_length: std::mem::size_of_val(&metadata),
        max_counter_id: 0,
    };
    // SAFETY: both buffers and the reader stay live until the native copy finishes.
    let reader = unsafe { AeronCountersReader::from_ptr(&mut native) };
    let label = reader.get_counter_label_owned(0, usize::MAX)?;
    assert_eq!(label.as_bytes(), &[b'x'; LIMIT]);
    Ok(())
}

/// The raw form of a time setting passes C's integer through, and the plain name takes a `Duration`
#[test]
fn driver_time_settings_have_a_raw_and_a_duration_form() -> Result<(), AeronCError> {
    use std::time::Duration;
    let context = AeronDriverContext::new()?;
    let time = Duration::from_nanos(1_234_567);

    context.set_conductor_cycle_threshold(time);
    context.set_sender_cycle_threshold(time);
    context.set_receiver_cycle_threshold(time);
    context.set_name_resolver_threshold(time);
    assert_eq!(context.get_conductor_cycle_threshold_ns(), 1_234_567);
    assert_eq!(context.get_sender_cycle_threshold(), time);
    assert_eq!(context.get_receiver_cycle_threshold(), time);
    assert_eq!(context.get_name_resolver_threshold(), time);

    // -1 makes the driver use the untethered window limit timeout
    assert_eq!(context.get_untethered_linger_timeout(), None);
    context.set_untethered_linger_timeout(Some(time))?;
    assert_eq!(context.get_untethered_linger_timeout_ns(), 1_234_567);
    assert_eq!(context.get_untethered_linger_timeout(), Some(time));
    context.set_untethered_linger_timeout(None)?;
    assert_eq!(context.get_untethered_linger_timeout_ns(), -1);

    context.set_resolver_bootstrap_neighbor_resolution_interval(time)?;
    assert_eq!(
        context.get_resolver_bootstrap_neighbor_resolution_interval_ns(),
        1_234_567
    );
    assert_eq!(context.get_resolver_bootstrap_neighbor_resolution_interval(), time);

    context.set_timer_interval_ns(u64::MAX)?;
    assert_eq!(context.get_timer_interval_ns(), u64::MAX);
    Ok(())
}

// On Windows the address is a union, which safe code cannot read
#[cfg(all(unix, feature = "internals"))]
#[test]
fn scalar_alias_records_support_safe_value_operations() {
    let address = InAddr::new(0x1234).unwrap();
    let copy = address.clone_struct();
    drop(address);
    assert_eq!(copy.s_addr(), 0x1234);
    assert_eq!(InAddr::new_zeroed_on_stack().s_addr(), 0);
    let native = bindings::in_addr { s_addr: 0x5678 };
    assert_eq!(InAddr::from_native(native).s_addr(), 0x5678);
}

#[test]
fn fixed_counter_labels_can_be_borrowed_safely() {
    let native = bindings::aeron_system_counter_t {
        label: c"counter".as_ptr(),
        id: 7,
    };
    // SAFETY: the label has static storage and this record has no native writer.
    let counter = unsafe { AeronSystemCounter::from_native(native) };
    assert_eq!(counter.label(), "counter");
    assert_eq!(counter.id(), 7);
    assert_eq!(AeronSystemCounter::new_zeroed_on_stack().label(), "");
}

#[test]
fn default_termination_validators_ignore_their_pointer_arguments() {
    type Validator = fn(*mut std::ffi::c_void, &mut [u8]) -> bool;
    let allow: Validator = AeronDriver::termination_validator_default_allow;
    let deny: Validator = AeronDriver::termination_validator_default_deny;
    for state in [std::ptr::null_mut(), std::ptr::without_provenance_mut(1)] {
        assert!(allow(state, &mut []));
        assert!(!deny(state, &mut []));
        assert!(allow(state, &mut [1, 2, 3]));
        assert!(!deny(state, &mut [1, 2, 3]));
    }
}

#[test]
fn scalar_pointer_getters_return_the_address_without_borrowing_it() {
    let mut value = 7_i64;
    let address = &raw mut value;
    let native = bindings::aeron_position_t {
        counter_id: 0,
        value_addr: address,
    };
    let position = AeronPosition::from_native(native);
    let getter: fn(&AeronPosition<Inline<bindings::aeron_position_t>>) -> *mut i64 = AeronPosition::value_addr;
    let first = getter(&position);
    let second = getter(&position);
    assert_eq!(first, address);
    assert_eq!(second, address);
    // SAFETY: this test owns the value and no reference or native access overlaps.
    unsafe { first.write(9) };
    assert_eq!(value, 9);
}
