use crate::{AeronArchiveContext, AeronCError};
use crate::{ResourceStorage, ResourceStorageExt, bindings};
use std::sync::{Arc, Mutex};

/// Calls the error handler that the context has, as C does for an error from the Archive.
pub(super) fn run_error_handler<S>(context: &AeronArchiveContext<S>)
where
    S: ResourceStorage<bindings::aeron_archive_context_t>,
{
    // SAFETY: each test that calls this has set a handler, and C only reads the text.
    unsafe { bindings::aeron_archive_context_invoke_error_handler(context.get_inner(), 1, 0, c"test".as_ptr()) };
}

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
    run_error_handler(&context);

    let observed = calls.clone();
    let replacement: ErrorCallback = Box::new(move |_, _| observed.lock().unwrap().push(2));
    let previous = std::mem::replace(&mut *alias.lock(), replacement);
    // Captured values are dropped after the callback mutex is released.
    assert!(handler.inner.try_lock().is_ok());
    drop(previous);
    assert!(lifetime.upgrade().is_none());
    assert_eq!(pointer, handler.as_raw());
    assert_eq!(context.inner.dependency_len(), dependencies);

    run_error_handler(&context);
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
    run_error_handler(&ctx);
    run_error_handler(&ctx);
    assert_eq!(*calls.lock().unwrap(), vec![2]);
    Ok(())
}
