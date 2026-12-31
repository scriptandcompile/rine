use rine_common_user32::string_resource as common;
use rine_types::strings::{LPSTR, LPWSTR};

/// LoadStringA - copy a string resource into the caller's ANSI buffer.
///
/// # Arguments
/// * `hinstance` - Handle to the module instance whose string table owns the
///   resource. A `0` reads the main executable module through the documented
///   Win16-compat read of the executable's own file (issue #96's argv seam
///   publishes its path).
/// * `u_id` - The string resource identifier to look up.
/// * `lp_buffer` - Destination ANSI buffer.
/// * `cch_buffer_max` - Capacity of `lp_buffer` in bytes.
///
/// # Returns
/// The number of characters copied to `lp_buffer`, not including a null
/// terminator, or `0` when `u_id` names no string, when the string is empty,
/// when `lp_buffer` is null, or when `cch_buffer_max` is not positive.
///
/// # Safety
/// * If `lp_buffer` is non-null, it must point to writable memory for at least
///   `cch_buffer_max` bytes.
///
/// # Notes
/// The copy never appends a null terminator, and a string longer than the
/// capacity is truncated to `cch_buffer_max` characters — the truncated count
/// is the answer. An unknown or empty id answers `0` and leaves the caller's
/// buffer untouched; `hinstance == 0` answers through the documented Win16
/// read of the main executable module's own file. A string block carrying
/// several language variants answers the one with the lowest numeric LANGID.
/// The UTF-16 string data converts through code page 1252: characters cp1252
/// cannot express fall back to `?`.
///
/// Missing implementation features:
/// - The documented string caching: the entry walks the PE `.rsrc` of the
///   module again every call instead of caching answers beside the module.
/// - Conversion through the thread's active codepage: the ANSI entry always
///   converts through cp1252.
///
/// This function does not set the `GetLastError` value on failure.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LoadStringA(
    hinstance: usize,
    u_id: u32,
    lp_buffer: LPSTR,
    cch_buffer_max: i32,
) -> i32 {
    unsafe { common::load_string_a(hinstance, u_id, lp_buffer, cch_buffer_max) }
}

/// LoadStringW - copy a string resource into the caller's UTF-16 buffer.
///
/// # Arguments
/// * `hinstance` - Handle to the module instance whose string table owns the
///   resource. A `0` reads the main executable module through the documented
///   Win16-compat read of the executable's own file (issue #96's argv seam
///   publishes its path).
/// * `u_id` - The string resource identifier to look up.
/// * `lp_buffer` - Destination UTF-16 buffer.
/// * `cch_buffer_max` - Capacity of `lp_buffer` in UTF-16 units.
///
/// # Returns
/// The number of UTF-16 units copied to `lp_buffer`, not including a null
/// terminator, or `0` when `u_id` names no string, when the string is empty,
/// when `lp_buffer` is null, or when `cch_buffer_max` is not positive.
///
/// # Safety
/// * If `lp_buffer` is non-null, it must point to writable memory for at least
///   `cch_buffer_max` wide characters.
///
/// # Notes
/// The copy never appends a null terminator, and a string longer than the
/// capacity is truncated to `cch_buffer_max` units — the truncated count is
/// the answer. An unknown or empty id answers `0` and leaves the caller's
/// buffer untouched; `hinstance == 0` answers through the documented Win16
/// read of the main executable module's own file. A string block carrying
/// several language variants answers the one with the lowest numeric LANGID.
/// The W entry answers the lookup's raw UTF-16 units, without a codepage
/// conversion step.
///
/// Missing implementation features:
/// - The documented string caching: the entry walks the PE `.rsrc` of the
///   module again every call instead of caching answers beside the module.
///
/// This function does not set the `GetLastError` value on failure.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LoadStringW(
    hinstance: usize,
    u_id: u32,
    lp_buffer: LPWSTR,
    cch_buffer_max: i32,
) -> i32 {
    unsafe { common::load_string_w(hinstance, u_id, lp_buffer, cch_buffer_max) }
}
