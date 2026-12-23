// Aeron's C code reads and writes paths in the active code page of the computer. Rust's text is
// UTF-8. The functions here have the names of the C functions that take or return a path, and convert
// it on the way. They stand in the crate's root, where they hide the raw functions that the wrappers
// would otherwise call. A path with ASCII characters only passes through unchanged.
//
// Text that C writes into a caller's byte buffer, such as `Aeron::default_path`, stays in the code page.

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetACP() -> u32;
    fn MultiByteToWideChar(page: u32, flags: u32, from: *const u8, len: i32, to: *mut u16, room: i32) -> i32;
    fn WideCharToMultiByte(
        page: u32,
        flags: u32,
        from: *const u16,
        len: i32,
        to: *mut u8,
        room: i32,
        default: *const u8,
        used_default: *mut i32,
    ) -> i32;
}

// In the C runtime, which Aeron's C code and Rust's standard library share.
unsafe extern "C" {
    #[allow(dead_code)] // it belongs to a feature that may be off
    fn _errno() -> *mut i32;
}

/// Replaces the active code page in a test, unless it is 0.
#[cfg(test)]
static TEST_PAGE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn code_page() -> u32 {
    #[cfg(test)]
    if let page @ 1.. = TEST_PAGE.load(std::sync::atomic::Ordering::Relaxed) {
        return page;
    }
    // SAFETY: it takes no arguments.
    unsafe { GetACP() }
}

/// `text` as UTF-8, from the active code page.
fn from_code_page(text: &[u8]) -> String {
    decode(code_page(), text)
}

fn decode(page: u32, text: &[u8]) -> String {
    let mut wide = vec![0_u16; text.len()];
    let length = text.len() as i32;
    // SAFETY: both buffers have the lengths given, and a character never needs more units than bytes.
    let written = unsafe { MultiByteToWideChar(page, 0, text.as_ptr(), length, wide.as_mut_ptr(), length) };
    String::from_utf16_lossy(&wide[..written.max(0) as usize])
}

/// `path`, which is not all ASCII, in the code page `page`. `None` when C could use another directory:
///
/// - The code page has no code for a character, so Windows would put another one there.
/// - The page is one of the Japanese, Chinese and Korean ones. There the second byte of a character
///   can be a backslash, which C reads as one.
fn encode(page: u32, path: &str) -> Option<std::ffi::CString> {
    if matches!(page, 932 | 936 | 949 | 950) {
        return None;
    }
    let wide: Vec<u16> = path.encode_utf16().collect();
    // Every other page uses one byte for a character, and UTF-8 at most three for a unit
    let mut native = vec![0_u8; wide.len() * 3];
    // SAFETY: both buffers have the lengths given.
    let written = unsafe {
        WideCharToMultiByte(
            page,
            0,
            wide.as_ptr(),
            wide.len() as i32,
            native.as_mut_ptr(),
            native.len() as i32,
            std::ptr::null(),
            std::ptr::null_mut(),
        )
    };
    native.truncate(written.max(0) as usize);
    if decode(page, &native) != path {
        return None;
    }
    std::ffi::CString::new(native).ok()
}

#[cfg(test)]
#[test]
fn a_path_is_encoded_without_loss_or_refused() {
    for (page, path, native) in [
        (1252, "Ops équipe", Some(&b"Ops \xe9quipe"[..])),
        (1252, "日本", None),
        // Windows would write `L`
        (1252, "Łukasz", None),
        (65001, "日本", Some("日本".as_bytes())),
        // The second byte of this letter is a backslash
        (932, "表", None),
        (936, "中", None),
        (949, "한", None),
        (950, "中", None),
    ] {
        let encoded = encode(page, path);
        assert_eq!(encoded.as_deref().map(std::ffi::CStr::to_bytes), native, "{path} in {page}");
    }
}

/// C writes the path into the message of an error, in the code page.
#[cfg(test)]
#[test]
#[serial_test::serial(code_page)]
fn an_error_that_names_a_path_reaches_a_callback() {
    let Some(message) = encode(code_page(), "no space in C:\\café") else {
        return; // this computer's code page has no `é`
    };
    // SAFETY: the text is NUL-terminated and outlives the call.
    let text = unsafe { native_text::decoded_text(message.as_ptr(), None) };
    assert_eq!(text, "no space in C:\\café");
}

