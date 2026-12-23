//! Raw-extern round trips through the linked Aeron: the client alone, an embedded driver with one
//! IPC message, and an archive context.

use std::ffi::CStr;
use std::ptr;

use ergo_aeron_sys::client;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn check(rc: i32, what: &str) -> Result<(), String> {
    if rc >= 0 {
        return Ok(());
    }
    // SAFETY: aeron_errmsg returns a NUL-terminated string in Aeron's thread-local storage.
    let msg = unsafe { CStr::from_ptr(client::aeron_errmsg()) };
    Err(format!("{what}: {}", msg.to_string_lossy()))
}

#[test]
fn client_links_and_reports_its_version() -> TestResult {
    // SAFETY: aeron_version_full returns a static NUL-terminated string.
    let version = unsafe { CStr::from_ptr(client::aeron_version_full()) }.to_str()?;
    let bundled = include_str!("../../ergo-aeron-src/aeron/version.txt").trim();
    assert!(version.contains(bundled), "{version} does not name {bundled}");

    let mut ctx = ptr::null_mut();
    // SAFETY: the context is created and closed once on this thread.
    unsafe {
        check(client::aeron_context_init(&mut ctx), "client context init")?;
        check(client::aeron_context_close(ctx), "client context close")?;
    }
    Ok(())
}

#[cfg(feature = "archive")]
#[test]
fn archive_context_opens_and_closes() -> TestResult {
    use ergo_aeron_sys::archive;
    let mut ctx = ptr::null_mut();
    // SAFETY: the context is created and closed once on this thread.
    unsafe {
        check(archive::aeron_archive_context_init(&mut ctx), "archive context init")?;
        check(archive::aeron_archive_context_close(ctx), "archive context close")?;
    }
    Ok(())
}

#[cfg(feature = "media-driver")]
#[test]
fn one_ipc_message_round_trips_through_an_embedded_driver() -> TestResult {
    let echoed = media::roundtrip(b"ergo-aeron-sys smoke")?;
    assert_eq!(echoed, b"ergo-aeron-sys smoke");
    Ok(())
}

/// The driver library carries Aeron's `aeronmd.c`, so a program can run the stock driver. The
/// prebuilt libraries need the same member, which the pointer below forces the linker to resolve.
#[cfg(feature = "media-driver")]
#[test]
fn driver_library_contains_aeronmd_main() {
    type AeronmdMain = unsafe extern "C" fn(std::os::raw::c_int, *mut *mut std::os::raw::c_char) -> std::os::raw::c_int;
    let entry: AeronmdMain = ergo_aeron_sys::aeronmd_main;
    assert_ne!(std::hint::black_box(entry) as usize, 0);
}

#[cfg(feature = "media-driver")]
mod media {
    use std::ffi::{CString, c_void};
    use std::ptr;
    use std::thread;
    use std::time::{Duration, Instant};

    use ergo_aeron_sys::media_driver as sys;

    use super::check;

    unsafe extern "C-unwind" fn on_fragment(
        clientd: *mut c_void,
        buffer: *const u8,
        length: usize,
        _header: *mut sys::aeron_header_t,
    ) {
        // SAFETY: clientd is the Vec passed to aeron_subscription_poll; buffer holds `length` bytes.
        let received = unsafe { &mut *clientd.cast::<Vec<u8>>() };
        received.extend_from_slice(unsafe { std::slice::from_raw_parts(buffer, length) });
    }

    fn wait(deadline: Instant, what: &str) -> Result<(), String> {
        if Instant::now() > deadline {
            return Err(format!("timed out: {what}"));
        }
        thread::sleep(Duration::from_millis(1));
        Ok(())
    }

