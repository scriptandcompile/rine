//! msvcrt stdlib functions: exit, _cexit, atoi.

use core::ffi::{c_char, c_int};

/// Terminate the process with the given exit code.
///
/// # Arguments
/// * `code` - The exit code to terminate the process with.
///
/// # Safety
/// Does not return.
pub unsafe fn exit(code: i32) {
    tracing::trace!(code, "msvcrt::exit");
    unsafe { crate::crt_support::run_onexit_handlers() };
    rine_types::dev_notify!(on_process_exiting(code));
    std::process::exit(code);
}

/// Convert a prefix of a string to an `int`, as C's `atoi` does.
///
/// # Arguments
/// * `nptr` - The string whose leading digits convert.
///
/// # Safety
/// `nptr` must point to a valid null-terminated string.
///
/// # Returns
/// The converted value, `0` when the string names no leading digits.
/// Overflow answers the host `atoi`'s undefined wrap, since the C standard
/// leaves an overflowing `atoi` unqualified.
pub unsafe fn atoi(nptr: *const c_char) -> c_int {
    unsafe { libc::atoi(nptr) }
}

/// Perform CRT cleanup without terminating the process.
///
/// # Safety
/// Calls into platform APIs and flushes C stdio buffers, but does not take any pointer arguments.
///
/// # Notes
/// A full implementation would also run atexit handlers and C++ destructors registered with the CRT.
/// Currently, this function only flushes C stdio buffers.
pub unsafe fn _cexit() {
    tracing::trace!("msvcrt::_cexit");
    unsafe { crate::crt_support::run_onexit_handlers() };
    // Flush all open C stdio streams.
    unsafe { libc::fflush(core::ptr::null_mut()) };
}