/// As on a Japanese computer, where C took the directory from `AERON_DIR` or the user's name.
#[cfg(all(test, feature = "media-driver"))]
#[test]
#[serial_test::serial(code_page)]
fn a_driver_and_a_client_refuse_the_same_directory() -> Result<(), AeronCError> {
    let (driver, client) = (AeronDriverContext::new()?, AeronContext::new()?);
    if encode(code_page(), "é").is_none() {
        return Ok(()); // this computer's code page has no `é`
    }
    let dir = std::env::temp_dir().join("aeron-é").to_string_lossy().into_c_string();
    driver.set_dir(&dir)?;
    driver.set_dir_delete_on_shutdown(true)?;
    client.set_dir(&dir)?;
    TEST_PAGE.store(932, std::sync::atomic::Ordering::Relaxed);
    let errors = [
        AeronDriver::new(&driver).map_err(AeronCError::capture_errmsg).err(),
        Aeron::new(&client).map_err(AeronCError::capture_errmsg).err(),
    ];
    TEST_PAGE.store(0, std::sync::atomic::Ordering::Relaxed);
    for error in errors {
        let message = error.as_ref().and_then(AeronCError::message).unwrap_or_default();
        assert!(message.contains("code page 932") && message.contains("AERON_DIR"), "{message}");
    }
    assert!(!driver.get_dir_delete_on_shutdown());
    Ok(())
}

/// `path` in the active code page, or `None` with Aeron's error set when [`encode`] refuses it.
///
/// # Safety
///
/// `path` is NUL-terminated.
unsafe fn to_code_page<'a>(path: *const std::ffi::c_char) -> Option<std::borrow::Cow<'a, std::ffi::CStr>> {
    // SAFETY: the caller's contract.
    let path = unsafe { std::ffi::CStr::from_ptr(path) };
    if path.to_bytes().is_ascii() {
        return Some(std::borrow::Cow::Borrowed(path));
    }
    let page = code_page();
    if let Some(native) = path.to_str().ok().and_then(|text| encode(page, text)) {
        return Some(std::borrow::Cow::Owned(native));
    }
    const EINVAL: i32 = 22;
    set_path_error(EINVAL, format!(
        "cannot use \"{}\" with code page {page} of this computer. Use a path with ASCII characters only. \
         If it is Aeron's default directory, set AERON_DIR to such a path",
        path.to_string_lossy(),
    ));
    None
}

/// Makes this C error number, whose text Aeron adds, and `reason` this thread's Aeron error, as a C
/// function that fails does.
fn set_path_error(errno: i32, reason: String) {
    let reason = std::ffi::CString::new(reason).unwrap_or_default();
    // SAFETY: every string is NUL-terminated, and C copies the text.
    unsafe {
        aeron_err_set(
            errno,
            c"set path".as_ptr(),
            c"ergo-aeron".as_ptr(),
            0,
            c"%s".as_ptr(),
            reason.as_ptr(),
        )
    };
}

/// Each C function that takes a path, as `name [arguments before it] [arguments after it] -> result`,
/// with the result that stands for a refused path.
macro_rules! convert_path_argument {
    ($($name:ident [$($before:ident: $before_type:ty),*] [$($after:ident: $after_type:ty),*] -> $result:ty = $refused:expr;)*) => {$(
        /// # Safety
        ///
        /// As the C function's.
        #[allow(dead_code)] // some belong to a feature that may be off
        unsafe fn $name(
            $($before: $before_type,)*
            path: *const std::ffi::c_char
            $(, $after: $after_type)*
        ) -> $result {
            // SAFETY: the caller's contract.
            unsafe {
                match to_code_page(path) {
                    Some(path) => bindings::$name($($before,)* path.as_ptr() $(, $after)*),
                    None => $refused,
                }
            }
        }
    )*};
}

