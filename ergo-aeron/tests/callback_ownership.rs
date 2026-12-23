use ergo_aeron::*;
use std::sync::Arc;

#[test]
fn replacing_or_clearing_an_unused_handler_releases_its_captures() {
    let context = AeronArchiveContext::new().unwrap();
    let capture = Arc::new(());
    let probe = Arc::downgrade(&capture);
    context
        .set_error_handler(Some(move |_, _: &str| {
            std::hint::black_box(&capture);
        }))
        .unwrap();
    assert!(probe.upgrade().is_some());

    // A different closure type must replace the same native registration.
    context.set_error_handler(Some(|_, _: &str| {})).unwrap();
    assert!(probe.upgrade().is_none());

    let capture = Arc::new(());
    let probe = Arc::downgrade(&capture);
    context
        .set_error_handler(Some(move |_, _: &str| {
            std::hint::black_box(&capture);
        }))
        .unwrap();
    context.set_error_handler::<fn(i32, &str)>(None).unwrap();
    assert!(probe.upgrade().is_none());
}

#[test]
fn callers_can_keep_a_replaced_handler_alive() {
    let context = AeronArchiveContext::new().unwrap();
    let capture = Arc::new(());
    let probe = Arc::downgrade(&capture);
    let handler = context
        .set_error_handler(Some(move |_, _: &str| {
            std::hint::black_box(&capture);
        }))
        .unwrap();
    context.set_error_handler::<fn(i32, &str)>(None).unwrap();
    assert!(probe.upgrade().is_some());
    drop(handler);
    assert!(probe.upgrade().is_none());
}
