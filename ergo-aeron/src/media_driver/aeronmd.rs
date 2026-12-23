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
    let mut argv: Vec<*mut c_char> = args.iter().map(|arg| arg.as_ptr().cast_mut()).collect();
    argv.push(std::ptr::null_mut());
    // SAFETY: `argv` holds `args.len()` pointers to NUL-terminated strings that outlive the call,
    // then a null pointer, as C's `main` expects. The program reorders the pointers and reads the
    // strings, never writes them.
    Ok(unsafe { ergo_aeron_sys::aeronmd_main(args.len() as c_int, argv.as_mut_ptr()) })
}