convert_path_argument! {
    aeron_context_set_dir [context: *mut aeron_context_t] [] -> i32 = -1;
    // The context keeps the directory it had. Closing it must not delete that one.
    aeron_driver_context_set_dir [context: *mut aeron_driver_context_t] [] -> i32 = {
        bindings::aeron_driver_context_set_dir_delete_on_start(context, false);
        bindings::aeron_driver_context_set_dir_delete_on_shutdown(context, false);
        -1
    };
    aeron_archive_context_set_aeron_directory_name [context: *mut aeron_archive_context_t] [] -> i32 = -1;
    aeron_archive_persistent_subscription_context_set_aeron_directory_name
        [context: *mut aeron_archive_persistent_subscription_context_t] [] -> i32 = -1;
    aeron_cnc_init [cnc: *mut *mut aeron_cnc_t] [timeout_ms: i64] -> i32 = -1;
    aeron_cnc_map_existing_file_and_load_metadata
        [] [file: *mut aeron_mapped_file_t, metadata: *mut *mut aeron_cnc_metadata_t]
        -> aeron_cnc_load_result_t = aeron_cnc_load_result_t::AERON_CNC_LOAD_FAILED;
    aeron_cnc_map_readonly_file_and_load_metadata
        [] [file: *mut aeron_mapped_file_t, metadata: *mut *mut aeron_cnc_metadata_t]
        -> aeron_cnc_load_result_t = aeron_cnc_load_result_t::AERON_CNC_LOAD_FAILED;
    aeron_cnc_resolve_filename [] [buffer: *mut std::ffi::c_char, length: usize] -> i32 = -1;
    aeron_loss_reporter_resolve_filename [] [buffer: *mut std::ffi::c_char, length: usize] -> i32 = -1;
    aeron_is_driver_active [] [timeout_ms: i64, log: aeron_log_func_t] -> bool = false;
    aeron_context_request_driver_termination [] [token: *const u8, length: usize] -> i32 = -1;
    aeron_properties_load [] [] -> i32 = -1;
    aeron_properties_file_load [] [] -> i32 = -1;
    aeron_properties_buffer_load [] [] -> i32 = -1;
    aeron_is_directory [] [] -> i32 = 0;
    aeron_delete_directory [] [] -> i32 = -1;
    aeron_mkdir_recursive [] [permission: i32] -> i32 = -1;
    aeron_delete_file [] [] -> i32 = -1;
    aeron_file_exists [] [] -> bool = false;
    aeron_file_length [] [] -> i64 = -1;
    aeron_open_file_append [] [] -> *mut std::ffi::c_void = std::ptr::null_mut();
    aeron_usable_fs_space [] [] -> u64 = 0;
    aeron_map_existing_file [file: *mut aeron_mapped_file_t] [] -> i32 = -1;
    aeron_map_readonly_file [file: *mut aeron_mapped_file_t] [] -> i32 = -1;
    aeron_raw_log_map_existing [log: *mut aeron_mapped_raw_log_t] [pre_touch: bool] -> i32 = -1;
    aeron_raw_log_free [log: *mut aeron_mapped_raw_log_t] [] -> bool = false;
}

/// Whether `dir`, a directory that C holds, is one that [`to_code_page`] takes. Sets Aeron's error if
/// not. C reads `AERON_DIR` and makes the default directory by itself, so a driver and a client ask
/// here before they start.
///
/// # Safety
///
/// `dir` is NUL-terminated.
unsafe fn can_use_dir(dir: *const std::ffi::c_char) -> bool {
    // SAFETY: the caller's contract, and a `CString` is NUL-terminated.
    unsafe {
        let text = from_code_page(std::ffi::CStr::from_ptr(dir).to_bytes());
        to_code_page(std::ffi::CString::new(text).unwrap_or_default().as_ptr()).is_some()
    }
}

/// # Safety
///
/// As the C function's.
unsafe fn aeron_init(client: *mut *mut aeron_t, context: *mut aeron_context_t) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        if !can_use_dir(bindings::aeron_context_get_dir(context)) {
            return -1;
        }
        bindings::aeron_init(client, context)
    }
}

/// # Safety
///
/// As the C function's.
#[allow(dead_code)] // it belongs to a feature that may be off
unsafe fn aeron_driver_init(driver: *mut *mut aeron_driver_t, context: *mut aeron_driver_context_t) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        if !can_use_dir(bindings::aeron_driver_context_get_dir(context)) {
            // Closing the context must not delete what C finds under that name
            bindings::aeron_driver_context_set_dir_delete_on_shutdown(context, false);
            return -1;
        }
        bindings::aeron_driver_init(driver, context)
    }
}

