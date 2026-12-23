//! The URI builder's settings with fixed values, as a real driver understands them.
use ergo_aeron::bindings::{AERON_SPY_PREFIX, aeron_flow_control_tagged_options_t};
use ergo_aeron::testing::{EmbeddedDriver, find_unused_udp_port};
use ergo_aeron::*;
use std::ffi::{c_char, c_int};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);

fn eventually<T>(mut attempt: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(value) = attempt() {
            return value;
        }
        assert!(Instant::now() < deadline, "no result after {TIMEOUT:?}");
        std::thread::yield_now();
    }
}

/// A new port each time, because the driver closes a dropped publication's socket a moment later.
fn endpoint() -> String {
    static NEXT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(24_200);
    let start = NEXT.fetch_add(20, std::sync::atomic::Ordering::Relaxed);
    format!("127.0.0.1:{}", find_unused_udp_port(start).unwrap())
}

/// Aeron's own parser of the `fc` parameter reads each setting back
#[test]
fn flow_control_text_has_the_settings_that_c_reads() {
    unsafe extern "C" {
        // aeron_flow_control.h, which the bindings leave out
        fn aeron_flow_control_parse_tagged_options(
            length: usize,
            options: *const c_char,
            parsed: *mut aeron_flow_control_tagged_options_t,
        ) -> c_int;
    }
    let timeout = Some(Duration::from_millis(1_500));
    let tagged = |group_tag, group_min_size, timeout| ChannelFlowControl::Tagged {
        group_tag,
        group_min_size,
        timeout,
    };
    for (flow_control, name, group_tag, group_min_size, timeout_ns) in [
        (ChannelFlowControl::Max, "max", None, None, None),
        (
            ChannelFlowControl::Min {
                group_min_size: None,
                timeout: None,
            },
            "min",
            None,
            None,
            None,
        ),
        (
            ChannelFlowControl::Min {
                group_min_size: Some(3),
                timeout,
            },
            "min",
            None,
            Some(3),
            Some(1_500_000_000),
        ),
        (tagged(Some(-7), None, None), "tagged", Some(-7), None, None),
        (tagged(None, Some(2), None), "tagged", None, Some(2), None),
        (
            tagged(Some(9), Some(2), timeout),
            "tagged",
            Some(9),
            Some(2),
            Some(1_500_000_000),
        ),
    ] {
        let text = flow_control.to_string();
        // SAFETY: C fills the zeroed struct and keeps pointers into `text`, which outlives it.
        let parsed = unsafe {
            let mut parsed: aeron_flow_control_tagged_options_t = std::mem::zeroed();
            let result = aeron_flow_control_parse_tagged_options(text.len(), text.as_ptr().cast(), &mut parsed);
            assert_eq!(result, 1, "{text}: {}", Aeron::errmsg_owned());
            parsed
        };
        assert_eq!(&text[..parsed.strategy_name_length], name);
        let some = |present: bool, value: i64| present.then_some(value);
        assert_eq!(some(parsed.group_tag.is_present, parsed.group_tag.value), group_tag);
        assert_eq!(
            some(parsed.group_min_size.is_present, parsed.group_min_size.value.into()),
            group_min_size
        );
        assert_eq!(
            some(parsed.timeout_ns.is_present, parsed.timeout_ns.value as i64),
            timeout_ns
        );
    }
}

