use rine_common_kernel32::date_time as common;
use rine_types::date_time::{LPFILETIME, LPLARGE_INTEGER, LPSYSTEMTIME, SYSTEMTIME};
use rine_types::errors::BOOL;
use rine_types::locale::LCID;
use rine_types::strings::{LPCSTR, LPSTR};

/// Retrieves the current local date and time
///
/// # Arguments
/// * `lp_system_time` - A pointer to a SYSTEMTIME structure to receive the current local date and time.
///
/// # Safety
/// This function is unsafe because it dereferences a raw pointer.
/// The caller must ensure that the pointer is valid and points to a properly initialized SYSTEMTIME structure.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetLocalTime(lp_system_time: LPSYSTEMTIME) {
    unsafe {
        common::get_local_time(lp_system_time);
    }
}

/// Retrieves the current system date and time in UTC
///
/// # Arguments
/// * `lp_system_time` - A pointer to a SYSTEMTIME structure to receive the current UTC date and time.
///
/// # Safety
/// This function is unsafe because it dereferences a raw pointer.
/// The caller must ensure that the pointer is valid and points to a properly initialized SYSTEMTIME structure.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSystemTime(lp_system_time: LPSYSTEMTIME) {
    unsafe {
        common::get_system_time(lp_system_time);
    }
}

/// Retrieves the current system date and time as a FILETIME
///
/// # Arguments
/// * `lp_file_time` - A pointer to a FILETIME structure to receive the current date and time.
///
/// # Safety
/// This function is unsafe because it dereferences a raw pointer.
/// The caller must ensure that the pointer is valid and points to a properly initialized FILETIME structure.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSystemTimeAsFileTime(lp_file_time: LPFILETIME) {
    unsafe {
        common::get_system_time_as_file_time(lp_file_time);
    }
}

/// Retrieves the number of milliseconds that have elapsed since the system started
///
/// # Returns
/// The elapsed milliseconds, truncated to 32 bits the way Win32's
/// `GetTickCount` wraps.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTickCount() -> u32 {
    common::get_tick_count()
}

/// Retrieves the number of milliseconds that have elapsed since the system started
///
/// # Returns
/// The elapsed milliseconds as a 64-bit value.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTickCount64() -> u64 {
    common::get_tick_count_64()
}

/// Retrieves the current value of the performance counter
///
/// # Arguments
/// * `lp_performance_count` - A pointer to a LARGE_INTEGER that receives the current counter value.
///
/// # Safety
/// This function is unsafe because it dereferences a raw pointer.
/// The caller must ensure that the pointer is valid and points to a properly initialized LARGE_INTEGER.
///
/// # Returns
/// `BOOL::TRUE` unless the pointer was null.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryPerformanceCounter(
    lp_performance_count: LPLARGE_INTEGER,
) -> BOOL {
    unsafe { common::query_performance_counter(lp_performance_count) }
}

/// Formats a time as a string based on the specified locale and format string
///
/// # Arguments
/// * `locale` - The locale identifier (LCID) for the desired locale.
/// * `dw_flags` - Formatting options.
/// * `lp_time` - A pointer to a SYSTEMTIME structure containing the time to format.
/// * `lp_format` - A pointer to a null-terminated string that specifies the format of the output string.
/// * `lp_time_str` - A pointer to a buffer that receives the formatted time string.
/// * `cch_time` - The size of the buffer pointed to by `lp_time_str`.
///
/// # Safety
/// This function is unsafe because it dereferences raw pointers.
/// The caller must ensure that the pointers are valid and point to properly initialized structures and buffers.
///
/// # Returns
/// The function returns the number of characters written to the buffer, not including the null terminator, or 0 if the function fails.
///
/// # Notes
/// This is a stub implementation and does not perform actual formatting.
/// It always returns 0.
/// In a complete implementation, this function would format the time according to the specified locale and format string,
/// and write the result to the provided buffer. Further, it would also set the last error code on `GetLastError` appropriately in case of failure.
#[rine_dlls::stubbed]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTimeFormatA(
    _locale: LCID,
    _dw_flags: u32,
    _lp_time: *const SYSTEMTIME,
    _lp_format: LPCSTR,
    _lp_time_str: LPSTR,
    _cch_time: u32,
) -> u32 {
    unsafe {
        common::get_time_format(
            _locale,
            _dw_flags,
            _lp_time,
            _lp_format,
            _lp_time_str,
            _cch_time,
        )
    }
}

/// Formats a date as a string based on the specified locale and format string.
///
/// # Arguments
/// * `locale` - The locale identifier (LCID) for the desired locale.
/// * `dw_flags` - Formatting options.
/// * `lp_date` - A pointer to a SYSTEMTIME structure containing the date to format.
/// * `lp_format` - A pointer to a null-terminated string that specifies the format of the output string.
/// * `lp_date_str` - A pointer to a buffer that receives the formatted date string.
/// * `cch_date` - The size of the buffer pointed to by `lp_date_str`.
///
/// # Safety
/// This function is unsafe because it dereferences raw pointers.
/// The caller must ensure that the pointers are valid and point to properly initialized structures and buffers.
///
/// # Returns
/// The number of characters copied into the buffer, including the
/// terminating null character, or 0 when the call fails with the last
/// error naming `ERROR_INSUFFICIENT_BUFFER` for a buffer too small,
/// `ERROR_INVALID_FLAGS` for a format beside a pattern flag, and
/// `ERROR_INVALID_PARAMETER` for an argument the call cannot answer.
///
/// # Notes
/// Missing implementation features:
/// - Month and day names ride the invariant English locale: the `locale`
///   argument picks no other locale's names or patterns.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetDateFormatA(
    _locale: LCID,
    _dw_flags: u32,
    _lp_date: *const SYSTEMTIME,
    _lp_format: LPCSTR,
    _lp_date_str: LPSTR,
    _cch_date: u32,
) -> u32 {
    unsafe {
        common::get_date_format_a(
            _locale,
            _dw_flags,
            _lp_date,
            _lp_format,
            _lp_date_str,
            _cch_date,
        )
    }
}