    /// Starts an embedded driver and a client in a fresh directory, sends `message` over
    /// `aeron:ipc` and returns what the subscription received.
    pub(super) fn roundtrip(message: &[u8]) -> Result<Vec<u8>, String> {
        // A relative name is ASCII wherever the checkout is. C on Windows does not read UTF-8
        std::env::set_current_dir(env!("CARGO_TARGET_TMPDIR")).map_err(|e| e.to_string())?;
        let dir = CString::new(format!("ergo-aeron-sys-smoke-{}", std::process::id())).map_err(|e| e.to_string())?;
        let channel = c"aeron:ipc";
        let deadline = Instant::now() + Duration::from_secs(10);

        // SAFETY: every pointer comes from its Aeron init call, is used on this thread only and
        // is closed once, in reverse order, before returning.
        unsafe {
            let mut dctx = ptr::null_mut();
            check(sys::aeron_driver_context_init(&mut dctx), "driver context init")?;
            check(sys::aeron_driver_context_set_dir(dctx, dir.as_ptr()), "driver dir")?;
            check(
                sys::aeron_driver_context_set_dir_delete_on_start(dctx, true),
                "delete on start",
            )?;
            check(
                sys::aeron_driver_context_set_dir_delete_on_shutdown(dctx, true),
                "delete on shutdown",
            )?;
            check(
                sys::aeron_driver_context_set_threading_mode(
                    dctx,
                    sys::aeron_threading_mode_t::AERON_THREADING_MODE_SHARED,
                ),
                "threading mode",
            )?;
            let mut driver = ptr::null_mut();
            check(sys::aeron_driver_init(&mut driver, dctx), "driver init")?;
            check(sys::aeron_driver_start(driver, false), "driver start")?;

            let result = (|| {
                let mut ctx = ptr::null_mut();
                check(sys::aeron_context_init(&mut ctx), "client context init")?;
                check(sys::aeron_context_set_dir(ctx, dir.as_ptr()), "client dir")?;
                let mut client = ptr::null_mut();
                check(sys::aeron_init(&mut client, ctx), "client init")?;
                check(sys::aeron_start(client), "client start")?;
                // Closing the client also releases any publication or subscription an error left open.
                let received = exchange(client, channel.as_ptr(), message, deadline);
                let closed = check(sys::aeron_close(client), "client close")
                    .and(check(sys::aeron_context_close(ctx), "client context close"));
                received.and_then(|r| closed.map(|()| r))
            })();

            let closed = check(sys::aeron_driver_close(driver), "driver close")
                .and(check(sys::aeron_driver_context_close(dctx), "driver context close"));
            result.and_then(|r| closed.map(|()| r))
        }
    }

    /// # Safety
    ///
    /// `client` is a started client and `channel` a NUL-terminated URI.
    unsafe fn exchange(
        client: *mut sys::aeron_t,
        channel: *const std::os::raw::c_char,
        message: &[u8],
        deadline: Instant,
    ) -> Result<Vec<u8>, String> {
        // SAFETY: the caller's contract; the publication and subscription are closed before return.
        unsafe {
            let mut sub_async = ptr::null_mut();
            let add_sub = sys::aeron_async_add_subscription(
                &mut sub_async,
                client,
                channel,
                1001,
                None,
                ptr::null_mut(),
                None,
                ptr::null_mut(),
            );
            check(add_sub, "add subscription")?;
            let mut pub_async = ptr::null_mut();
            check(
                sys::aeron_async_add_publication(&mut pub_async, client, channel, 1001),
                "add publication",
            )?;

            let mut sub: *mut sys::aeron_subscription_t = ptr::null_mut();
            let mut publication: *mut sys::aeron_publication_t = ptr::null_mut();
            while sub.is_null() || publication.is_null() {
                if sub.is_null() {
                    check(
                        sys::aeron_async_add_subscription_poll(&mut sub, sub_async),
                        "poll subscription",
                    )?;
                }
                if publication.is_null() {
                    check(
                        sys::aeron_async_add_publication_poll(&mut publication, pub_async),
                        "poll publication",
                    )?;
                }
                wait(deadline, "adding the publication and subscription")?;
            }
            while !sys::aeron_publication_is_connected(publication) {
                wait(deadline, "connection")?;
            }
            while sys::aeron_publication_offer(publication, message.as_ptr(), message.len(), None, ptr::null_mut()) < 0
            {
                wait(deadline, "offer")?;
            }
            let mut received = Vec::new();
            while received.is_empty() {
                let polled =
                    sys::aeron_subscription_poll(sub, Some(on_fragment), ptr::addr_of_mut!(received).cast(), 10);
                check(polled, "subscription poll")?;
                wait(deadline, "poll")?;
            }
            check(
                sys::aeron_publication_close(publication, None, ptr::null_mut()),
                "publication close",
            )?;
            check(
                sys::aeron_subscription_close(sub, None, ptr::null_mut()),
                "subscription close",
            )?;
            Ok(received)
        }
    }
}
