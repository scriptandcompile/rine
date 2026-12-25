use rine_types::errors::BOOL;
use rine_types::handles::{HANDLE, fd_to_handle, handle_to_fd, std_handle_to_fd};

/// Get a standard handle (stdin, stdout, stderr) as a raw handle value.
///
/// # Arguments
/// * `nstd_handle`: STD_INPUT_HANDLE (−10), STD_OUTPUT_HANDLE (−11), STD_ERROR_HANDLE (−12).
///
/// # Safety
/// No pointer arguments; always safe at the ABI level.
///
/// # Returns
/// On success, returns a raw handle value corresponding to the requested standard handle.
/// If the specified standard handle is not available, the function returns `HANDLE::INVALID`.
#[unsafe(no_mangle)]
pub unsafe fn get_std_handle(nstd_handle: u32) -> HANDLE {
    match std_handle_to_fd(nstd_handle) {
        Some(fd) => fd_to_handle(fd),
        None => {
            tracing::warn!(nstd_handle, "GetStdHandle: unknown handle constant");
            HANDLE::INVALID
        }
    }
}

/// Write a string to a console handle.
///
/// # Arguments
/// * `handle`: A handle to the console output device. This should be a valid file descriptor corresponding to a console handle in this runtime.
/// * `text`: The string to be written to the console.
/// * `chars_written`: An optional pointer to a `u32` variable that receives the number of bytes actually written.
///   If this parameter is null, the function does not return this information.
///
/// # Safety
/// `handle` must be a valid file descriptor corresponding to a console handle in this runtime,
/// `chars_written` may be null; if non-null it must be a writable `*mut u32`.
#[unsafe(no_mangle)]
pub unsafe fn write_console(handle: HANDLE, text: &str, chars_written: *mut u32) -> BOOL {
    let Some(fd) = handle_to_fd(handle) else {
        return BOOL::FALSE;
    };

    unsafe {
        let utf = text.as_bytes();

        let written = libc::write(fd, utf.as_ptr().cast(), utf.len());

        if written < 0 {
            return BOOL::FALSE;
        }

        if !chars_written.is_null() {
            *chars_written = written as u32;
        }

        BOOL::TRUE
    }
}

/// Read a console handle's input or output mode flags.
///
/// # Arguments
/// * `handle`: A handle to the console screen buffer.
/// * `mode`: Receives the console's mode flags when the call succeeds.
///
/// # Safety
/// `mode` must be a writable `DWORD` slot; `handle` must name a console of
/// the run.
///
/// # Returns
/// `BOOL::FALSE` with `ERROR_INVALID_HANDLE`, because the run answers no
/// console screen buffer whose mode the call could read.
///
/// # Notes
/// Missing implementation features:
/// - No console screen buffer exists to hold mode flags: the run's stdio
///   rides the host's file descriptors, and a guest that asks what mode a
///   console is in asks about a device the run does not model.
pub fn get_console_mode(handle: HANDLE, mode: Option<&mut u32>) -> BOOL {
    let _ = (handle, mode);
    crate::process::set_last_error(rine_types::errors::ERROR_INVALID_HANDLE);
    BOOL::FALSE
}

/// Set a console handle's input or output mode flags.
///
/// # Arguments
/// * `handle`: A handle to the console screen buffer.
/// * `_mode`: The mode flags to set.
///
/// # Safety
/// `handle` must name a console of the run.
///
/// # Returns
/// `BOOL::FALSE` with `ERROR_INVALID_HANDLE`, for the same reason
/// [`get_console_mode`] answers it.
///
/// # Notes
/// Missing implementation features:
/// - See [`get_console_mode`]: no console screen buffer holds the flags the
///   call would set.
pub fn set_console_mode(handle: HANDLE, _mode: u32) -> BOOL {
    let _ = handle;
    crate::process::set_last_error(rine_types::errors::ERROR_INVALID_HANDLE);
    BOOL::FALSE
}