/// The driver refuses a flow control or congestion control that it does not know
#[test]
fn the_driver_accepts_each_flow_and_congestion_control() -> Result<(), Box<dyn std::error::Error>> {
    let driver = EmbeddedDriver::launch()?;
    let client = Aeron::connect_dir(driver.dir())?;
    let publication = |fc: &str| -> Result<AeronPublication, AeronCError> {
        let builder = AeronUriStringBuilder::udp_control(&endpoint(), ControlMode::Dynamic)?;
        builder.put_str(c"fc", fc)?;
        client.add_publication(&builder.build()?, 1, TIMEOUT)
    };
    for flow_control in [
        ChannelFlowControl::Max,
        ChannelFlowControl::Min {
            group_min_size: Some(1),
            timeout: Some(Duration::from_secs(1)),
        },
        ChannelFlowControl::Tagged {
            group_tag: Some(5),
            group_min_size: Some(1),
            timeout: None,
        },
    ] {
        publication(&flow_control.to_string()).map_err(|error| format!("{flow_control:?}: {error}"))?;
    }
    // An option without a name in the enum
    publication("max,rrwm:8")?;
    assert!(publication("fastest").is_err());

    let image = |cc: ChannelCongestionControl| -> Result<(), Box<dyn std::error::Error>> {
        let builder = AeronUriStringBuilder::udp(&endpoint())?;
        let subscription = client.add_subscription(&builder.cc(cc)?.build()?, 2, TIMEOUT)?;
        builder.remove(c"cc")?;
        let publication = client.add_publication(&builder.build()?, 2, TIMEOUT)?;
        eventually(|| (publication.is_connected() && subscription.is_connected()).then_some(()));
        Ok(())
    };
    image(ChannelCongestionControl::Static)?;
    image(ChannelCongestionControl::Cubic)?;
    Ok(())
}

#[test]
fn timestamp_offsets_put_the_time_where_they_say() -> Result<(), Box<dyn std::error::Error>> {
    let driver = EmbeddedDriver::launch()?;
    let client = Aeron::connect_dir(driver.dir())?;
    let endpoint = endpoint();
    let receive = AeronUriStringBuilder::udp(&endpoint)?;
    receive.channel_rcv_timestamp_offset(TimestampOffset::Bytes(8))?;
    let subscription = client.add_subscription(&receive.build()?, 3, TIMEOUT)?;
    let send = AeronUriStringBuilder::udp(&endpoint)?;
    send.channel_snd_timestamp_offset(TimestampOffset::Reserved)?;
    let publication = client.add_publication(&send.build()?, 3, TIMEOUT)?;

    eventually(|| publication.offer(&[0; 16]).ok());
    let (first, second, reserved) = eventually(|| {
        let mut found = None;
        subscription
            .poll_fragments(
                |payload, header| {
                    let word = |at: usize| i64::from_le_bytes(payload[at..at + 8].try_into().unwrap());
                    found = Some((word(0), word(8), header.reserved_value()));
                },
                1,
            )
            .unwrap();
        found
    });
    assert_eq!(first, 0, "the first 8 bytes are the message's own");
    assert!(second > 0 && reserved > 0, "{second} {reserved}");
    Ok(())
}

#[test]
fn a_session_id_is_a_number_or_the_tag_of_a_publication() -> Result<(), Box<dyn std::error::Error>> {
    let driver = EmbeddedDriver::launch()?;
    let client = Aeron::connect_dir(driver.dir())?;
    let channel = |session: SessionId, tags: &str| -> Result<std::ffi::CString, AeronCError> {
        AeronUriStringBuilder::udp(&endpoint())?
            .session_id(session)?
            .tags(tags)?
            .build()
    };
    let first = client.add_publication(&channel(SessionId::Id(-42), "100,200")?, 4, TIMEOUT)?;
    assert_eq!(first.session_id(), -42);
    let second = client.add_publication(&channel(SessionId::Tag(200), "101,201")?, 4, TIMEOUT)?;
    assert_eq!(second.session_id(), -42);
    Ok(())
}

#[test]
fn a_spy_reads_a_publication_without_the_network() -> Result<(), Box<dyn std::error::Error>> {
    let driver = EmbeddedDriver::launch()?;
    let client = Aeron::connect_dir(driver.dir())?;
    let builder = AeronUriStringBuilder::udp(&endpoint())?;
    let publication = client.add_exclusive_publication(&builder.build()?, 5, TIMEOUT)?;
    let spy = builder.spy()?.build()?;
    let prefix = std::ffi::CStr::from_bytes_until_nul(AERON_SPY_PREFIX)?;
    assert!(spy.to_bytes().starts_with(prefix.to_bytes()), "{spy:?}");
    let subscription = client.add_subscription(&spy, 5, TIMEOUT)?;
    eventually(|| (subscription.image_count() == Ok(1)).then_some(()));
    assert_eq!(
        subscription.image_at_index(0).unwrap().session_id()?,
        publication.session_id()
    );
    assert_eq!(publication.stream_id(), 5);
    Ok(())
}
