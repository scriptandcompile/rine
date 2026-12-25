//! msvcrt stdlib functions: exit, _cexit, the random pair.

use rine_common_msvcrt as common;

/// Terminate the process with the given exit code.
///
/// # Arguments
/// * `code` - The exit code to terminate the process with.
///
/// # Safety
/// Does not return.
#[rine_dlls::implemented]
pub unsafe extern "win64" fn exit(code: core::ffi::c_int) {
    unsafe { common::exit(code) };
}

/// Perform CRT cleanup without terminating the process.
///
/// # Safety
/// Calls into platform APIs and flushes C stdio buffers, but does not take any pointer arguments.
///
/// # Notes
/// A full implementation would also run atexit handlers and C++ destructors registered with the CRT.
/// Currently, this function only flushes C stdio buffers.
#[rine_dlls::implemented]
pub unsafe extern "win64" fn _cexit() {
    unsafe { common::_cexit() };
}

/// Returns a pseudorandom number in the range 0 through `RAND_MAX`
///
/// # Returns
/// The next value of the run's seeded random stream, which the run's
/// `[determinism]` seed starts when the config spelled one (issue #55).
///
/// # Safety
/// Calls into the run's locked seeded random stream and takes no
/// pointer arguments.
#[rine_dlls::implemented]
pub unsafe extern "win64" fn rand() -> core::ffi::c_int {
    unsafe { common::rand() }
}

/// Restarts the run's seeded random stream from the guest's own seed
///
/// # Arguments
/// * `seed` - The seed the guest restarts the stream from.
///
/// # Safety
/// Calls into the run's locked seeded random stream and takes no
/// pointer arguments.
#[rine_dlls::implemented]
pub unsafe extern "win64" fn srand(seed: u32) {
    unsafe { common::srand(seed) };
}

/// Convert a string's leading digits to an `int`.
///
/// # Arguments
/// * `nptr` - The string whose leading digits convert.
///
/// # Safety
/// `nptr` must point to a valid null-terminated string.
///
/// # Returns
/// The converted value, or `0` when the string names no leading digits.
#[rine_dlls::implemented]
pub unsafe extern "win64" fn atoi(nptr: *const core::ffi::c_char) -> core::ffi::c_int {
    unsafe { common::atoi(nptr) }
}
