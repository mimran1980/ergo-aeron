use std::ffi::{CString, NulError, OsString};
use std::os::raw::{c_char, c_int};

/// Runs Aeron's own driver program (`aeronmd.c`) on the calling thread and returns its exit status.
///
/// `args` is a full command line, program name first, as `std::env::args_os()` yields it.
/// The program takes `-v` (print the version and exit), `-Dname=value` (set a property) and
/// any number of properties files or `http://` URLs, then runs the driver until SIGINT or
/// SIGTERM (status: the signal number) or a client's termination request (status 0). A start-up
/// failure returns 1.
///
/// It is the C program, not a model of it: a bad option or `-v` ends the process with `exit`,
/// and it installs process-wide SIGINT and SIGTERM handlers. Call it once per process, from a
/// binary that does nothing else, as the `aeronmd` binary of `ergo-aeron-driver` does.
///
/// # Errors
///
/// An argument contains a NUL byte, which a command line cannot.
pub fn run_aeronmd(args: impl IntoIterator<Item = OsString>) -> Result<i32, NulError> {
    let args = args
        .into_iter()
        .map(|arg| CString::new(arg.into_encoded_bytes()))
        .collect::<Result<Vec<_>, _>>()?;
    #[cfg(windows)]
    let args = {
        // SAFETY: a `CString` is NUL-terminated.
        let converted = args.iter().map(|arg| unsafe { crate::to_code_page(arg.as_ptr()) });
        let Some(converted) = converted.map(|arg| Some(arg?.into_owned())).collect::<Option<Vec<_>>>() else {
            eprintln!("ERROR: {}", crate::Aeron::errmsg_owned());
            return Ok(1);
        };
        if !can_use_driver_dir(&converted) {
            eprintln!("ERROR: {}", crate::Aeron::errmsg_owned());
            return Ok(1);
        }
        converted
    };
    let mut argv: Vec<*mut c_char> = args.iter().map(|arg| arg.as_ptr().cast_mut()).collect();
    argv.push(std::ptr::null_mut());
    // SAFETY: `argv` holds `args.len()` pointers to NUL-terminated strings that outlive the call,
    // then a null pointer, as C's `main` expects. The program reorders the pointers and reads the
    // strings, never writes them.
    Ok(unsafe { ergo_aeron_sys::aeronmd_main(args.len() as c_int, argv.as_mut_ptr()) })
}

/// Whether the wrappers can use the directory that the C program will choose. It starts its driver
/// by itself, so this applies the properties first, as it does: each `-D`, then the files. It
/// applies them again, and reports what is wrong with one.
#[cfg(windows)]
fn can_use_driver_dir(args: &[CString]) -> bool {
    use crate::bindings;
    let mut files = Vec::new();
    let mut words = args.iter().skip(1);
    while let Some(word) = words.next() {
        let property = match word.to_bytes() {
            b"-v" => return true, // prints the version and starts no driver
            b"-D" => words.next().map(|next| next.to_bytes()),
            [b'-', b'D', property @ ..] => Some(property),
            [b'-', ..] => None,
            _ => {
                files.push(word);
                None
            }
        };
        if let Some(line) = property.and_then(|property| CString::new([property, b"\n"].concat()).ok()) {
            // SAFETY: the text is NUL-terminated, and C changes only the environment.
            unsafe { bindings::aeron_properties_buffer_load(line.as_ptr()) };
        }
    }
    for file in files {
        // SAFETY: as above.
        unsafe { bindings::aeron_properties_load(file.as_ptr()) };
    }
    let Ok(context) = crate::AeronContext::new() else {
        return true; // another setting is wrong, and the program reports it
    };
    // SAFETY: the context is open, and C lends its NUL-terminated directory.
    unsafe { crate::can_use_dir(bindings::aeron_context_get_dir(context.get_inner())) }
}
