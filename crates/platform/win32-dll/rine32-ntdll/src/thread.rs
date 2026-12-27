//! ntdll thread-information rows: the `Nt*InformationThread` pair, the
//! error-mode reader, and the vectored handler pair (issue #111).

use rine_common_ntdll::thread as common_thread;
use rine_types::handles::HANDLE;

/// Set information about a thread.
///
/// # Arguments
/// * `thread_handle`: Handle of the thread to set, or the
///   `GetCurrentThread` pseudo-handle.
/// * `thread_information_class`: Information class to set.
/// * `thread_information`: Buffer holding the information to land.
/// * `thread_information_length`: Size of the buffer in bytes.
///
/// # Safety
/// All pointer arguments must be valid when non-null.
///
/// # Returns
/// `STATUS_SUCCESS` on success — see
/// [`common_thread::nt_set_information_thread`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtSetInformationThread(
    thread_handle: HANDLE,
    thread_information_class: u32,
    thread_information: *mut u8,
    thread_information_length: u32,
) -> u32 {
    common_thread::nt_set_information_thread(
        thread_handle,
        thread_information_class,
        thread_information,
        thread_information_length,
    )
}

/// Query information about a thread.
///
/// # Arguments
/// * `thread_handle`: Handle of the thread to query.
/// * `thread_information_class`: Information class to read.
/// * `thread_information`: Buffer to land the class into.
/// * `thread_information_length`: Size of the buffer in bytes.
/// * `return_length`: Optional pointer to answer the written length.
///
/// # Safety
/// All pointer arguments must be valid when non-null.
///
/// # Returns
/// `STATUS_SUCCESS` on success — see
/// [`common_thread::nt_query_information_thread`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQueryInformationThread(
    thread_handle: HANDLE,
    thread_information_class: u32,
    thread_information: *mut u8,
    thread_information_length: u32,
    return_length: *mut u32,
) -> u32 {
    common_thread::nt_query_information_thread(
        thread_handle,
        thread_information_class,
        thread_information,
        thread_information_length,
        return_length,
    )
}

/// Read the thread's error mode.
///
/// # Returns
/// The thread error mode — see
/// [`common_thread::rtl_get_thread_error_mode`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlGetThreadErrorMode() -> u32 {
    common_thread::rtl_get_thread_error_mode()
}

/// Register a vectored exception handler.
///
/// # Arguments
/// * `first`: Nonzero to register the handler first.
/// * `handler`: The handler routine to register.
///
/// # Safety
/// `handler` names a routine the caller keeps alive.
///
/// # Returns
/// A registered-handler handle — see
/// [`common_thread::rtl_add_vectored_exception_handler`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlAddVectoredExceptionHandler(
    first: u32,
    handler: *mut u8,
) -> HANDLE {
    common_thread::rtl_add_vectored_exception_handler(first, handler)
}

/// Unregister a vectored exception handler.
///
/// # Arguments
/// * `handle`: A registered-handler handle from
///   `RtlAddVectoredExceptionHandler`.
///
/// # Safety
/// `handle` must name a handle `RtlAddVectoredExceptionHandler` answered.
///
/// # Returns
/// The number of handlers removed — see
/// [`common_thread::rtl_remove_vectored_exception_handler`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlRemoveVectoredExceptionHandler(handle: HANDLE) -> u32 {
    common_thread::rtl_remove_vectored_exception_handler(handle)
}
