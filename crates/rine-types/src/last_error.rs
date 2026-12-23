//! The last-error value shared by every DLL image of one rine run.
//!
//! Win32's `GetLastError`/`SetLastError` pair reads and writes the calling
//! thread's last-error value. Each reimplemented DLL runs in its own dlopen
//! image, so a private thread-local per image would hide a failure from the
//! guest: `TextOut` failing in the gdi32 image would set an error no one
//! reading through the kernel32 image could see. The host binary owns the
//! thread-local storage and exports the accessors `rine_last_error_set` and
//! `rine_last_error_get`; every image — host, kernel32, user32, gdi32 —
//! resolves them through the global symbol scope and shares one value per
//! thread. Without the host accessors (unit tests, statically linked tools)
//! the image falls back to its own storage.

use std::cell::Cell;
use std::sync::OnceLock;

use crate::errors::ERROR_SUCCESS;

thread_local! {
    // Owner: this thread's Win32 last-error value, in this image's storage.
    // Disposition: thread-local — `GetLastError` names the calling thread by
    // Win32 contract, and R10 does not move it.
    static LOCAL_LAST_ERROR: Cell<u32> = const { Cell::new(ERROR_SUCCESS) };
}

/// The last-error value of the calling thread, in this image's storage.
///
/// The host binary's `rine_last_error_set` export writes the shared value
/// through this function, so it names the one storage the host owns.
pub fn set_thread_last_error(error_code: u32) {
    LOCAL_LAST_ERROR.with(|code| code.set(error_code));
}

/// The last-error value of the calling thread, from this image's storage.
///
/// See [`set_thread_last_error`].
pub fn get_thread_last_error() -> u32 {
    LOCAL_LAST_ERROR.with(Cell::get)
}

/// The host binary's accessors, once resolved through the global symbol
/// scope. A host without the exports (or a non-Unix build) leaves every
/// image on its own storage.
// Owner: the host binary, whose exports these accessors are. Stays
// process-wide: one host binary owns the shared per-thread last-error
// storage per process — already threaded, two function addresses, no
// handle space.
static HOST_ACCESSORS: OnceLock<Option<HostAccessors>> = OnceLock::new();

struct HostAccessors {
    set: extern "C" fn(u32),
    get: extern "C" fn() -> u32,
}

fn host_accessors() -> Option<&'static HostAccessors> {
    HOST_ACCESSORS.get_or_init(locate_host_accessors).as_ref()
}

/// Looks up the host binary's `rine_last_error_set`/`_get` pair (issue #5);
/// neither accessor is optional, so a missing half means a host too old for
/// this contract and the fallback answer.
///
/// # Safety
///
/// Sound only when the host binary exports `rine_last_error_set` and
/// `rine_last_error_get` as `extern "C"` functions with exactly the
/// signatures [`HostAccessors`] names. The host binaries (rine, rine32)
/// export the pair together, and a host missing one exports neither, so the
/// lookups fail together. Only host binaries link with `--export-dynamic` and
/// reach the global symbol scope `dlsym` searches; plugin images dlopen and
/// never define these symbols themselves.
#[cfg(unix)]
fn locate_host_accessors() -> Option<HostAccessors> {
    let set = std::ffi::CString::new("rine_last_error_set").ok()?;
    // SAFETY: `set` is a valid NUL-terminated C string; a null return is
    // the ordinary "no host accessors in global symbol scope" answer.
    let found_set = unsafe { libc::dlsym(libc::RTLD_DEFAULT, set.as_ptr()) };
    let get = std::ffi::CString::new("rine_last_error_get").ok()?;
    // SAFETY: same as above.
    let found_get = unsafe { libc::dlsym(libc::RTLD_DEFAULT, get.as_ptr()) };
    if found_set.is_null() || found_get.is_null() {
        return None;
    }
    // SAFETY: the host-export contract under # Safety pins both accessors'
    // signatures, mirroring the dynamic-provider descriptor ABI guarantee.
    Some(HostAccessors {
        set: unsafe { std::mem::transmute::<*mut libc::c_void, extern "C" fn(u32)>(found_set) },
        get: unsafe { std::mem::transmute::<*mut libc::c_void, extern "C" fn() -> u32>(found_get) },
    })
}

#[cfg(not(unix))]
fn locate_host_accessors() -> Option<HostAccessors> {
    None
}

/// Sets the calling thread's last-error value, sharing the host binary's
/// storage when the `rine_last_error_set` accessor is reachable.
pub fn set_last_error(error_code: u32) {
    match host_accessors() {
        Some(accessors) => (accessors.set)(error_code),
        None => set_thread_last_error(error_code),
    }
}

/// Reads the calling thread's last-error value, from the storage the failing
/// call wrote.
pub fn get_last_error() -> u32 {
    match host_accessors() {
        Some(accessors) => (accessors.get)(),
        None => get_thread_last_error(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::ERROR_INVALID_HANDLE;

    #[test]
    fn set_last_error_round_trips_through_get_last_error() {
        set_last_error(ERROR_INVALID_HANDLE);
        assert_eq!(get_last_error(), ERROR_INVALID_HANDLE);
        set_last_error(ERROR_SUCCESS);
        assert_eq!(get_last_error(), ERROR_SUCCESS);
    }

    #[test]
    fn last_error_is_per_thread() {
        set_last_error(ERROR_INVALID_HANDLE);
        // A distinct value on another thread must not overwrite this thread's
        // last-error value — the thread-local storage Win32 promises.
        let seen_elsewhere = std::thread::spawn(|| {
            let previous = get_last_error();
            set_last_error(ERROR_SUCCESS);
            previous
        })
        .join()
        .unwrap();

        assert_eq!(
            seen_elsewhere, ERROR_SUCCESS,
            "other thread sees a fresh value"
        );
        assert_eq!(get_last_error(), ERROR_INVALID_HANDLE);
    }
}
