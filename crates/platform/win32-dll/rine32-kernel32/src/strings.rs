use rine_common_kernel32::strings as common;
use rine_types::errors::BOOL;
use rine_types::strings::{LPCSTR, LPSTR, LPWSTR};

/// A safe wrapper around `strlen` that returns 0 for null pointers, matching the behavior of `lstrlenA` in the Windows API.
///
/// # Arguments
/// * `lpString` - A pointer to a null-terminated string. Can be null, in which case the function returns 0.
///
/// # Safety
/// This function is safe to call with a null pointer, as it checks for null before calling `strlen`.
/// However, if a non-null pointer is passed, it must point to a valid null-terminated string, or the behavior is undefined.
///
/// # Returns
/// The length of the string in bytes, not including the null terminator. Returns 0 if `lpString` is null.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn lstrlenA(lpString: LPCSTR) -> u32 {
    common::lstrlena(lpString)
}

/// A safe wrapper around `strcmp` that handles null pointers by treating them as empty strings.
///
/// # Arguments
/// * `lpstring1` - A pointer to the first null-terminated string. Can be null, in which case it is treated as an empty string.
/// * `lpstring2` - A pointer to the second null-terminated string. Can be null, in which case it is treated as an empty string.
///
/// # Safety
/// If a non-null pointer is passed for either argument, it must point to a valid null-terminated string, or the behavior is undefined.
///
/// # Returns
/// An integer less than, equal to, or greater than zero if `lpstring1` is found, respectively, to be less than, to match,
/// or be greater than `lpstring2`.
/// Null pointers are treated as empty strings, so a null pointer will compare as less than any non-null string, and two null
/// pointers will compare as equal.
///
/// # Notes
/// This function does not currently correctly handle locale-specific string comparison rules, and simply performs a byte-wise comparison.
/// It is intended as a basic implementation of `lstrcmpA` for ASCII strings.
/// This function does not correctly handle 'word-sort' comparison rules such as ensuring that "coop" and "co-op" stay together.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn lstrcmpa(lpstring1: LPCSTR, lpstring2: LPCSTR) -> i32 {
    common::lstrcmpa(lpstring1, lpstring2)
}

/// A case-insensitive version of `lstrcmpa` that handles null pointers by treating them as empty strings.
///
/// # Arguments
/// * `lpstring1` - A pointer to the first null-terminated string. Can be null, in which case it is treated as an empty string.
/// * `lpstring2` - A pointer to the second null-terminated string. Can be null, in which case it is treated as an empty string.
///
/// # Safety
/// If a non-null pointer is passed for either argument, it must point to a valid null-terminated string, or the behavior is undefined.
///
/// # Returns
/// An integer less than, equal to, or greater than zero if `lpstring1` is found, respectively, to be less than, to match,
/// or be greater than `lpstring2`, ignoring ASCII case differences.
///
/// # Notes
/// This function does not currently correctly handle locale-specific string comparison rules, and simply performs a byte-wise comparison.
/// It is intended as a basic implementation of `lstrcmpA` for ASCII strings.
/// This function does not correctly handle 'word-sort' comparison rules such as ensuring that "coop" and "co-op" stay together.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn lstrcmpiA(lpString1: LPCSTR, lpString2: LPCSTR) -> i32 {
    common::lstrcmpia(lpString1, lpString2)
}

/// Copies a string to a buffer.
///
/// # Arguments
/// * `lpstring1` - A pointer to the destination buffer. Must be large enough to hold the source string and null terminator.
///   Behavior is undefined if the buffer is too small and may cause a buffer overflow.
///   Can be null, in which case the function does nothing and returns 0.
/// * `lpstring2` - A pointer to the source null-terminated string.
///   Can be null, in which case the destination buffer will be set to an empty string.
///
/// # Safety
/// If a non-null pointer is passed for either argument, it must point to a valid null-terminated string, or the behavior is undefined.
/// The lstrcpyA function has an undefined behavior if source and destination buffers overlap,
/// so the caller must ensure that the buffers do not overlap.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn lstrcpyA(lpString1: LPSTR, lpString2: LPCSTR) -> LPSTR {
    common::lstrcpya(lpString1, lpString2)
}
/// Concatenates two strings and stores the result in a buffer.
///
/// # Arguments
/// * `lpstring1` - A pointer to the destination buffer. Must be large enough to hold the resulting string and null terminator.
///   Behavior is undefined if the buffer is too small and may cause a buffer overflow.
///   Can be null, in which case the function does nothing and returns 0.
/// * `lpstring2` - A pointer to the source null-terminated string to append to the destination buffer.
///   Can be null, in which case the destination buffer is left unchanged.
///
/// # Safety
/// If a non-null pointer is passed for either argument, it must point to a valid null-terminated string, or the behavior is undefined.
/// The `lstrcata` function has an undefined behavior if source and destination buffers overlap,
/// so the caller must ensure that the buffers do not overlap.
///
/// # Returns
/// A pointer to the destination buffer, or null if `lpstring1` is null.
/// If `lpstring2` is null, the destination buffer is returned unchanged.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn lstrcatA(lpString1: LPSTR, lpString2: LPCSTR) -> LPSTR {
    common::lstrcata(lpString1, lpString2)
}