/// The absolute form of `path`, as UTF-8 in `resolved`. Null, with Aeron's error set, if there is
/// none or it is too long.
///
/// # Safety
///
/// As the C function's, and `resolved` has room for `length` bytes.
#[allow(dead_code)] // it belongs to a feature that may be off
unsafe fn aeron_realpath(
    path: *const std::ffi::c_char,
    resolved: *mut std::ffi::c_char,
    length: usize,
) -> *const std::ffi::c_char {
    // SAFETY: the caller's contract, and C returns null or NUL-terminated text.
    unsafe {
        let Some(path) = to_code_page(path) else {
            return std::ptr::null();
        };
        let native = bindings::aeron_realpath(path.as_ptr(), resolved, length);
        // C's `_fullpath` says why it failed here only, not in `GetLastError`, and a later call can
        // change it
        let errno = *_errno();
        let refuse = |errno| {
            let path = from_code_page(path.to_bytes());
            set_path_error(errno, format!("cannot make an absolute path of \"{path}\""));
            std::ptr::null()
        };
        if native.is_null() {
            return refuse(errno);
        }
        if std::ffi::CStr::from_ptr(native).to_bytes().is_ascii() {
            return native;
        }
        let text = std::ffi::CString::new(from_code_page(std::ffi::CStr::from_ptr(native).to_bytes())).unwrap_or_default();
        let bytes = text.as_bytes_with_nul();
        if bytes.len() > length {
            const ERANGE: i32 = 34;
            return refuse(ERANGE);
        }
        resolved.copy_from_nonoverlapping(bytes.as_ptr().cast(), bytes.len());
        resolved
    }
}

/// A path from C as UTF-8. The text lives as long as the process, because a getter lends it and C
/// holds only its own form. Each different path is kept once, and a process has few driver directories.
///
/// # Safety
///
/// `path` is null or NUL-terminated.
unsafe fn lend_path(path: *const std::ffi::c_char) -> *const std::ffi::c_char {
    static PATHS: std::sync::Mutex<std::collections::BTreeSet<std::ffi::CString>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    if path.is_null() {
        return path;
    }
    // SAFETY: the caller's contract.
    let native = unsafe { std::ffi::CStr::from_ptr(path) }.to_bytes();
    if native.is_ascii() {
        return path;
    }
    let text = std::ffi::CString::new(from_code_page(native)).unwrap_or_default();
    let mut paths = PATHS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(kept) = paths.get(&text) {
        return kept.as_ptr();
    }
    // The set can move the `CString`, but not the text that it points to
    let lent = text.as_ptr();
    paths.insert(text);
    lent
}

/// Each C function that lends a path.
macro_rules! convert_path_result {
    ($($name:ident($($argument:ident: $argument_type:ty),*);)*) => {$(
        /// # Safety
        ///
        /// As the C function's.
        #[allow(dead_code)] // some belong to a feature that may be off
        unsafe fn $name($($argument: $argument_type),*) -> *const std::ffi::c_char {
            // SAFETY: the caller's contract.
            unsafe { lend_path(bindings::$name($($argument),*)) }
        }
    )*};
}

convert_path_result! {
    aeron_context_get_dir(context: *mut aeron_context_t);
    aeron_driver_context_get_dir(context: *mut aeron_driver_context_t);
    aeron_archive_context_get_aeron_directory_name(context: *mut aeron_archive_context_t);
    aeron_cnc_filename(cnc: *mut aeron_cnc_t);
    aeron_tmpdir(path: *mut std::ffi::c_char, length: usize);
}

/// A new directory in the user's temporary one. The caller frees the text with `aeron_free`.
///
/// # Safety
///
/// As the C function's.
#[allow(dead_code)] // it belongs to a feature that may be off
unsafe fn aeron_temp_dir(template: *const std::ffi::c_char) -> *const std::ffi::c_char {
    // SAFETY: the caller's contract, and C returns null or text that it allocated with `aeron_alloc`.
    unsafe {
        let Some(template) = to_code_page(template) else {
            return std::ptr::null();
        };
        let native = bindings::aeron_temp_dir(template.as_ptr());
        if native.is_null() || std::ffi::CStr::from_ptr(native).to_bytes().is_ascii() {
            return native;
        }
        let text = std::ffi::CString::new(from_code_page(std::ffi::CStr::from_ptr(native).to_bytes())).unwrap_or_default();
        let bytes = text.as_bytes_with_nul();
        let mut copy = std::ptr::null_mut();
        if aeron_alloc(&mut copy, bytes.len()) >= 0 {
            copy.copy_from_nonoverlapping(bytes.as_ptr().cast(), bytes.len());
        }
        aeron_free(native.cast_mut().cast());
        copy.cast()
    }
}