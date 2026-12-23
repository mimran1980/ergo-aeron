use crate::ResourceStorageExt;
use crate::{AeronArchiveContext, AeronCError};
use std::sync::{Arc, Mutex};

#[test]
fn returned_handler_replaces_callback_without_registering_again() -> Result<(), AeronCError> {
    type ErrorCallback = Box<dyn FnMut(i32, &str) + Send>;
    let context = AeronArchiveContext::new()?;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let observed = calls.clone();
    let capture = Arc::new(());
    let lifetime = Arc::downgrade(&capture);
    let callback: ErrorCallback = Box::new(move |_, _| {
        std::hint::black_box(&capture);
        observed.lock().unwrap().push(1);
    });
    let handler = context.set_error_handler(Some(callback))?.unwrap();
    let alias = handler.clone();
    let pointer = handler.as_raw();
    let dependencies = context.inner.dependency_len();
    context.invoke_error_handler(1, 0, c"before replacement");

    let observed = calls.clone();
    let replacement: ErrorCallback = Box::new(move |_, _| observed.lock().unwrap().push(2));
    let previous = std::mem::replace(&mut *alias.lock(), replacement);
    // Captured values are dropped after the callback mutex is released.
    assert!(handler.inner.try_lock().is_ok());
    drop(previous);
    assert!(lifetime.upgrade().is_none());
    assert_eq!(pointer, handler.as_raw());
    assert_eq!(context.inner.dependency_len(), dependencies);

    context.invoke_error_handler(2, 0, c"after replacement");
    assert_eq!(*calls.lock().unwrap(), vec![1, 2]);
    Ok(())
}

#[test]
fn an_error_handler_keeps_its_state_and_recovers_after_a_panic() -> Result<(), AeronCError> {
    let ctx = AeronArchiveContext::new()?;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let observed = calls.clone();
    let mut count = 0;
    ctx.set_error_handler(Some(move |_: i32, _: &str| {
        count += 1;
        if count == 1 {
            panic!("test callback panic");
        }
        observed.lock().unwrap().push(count);
    }))?;
    ctx.invoke_error_handler(2, 0, c"panic");
    ctx.invoke_error_handler(3, 0, c"next");
    assert_eq!(*calls.lock().unwrap(), vec![2]);
    Ok(())
}
