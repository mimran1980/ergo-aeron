#![cfg(feature = "test-loss")]

use ergo_aeron::AeronDriverContext;
use ergo_aeron::bindings::*;
use ergo_aeron::testing::{DataInRangeLoss, SetupAtPositionLoss};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn with_endpoint(
    context: &AeronDriverContext,
    check: impl FnOnce(&aeron_loss_generator_t, &mut aeron_udp_channel_t) -> TestResult,
) -> TestResult {
    let mut endpoint = aeron_receive_channel_endpoint_stct::default();
    let mut channel = aeron_udp_channel_t::default();
    let native = context.get_inner_ref();
    let supply = native.receive_channel_loss_supplier_func.ok_or("missing supplier")?;
    // SAFETY: call the installed supplier with its own context, then mirror the
    // driver's endpoint setup and teardown while the channel and context live.
    unsafe {
        supply(native.receive_channel_loss_supplier_clientd, &mut endpoint);
        endpoint.conductor_fields.udp_channel = &mut channel;
        let generator = endpoint.data_loss_generator.as_ref().ok_or("missing generator")?;
        let result = check(generator, &mut channel);
        generator.close.ok_or("missing close")?(endpoint.data_loss_generator.cast_mut());
        result
    }
}

#[test]
fn data_loss_is_half_open_and_exempts_matching_endpoints() -> TestResult {
    let context = AeronDriverContext::new()?;
    let loss = DataInRangeLoss::new(7, 9, 32..96, c"X");
    loss.install(&context)?;
    with_endpoint(&context, |generator, channel| {
        let detailed = generator.should_drop_frame_detailed.ok_or("missing DATA callback")?;
        let frame = [64_i32; 16];
        // SAFETY: this callback ignores the address and reads only the frame header.
        let drops = |offset| unsafe {
            detailed(
                generator.state,
                std::ptr::null(),
                frame.as_ptr().cast(),
                7,
                8,
                9,
                offset,
                64,
            )
        };
        assert!(!drops(32));
        loss.enable();
        assert!(!drops(0));
        assert!(drops(32));
        assert!(drops(64));
        assert!(!drops(96));
        channel.original_uri[0] = b'X' as _;
        assert!(!drops(32));
        assert_eq!(loss.frames_dropped(), 2);
        Ok(())
    })
}

#[test]
fn setup_loss_matches_the_join_position() -> TestResult {
    let context = AeronDriverContext::new()?;
    let loss = SetupAtPositionLoss::new(7, 8, 9, 32, c"");
    loss.install(&context)?;
    loss.enable();
    with_endpoint(&context, |generator, _| {
        let simple = generator.should_drop_frame_simple.ok_or("missing SETUP callback")?;
        let drops = |term_offset| {
            let mut setup = aeron_setup_header_t {
                stream_id: 7,
                initial_term_id: 8,
                active_term_id: 9,
                term_offset,
                ..Default::default()
            };
            setup.frame_header.type_ = AERON_HDR_TYPE_SETUP;
            // SAFETY: the supplied length covers this SETUP header. The callback ignores the address.
            unsafe {
                simple(
                    generator.state,
                    std::ptr::null(),
                    std::ptr::from_ref(&setup).cast(),
                    size_of_val(&setup) as i32,
                )
            }
        };
        assert!(!drops(64));
        assert!(drops(32));
        loss.disable();
        assert!(!drops(32));
        assert_eq!(loss.setups_dropped(), 1);
        Ok(())
    })
}