/// Copies up to a specified number of characters from a source string to a destination buffer, ensuring null termination.
///
/// # Arguments
/// * `llpstring1` - A pointer to the destination buffer.
///   Must be large enough to hold at least `iMaxLength` bytes, including the null terminator.
///   Behavior is undefined if the buffer is too small.
///   Can be null, in which case the function does nothing and returns null.
/// * `lpstring2` - A pointer to the source null-terminated string.
///   Can be null, in which case the destination buffer will be set to an empty string.
///
/// # Safety
/// If a non-null pointer is passed for either argument, it must point to a valid null-terminated string, or the behavior is undefined.
/// The `lstrcpyna` function has an undefined behavior if source and destination buffers overlap,
/// so the caller must ensure that the buffers do not overlap.
///
/// # Returns
/// A pointer to the destination buffer, or null if `llpstring1` is null.
/// If `lpstring2` is null, the destination buffer will be set to an empty string and returned.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn lstrcpynA(
    llpstring1: LPSTR,
    lpstring2: LPCSTR,
    imaxlength: u32,
) -> LPSTR {
    common::lstrcpyna(llpstring1, lpstring2, imaxlength)
}

/// Determine whether a byte is a lead byte in the specified code page.
///
/// # Arguments
/// * `code_page` - The code page identifier to query.
/// * `test_char` - The byte value to test.
///
/// # Safety
/// This function does not dereference caller-provided pointers.
///
/// # Returns
/// `BOOL::TRUE` when `test_char` is a lead byte for `code_page`; otherwise
/// `BOOL::FALSE`.
///
/// # Notes
/// This currently forwards to a partial table-based implementation in the
/// common kernel32 layer and does not expose full CPINFO parity.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn IsDBCSLeadByteEx(code_page: u32, test_char: u8) -> BOOL {
    common::is_dbcs_lead_byte_ex(code_page, test_char)
}

/// Convert a multi-byte (ANSI) string to its UTF-16LE (wide) representation.
///
/// # Arguments
/// * `CodePage` - Code page used to interpret the source bytes.
/// * `dwFlags` - Flags controlling the conversion behaviour
///   (`MB_PRECOMPOSED`, `MB_COMPOSITE`, `MB_USEGLYPHCHARS`,
///   `MB_ERR_INVALID_CHARS`).
/// * `lpMultiByteStr` - Pointer to the source multi-byte string.
/// * `cbMultiByte` - Size of the source buffer in bytes, or `-1` for
///   null-terminated.
/// * `lpWideCharStr` - Pointer to the destination wide-character buffer.
///   May be `NULL` when `cchWideChar == 0`.
/// * `cchWideChar` - Size of the destination buffer in wide characters.
///   Use `0` to query the required size.
///
/// # Safety
/// * `lpMultiByteStr` must be non-null and point to a readable buffer of at
///   least `cbMultiByte` bytes (or a valid null-terminated string when
///   `cbMultiByte` is `-1`).
/// * When `cchWideChar > 0`, `lpWideCharStr` must be non-null and point to a
///   writable buffer of at least `cchWideChar` `u16` elements.
///
/// # Returns
/// * On success: the number of wide characters written (excluding the
///   terminating null character).
/// * When `cchWideChar == 0`: the required buffer size in wide characters
///   (including the terminator when `cbMultiByte == -1`).
/// * On failure: `0`.
///
/// # Notes
/// **Partial implementation.**  Only `CP_UTF8` is fully supported.  All other
/// code pages use a Latin‑1 pass‑through (each byte → `u16` with the same
/// value), which is correct for ASCII but not for Windows‑1252, OEM, or DBCS
/// encodings.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MultiByteToWideChar(
    CodePage: u32,
    dwFlags: u32,
    lpMultiByteStr: LPCSTR,
    cbMultiByte: i32,
    lpWideCharStr: LPWSTR,
    cchWideChar: i32,
) -> i32 {
    unsafe {
        common::multi_byte_to_wide_char(
            CodePage,
            dwFlags,
            lpMultiByteStr,
            cbMultiByte,
            lpWideCharStr,
            cchWideChar,
        )
    }
}

/// Converts a wide-character string to a multi-byte string.
///
/// # Arguments
/// * `CodePage` - Code page the converted bytes are encoded in.
/// * `dwFlags` - Conversion control flags.
/// * `lpWideCharStr` - Pointer to the source wide-character string.
/// * `cchWideChar` - Size of the source buffer in wide characters, or `-1`
///   when the source is null-terminated.
/// * `lpMultiByteStr` - Pointer to the destination byte buffer.
/// * `cbMultiByte` - Size of the destination buffer in bytes.
/// * `lpDefaultChar` - Byte to substitute for an unrepresentable character.
/// * `lpUsedDefaultChar` - Receives whether any substitution happened.
///
/// # Safety
/// The pointer contracts are those of [`common::wide_char_to_multi_byte`].
///
/// # Returns
/// * On success: the number of bytes written, or the required size when
///   `cbMultiByte == 0`.
/// * On failure: `0`.
///
/// # Notes
/// **Partial implementation** — see
/// [`common::wide_char_to_multi_byte`]: only `CP_UTF8` converts correctly,
/// and other code pages land as Latin-1 bytes or the default char.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WideCharToMultiByte(
    CodePage: u32,
    dwFlags: u32,
    lpWideCharStr: rine_types::strings::LPCWSTR,
    cchWideChar: i32,
    lpMultiByteStr: LPSTR,
    cbMultiByte: i32,
    lpDefaultChar: LPCSTR,
    lpUsedDefaultChar: *mut BOOL,
) -> i32 {
    unsafe {
        common::wide_char_to_multi_byte(
            CodePage,
            dwFlags,
            lpWideCharStr,
            cchWideChar,
            lpMultiByteStr,
            cbMultiByte,
            lpDefaultChar,
            lpUsedDefaultChar,
        )
    }
}
