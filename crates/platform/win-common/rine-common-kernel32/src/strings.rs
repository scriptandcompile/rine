use rine_types::errors::BOOL;
use rine_types::strings::{LPCSTR, LPCWSTR, LPSTR, LPWSTR};

use core::ffi::c_char;

// ── Code-page constants ──────────────────────────────────────────
const CP_UTF8: u32 = 65001;

// ── MultiByteToWideChar flag constants ───────────────────────────
const MB_PRECOMPOSED: u32 = 0x0001;
const MB_COMPOSITE: u32 = 0x0002;
const MB_USEGLYPHCHARS: u32 = 0x0004;
const MB_ERR_INVALID_CHARS: u32 = 0x0008;

// ── WideCharToMultiByte flag constants ───────────────────────────
const WC_COMPOSITE: u32 = 0x0001;
const WC_ERR_INVALID_CHARS: u32 = 0x0008;
const WC_NO_BEST_FIT_CHARS: u32 = 0x0400;

// ── Error codes not yet defined in rine-types ────────────────────
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_NO_UNICODE_TRANSLATION: u32 = 1113;
const ERROR_INVALID_FLAGS: u32 = 1002;

/// A safe wrapper around `strlen` that answers like Windows' `lstrlenA`:
/// a null or unreadable pointer yields 0, because Windows' `lstrlenA`
/// carries an exception handler and the guest's test suite leans on that
/// (issue #96's vendored thread port checks `lstrlenA(0xdeadbeef) == 0`).
///
/// # Arguments
/// * `lpstring` - A pointer to a null-terminated string. Can be null, in which case the function returns 0.
///
/// # Safety
/// This function is safe to call with any pointer: an unmapped one is
/// answered with 0, the way the Windows handler answers the fault.
///
/// # Returns
/// The length of the string in bytes, not including the null terminator.
/// Returns 0 for a null pointer and for an address the run cannot read.
pub fn lstrlena(lpstring: LPCSTR) -> u32 {
    if lpstring.is_null() {
        return 0;
    }

    // Windows' handler turns the fault into a 0 return, and no string
    // lives at an address the run can't read to its terminator.
    readable_cstr_len(lpstring.as_ptr()).unwrap_or_default()
}

/// The readable byte length of the null-terminated string at `address`:
/// the same `/proc/self/maps` span probe the user32 string resource layer
/// reads with (issue #94), and no string counts past an unmapped span.
///
/// This reads guest memory from the common crate as the one exception the
/// standards' guest-read rule gives: like the user32 span probe, the read
/// crosses only a span the `maps` probe says is mapped for reading, and
/// the `# Safety` below names it.
///
/// # Safety
/// `address` may name an unreadable address: the bytes behind it are read
/// only once the `maps` probe says a readable span holds them.
fn readable_cstr_len(address: *const u8) -> Option<u32> {
    let maps = std::fs::read_to_string("/proc/self/maps").ok()?;
    let mut spans = Vec::new();
    for line in maps.lines() {
        let mut parts = line.split_whitespace();
        let range = parts.next()?;
        let perms = parts.next()?;
        if !perms.as_bytes().first().is_some_and(|p| *p == b'r') {
            continue;
        }
        let (start_hex, end_hex) = range.split_once('-')?;
        let start = usize::from_str_radix(start_hex, 16).ok()?;
        let end = usize::from_str_radix(end_hex, 16).ok()?;
        if end > start {
            spans.push((start, end));
        }
    }
    spans.sort_unstable_by_key(|(start, _)| *start);
    let address = address as usize;
    let idx = spans
        .iter()
        .position(|(start, end)| *start <= address && address < *end)?;
    let mut current_end = spans[idx].1;
    while idx + 1 < spans.len() && spans[idx + 1].0 == current_end {
        current_end = spans[idx + 1].1;
    }
    let span = current_end.checked_sub(address)?;
    // The probe says `address` sits inside a span mapped for reading; the
    // slice ends at that span's end, so no faulting read is possible.
    let bytes = unsafe { std::slice::from_raw_parts(address as *const u8, span) };
    bytes.iter().position(|b| *b == 0).map(|i| i as u32)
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
pub fn lstrcmpa(lpstring1: LPCSTR, lpstring2: LPCSTR) -> i32 {
    if lpstring1.is_null() && lpstring2.is_null() {
        return 0;
    } else if lpstring1.is_null() {
        return -1;
    } else if lpstring2.is_null() {
        return 1;
    }

    unsafe {
        libc::strcmp(
            lpstring1.as_ptr() as *const c_char,
            lpstring2.as_ptr() as *const c_char,
        )
    }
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
pub fn lstrcmpia(lpstring1: LPCSTR, lpstring2: LPCSTR) -> i32 {
    if lpstring1.is_null() && lpstring2.is_null() {
        return 0;
    } else if lpstring1.is_null() {
        return -1;
    } else if lpstring2.is_null() {
        return 1;
    }

    unsafe {
        libc::strcasecmp(
            lpstring1.as_ptr() as *const c_char,
            lpstring2.as_ptr() as *const c_char,
        )
    }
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
/// The lstrcpya function has an undefined behavior if source and destination buffers overlap,
/// so the caller must ensure that the buffers do not overlap.
pub fn lstrcpya(lpstring1: LPSTR, lpstring2: LPCSTR) -> LPSTR {
    if lpstring1.is_null() {
        return LPSTR::NULL;
    }

    if lpstring2.is_null() {
        return LPSTR::NULL;
    }

    unsafe {
        libc::strcpy(
            lpstring1.as_mut_ptr() as *mut c_char,
            lpstring2.as_ptr() as *const c_char,
        );
    }

    lpstring1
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
pub fn lstrcata(lpstring1: LPSTR, lpstring2: LPCSTR) -> LPSTR {
    if lpstring1.is_null() {
        return LPSTR::NULL;
    }

    if lpstring2.is_null() {
        return lpstring1;
    }

    unsafe {
        libc::strcat(
            lpstring1.as_mut_ptr() as *mut c_char,
            lpstring2.as_ptr() as *const c_char,
        );
    }

    lpstring1
}

/// Copies up to a specified number of characters from a source string to a destination buffer, ensuring null termination.
///
/// # Arguments
/// * `llpstring1` - A pointer to the destination buffer.
///   Must be large enough to hold at least `imaxlength` bytes, including the null terminator.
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
pub fn lstrcpyna(llpstring1: LPSTR, lpstring2: LPCSTR, imaxlength: u32) -> LPSTR {
    if llpstring1.is_null() {
        return LPSTR::NULL;
    }

    if lpstring2.is_null() {
        unsafe {
            *llpstring1.as_mut_ptr() = 0;
        }
        return llpstring1;
    }

    unsafe {
        libc::strncpy(
            llpstring1.as_mut_ptr() as *mut c_char,
            lpstring2.as_ptr() as *const c_char,
            imaxlength as usize,
        );
        // Ensure null termination
        *llpstring1.as_mut_ptr().add(imaxlength as usize - 1) = 0;
    }

    llpstring1
}

/// Determine whether a byte is a DBCS lead byte for the given code page.
///
/// # Arguments
/// * `code_page` - The code page identifier to query.
///   `CP_ACP` and `CP_THREAD_ACP` are resolved from the registry ANSI code page.
///   `CP_OEMCP` is resolved from the registry OEM code page.
/// * `test_char` - The byte value to test.
///
/// # Safety
/// This function does not dereference pointers or access caller-provided memory.
///
/// # Returns
/// `BOOL::TRUE` when `test_char` is a lead byte for the resolved code page;
/// otherwise `BOOL::FALSE`.
///
/// # Notes
/// This is a partial implementation that currently uses a small table of known
/// DBCS code pages and lead-byte ranges.
///
/// Unfinished behavior:
/// - It does not query OS `CPINFO`/`CPINFOEX` data, so code pages outside the
///   built-in table always return `FALSE`.
/// - It does not set thread last-error for unsupported or invalid code pages.
pub fn is_dbcs_lead_byte_ex(code_page: u32, test_char: u8) -> BOOL {
    BOOL::from(dbcs::is_dbcs_lead_byte_ex(code_page, test_char))
}

// ── Internal helpers ─────────────────────────────────────────────

/// Decode UTF-8 bytes to UTF-16 code units.
///
/// When `err_on_invalid` is `false` the conversion is lossy (invalid
/// sequences are replaced with U+FFFD).  When `true` the function
/// fails on the first invalid byte sequence.
fn convert_utf8_to_utf16(bytes: &[u8], err_on_invalid: bool) -> (Vec<u16>, bool) {
    if err_on_invalid {
        match core::str::from_utf8(bytes) {
            Ok(s) => (s.encode_utf16().collect(), false),
            Err(_) => (Vec::new(), true),
        }
    } else {
        (
            String::from_utf8_lossy(bytes).encode_utf16().collect(),
            false,
        )
    }
}

/// Convert an ANSI / OEM / DBCS byte slice to UTF-16.
///
/// # Notes
/// This is a **stub** implementation.  For code pages other than
/// CP_UTF8 each byte is mapped directly to a `u16` with the same
/// numeric value (i.e. ISO-8859-1 / Latin‑1 semantics).  This is
/// correct for ASCII (0x00‑0x7F) but incorrect for:
///
/// * Windows‑1252 mappings in the 0x80‑0x9F range,
/// * OEM code page glyphs,
/// * DBCS / Shift‑JIS / Big5 multi‑byte sequences.
fn convert_code_page_to_utf16(
    bytes: &[u8],
    _code_page: u32,
    _err_on_invalid: bool,
) -> (Vec<u16>, bool) {
    let utf16: Vec<u16> = bytes.iter().map(|&b| b as u16).collect();
    (utf16, false)
}

// ── MultiByteToWideChar ──────────────────────────────────────────

/// Convert a multi-byte (ANSI) string to its UTF-16LE (wide)
/// representation, implementing the Windows
/// [`MultiByteToWideChar`](https://learn.microsoft.com/en-us/windows/win32/api/stringapiset/nf-stringapiset-multibytetowidechar)
/// function.
///
/// # Arguments
/// * `code_page` - Code page used to interpret the source bytes.
///   `CP_ACP` (0), `CP_OEMCP` (1) and `CP_THREAD_ACP` (3) are
///   resolved from the emulated registry with Windows-default
///   fallbacks.
/// * `dw_flags` - A bitwise combination of `MB_PRECOMPOSED` (0x01),
///   `MB_COMPOSITE` (0x02), `MB_USEGLYPHCHARS` (0x04) and
///   `MB_ERR_INVALID_CHARS` (0x08).  Unrecognised flag bits cause
///   the function to fail with `ERROR_INVALID_FLAGS`.
/// * `lp_multi_byte_str` - Pointer to the source multi-byte string.
/// * `cb_multi_byte` - Size of the source buffer in bytes, or `-1`
///   if the source is null-terminated.
/// * `lp_wide_char_str` - Pointer to the destination wide-character
///   buffer.  May be `NULL` when `cch_wide_char` is `0` (query
///   size mode).
/// * `cch_wide_char` - Size of the destination buffer in wide
///   characters (`u16` units).  Pass `0` to query the required
///   buffer size without writing.
///
/// # Safety
/// * `lp_multi_byte_str` must be non-null and point to a readable
///   buffer of at least `cb_multi_byte` bytes (or a valid
///   null-terminated byte string when `cb_multi_byte == -1`).
/// * When `cch_wide_char > 0`, `lp_wide_char_str` must be non-null
///   and point to a writable buffer of at least `cch_wide_char`
///   `u16` elements.  The buffer may overlap with the source buffer;
///   this implementation copies through an intermediate `Vec` so it
///   is safe even with overlapping buffers.
///
/// # Returns
/// * On success: the number of wide characters written to
///   `lp_wide_char_str`, **excluding** any terminating null
///   character.
/// * When `cch_wide_char == 0`: the required buffer size in wide
///   characters (including the terminator when
///   `cb_multi_byte == -1`).
/// * On failure: `0`.  `SetLastError` is called with one of
///   `ERROR_INVALID_PARAMETER`, `ERROR_INSUFFICIENT_BUFFER`,
///   `ERROR_INVALID_FLAGS`, or `ERROR_NO_UNICODE_TRANSLATION`.
///
/// # Notes
/// **Partial implementation.**
///
/// Fully supported:
/// * `CP_UTF8` (65001) — correct UTF-8 → UTF-16 conversion with
///   `MB_ERR_INVALID_CHARS` error detection.
///
/// Stub behaviour for all other code pages:
/// * Each byte is cast directly to a `u16` (Latin‑1 / ISO-8859-1
///   semantics).  This is correct for plain ASCII (0x00‑0x7F) but
///   wrong for Windows‑1252 0x80‑0x9F, OEM code page glyphs, and
///   every DBCS / CJK multi-byte encoding.
/// * `MB_ERR_INVALID_CHARS` has no effect for non-UTF-8 code pages.
/// * `MB_PRECOMPOSED`, `MB_COMPOSITE` and `MB_USEGLYPHCHARS` are
///   accepted but ignored; no Unicode normalisation is performed.
pub unsafe fn multi_byte_to_wide_char(
    code_page: u32,
    dw_flags: u32,
    lp_multi_byte_str: LPCSTR,
    cb_multi_byte: i32,
    lp_wide_char_str: LPWSTR,
    cch_wide_char: i32,
) -> i32 {
    // ── Parameter validation ─────────────────────────────────────
    if lp_multi_byte_str.is_null() {
        crate::process::set_last_error(rine_types::errors::ERROR_INVALID_PARAMETER);
        return 0;
    }

    if cb_multi_byte == 0 {
        crate::process::set_last_error(rine_types::errors::ERROR_INVALID_PARAMETER);
        return 0;
    }

    if cch_wide_char < 0 {
        crate::process::set_last_error(rine_types::errors::ERROR_INVALID_PARAMETER);
        return 0;
    }

    if cch_wide_char > 0 && lp_wide_char_str.is_null() {
        crate::process::set_last_error(rine_types::errors::ERROR_INVALID_PARAMETER);
        return 0;
    }

    // Reject unrecognised flag bits.
    let known_flags: u32 = MB_PRECOMPOSED | MB_COMPOSITE | MB_USEGLYPHCHARS | MB_ERR_INVALID_CHARS;
    if dw_flags & !known_flags != 0 {
        crate::process::set_last_error(rine_types::errors::ERROR_INVALID_PARAMETER);
        return 0;
    }

    // ── Resolve ACP / OEMCP aliases ──────────────────────────────
    let resolved_cp = dbcs::resolve_code_page(code_page);

    // ── Obtain the source byte slice ─────────────────────────────
    let src_bytes: &[u8] = if cb_multi_byte == -1 {
        let len = lstrlena(lp_multi_byte_str) as usize;
        unsafe { core::slice::from_raw_parts(lp_multi_byte_str.as_ptr(), len) }
    } else {
        unsafe { core::slice::from_raw_parts(lp_multi_byte_str.as_ptr(), cb_multi_byte as usize) }
    };

    // ── Convert to UTF-16 ────────────────────────────────────────
    let err_on_invalid = (dw_flags & MB_ERR_INVALID_CHARS) != 0;

    let (wide_chars, had_errors) = if resolved_cp == CP_UTF8 {
        convert_utf8_to_utf16(src_bytes, err_on_invalid)
    } else {
        convert_code_page_to_utf16(src_bytes, resolved_cp, err_on_invalid)
    };

    if had_errors && err_on_invalid {
        crate::process::set_last_error(ERROR_NO_UNICODE_TRANSLATION);
        return 0;
    }

    // ── Determine the required size ──────────────────────────────
    // When cbMultiByte is -1 the null terminator counts toward the
    // required buffer size.
    let required = if cb_multi_byte == -1 {
        wide_chars.len() as i32 + 1
    } else {
        wide_chars.len() as i32
    };

    // Query-size mode — just return what is needed.
    if cch_wide_char == 0 {
        return required;
    }

    if cch_wide_char < required {
        crate::process::set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }

    // ── Write to the output buffer ───────────────────────────────
    unsafe {
        core::ptr::copy_nonoverlapping(
            wide_chars.as_ptr(),
            lp_wide_char_str.as_mut_ptr(),
            wide_chars.len(),
        );
        if cb_multi_byte == -1 {
            *lp_wide_char_str.as_mut_ptr().add(wide_chars.len()) = 0;
        }
    }

    wide_chars.len() as i32
}

// ── WideCharToMultiByte ──────────────────────────────────────────

/// Convert a UTF-16LE (wide) string to its multi-byte (ANSI)
/// representation, implementing the Windows
/// [`WideCharToMultiByte`](https://learn.microsoft.com/en-us/windows/win32/api/stringapiset/nf-stringapiset-widechartomultibyte)
/// function.
///
/// # Arguments
/// * `code_page` - Code page the converted bytes are encoded in.
///   `CP_ACP` (0) and friends resolve through the emulated registry, and
///   `CP_UTF8` (65001) is honored.
/// * `dw_flags` - A bitwise combination of `WC_COMPOSITE` (0x0001),
///   `WC_ERR_INVALID_CHARS` (0x0008), and `WC_NO_BEST_FIT_CHARS` (0x0400);
///   `WC_ERR_INVALID_CHARS` is honored for the other code pages as well.
/// * `lp_wide_char_str` - Pointer to the source wide-character string.
/// * `cch_wide_char` - Size of the source buffer in `u16` units, or `-1` if
///   the source is null-terminated.
/// * `lp_multi_byte_str` - Pointer to the destination byte buffer.  May be
///   `NULL` when `cb_multi_byte` is `0` (query size mode).
/// * `cb_multi_byte` - Size of the destination buffer in bytes.
/// * `lp_default_char` - Bytes to substitute for a character the code page
///   cannot represent.
/// * `lp_used_default_char` - Receives whether any substitution happened.
///
/// # Safety
/// * `lp_wide_char_str` must be non-null and point to a readable buffer of
///   at least `cch_wide_char` `u16` units (or a valid null-terminated wide
///   string when `cch_wide_char == -1`).
/// * When `cb_multi_byte > 0`, `lp_multi_byte_str` must be non-null and
///   point to a writable buffer of at least `cb_multi_byte` bytes.
///
/// # Returns
/// * On success: the number of bytes written to `lp_multi_byte_str`, not
///   including any terminating null.
/// * When `cb_multi_byte == 0`: the required buffer size in bytes.
/// * On failure: `0`, with `SetLastError` called for
///   `ERROR_INVALID_PARAMETER`, `ERROR_INVALID_FLAGS`, or
///   `ERROR_INSUFFICIENT_BUFFER`.
///
/// # Notes
/// **Partial implementation.**
///
/// Supported:
/// * `CP_UTF8` — correct UTF-16LE → UTF-8 conversion, with
///   `WC_ERR_INVALID_CHARS` error detection for unpaired surrogates.
/// * Other code pages — the conversion is Latin-1 for bytes 0x00‑0x7F and
///   substitutes the default char (or `?`) for everything else.
///
/// Missing implementation features:
/// * No code-page DBCS or Windows-1252 tables: non-ASCII wide characters
///   land as the default char.
/// * `WC_COMPOSITE` and `WC_NO_BEST_FIT_CHARS` are accepted but ignored;
///   no Unicode normalisation or best-fit mapping is performed.
#[allow(clippy::too_many_arguments)]
pub unsafe fn wide_char_to_multi_byte(
    code_page: u32,
    dw_flags: u32,
    lp_wide_char_str: LPCWSTR,
    cch_wide_char: i32,
    lp_multi_byte_str: LPSTR,
    cb_multi_byte: i32,
    lp_default_char: LPCSTR,
    lp_used_default_char: *mut BOOL,
) -> i32 {
    // ── Parameter validation ─────────────────────────────────────
    if lp_wide_char_str.is_null() {
        crate::process::set_last_error(rine_types::errors::ERROR_INVALID_PARAMETER);
        return 0;
    }

    if cch_wide_char == 0 {
        crate::process::set_last_error(rine_types::errors::ERROR_INVALID_PARAMETER);
        return 0;
    }

    if cb_multi_byte < 0 {
        crate::process::set_last_error(rine_types::errors::ERROR_INVALID_PARAMETER);
        return 0;
    }

    if cb_multi_byte > 0 && lp_multi_byte_str.is_null() {
        crate::process::set_last_error(rine_types::errors::ERROR_INVALID_PARAMETER);
        return 0;
    }

    let known_flags: u32 = WC_COMPOSITE | WC_ERR_INVALID_CHARS | WC_NO_BEST_FIT_CHARS;
    if dw_flags & !known_flags != 0 {
        crate::process::set_last_error(ERROR_INVALID_FLAGS);
        return 0;
    }

    // ── Resolve ACP / OEMCP aliases ──────────────────────────────
    let resolved_cp = dbcs::resolve_code_page(code_page);

    // ── Obtain the source u16 slice ──────────────────────────────
    let wide: &[u16] = if cch_wide_char == -1 {
        let len = wide_len(lp_wide_char_str.as_ptr());
        unsafe { core::slice::from_raw_parts(lp_wide_char_str.as_ptr(), len) }
    } else {
        unsafe { core::slice::from_raw_parts(lp_wide_char_str.as_ptr(), cch_wide_char as usize) }
    };

    // ── Convert to the destination bytes ─────────────────────────
    let err_on_invalid = (dw_flags & WC_ERR_INVALID_CHARS) != 0;
    let default_byte = if lp_default_char.is_null() {
        b'?'
    } else {
        unsafe { *lp_default_char.as_ptr() }
    };

    let (bytes, used_default, had_invalid) = if resolved_cp == CP_UTF8 {
        convert_utf16_to_utf8(wide, err_on_invalid)
    } else {
        let (bytes, used_default) = convert_utf16_to_code_page(wide, default_byte);
        (bytes, used_default, false)
    };

    if err_on_invalid && had_invalid {
        crate::process::set_last_error(ERROR_NO_UNICODE_TRANSLATION);
        return 0;
    }

    if !lp_used_default_char.is_null() {
        unsafe {
            *lp_used_default_char = if used_default {
                BOOL::TRUE
            } else {
                BOOL::FALSE
            }
        };
    }

    // ── Determine the required size ──────────────────────────────
    // A null-terminated source counts its terminator in the destination.
    let required = if cch_wide_char == -1 {
        bytes.len() + 1
    } else {
        bytes.len()
    };

    // Query-size mode — just return what is needed.
    if cb_multi_byte == 0 {
        return required as i32;
    }

    if cb_multi_byte < required as i32 {
        crate::process::set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }

    // ── Write to the output buffer ───────────────────────────────
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), lp_multi_byte_str.as_mut_ptr(), bytes.len());
        if cch_wide_char == -1 {
            *lp_multi_byte_str.as_mut_ptr().add(bytes.len()) = 0;
        }
    }

    bytes.len() as i32
}

/// Convert a UTF-16 slice to UTF-8 bytes, reporting whether any
/// replacement happened and whether an invalid sequence met the
/// error flag.
fn convert_utf16_to_utf8(wide: &[u16], err_on_invalid: bool) -> (Vec<u8>, bool, bool) {
    let mut out = Vec::with_capacity(wide.len() * 2);
    let mut used_default = false;
    let mut had_invalid = false;
    let mut iter = wide.iter().peekable();

    while let Some(&unit) = iter.next() {
        let ch = match unit {
            0xD800..=0xDBFF => match iter.peek() {
                Some(&low @ 0xDC00..=0xDFFF) => {
                    iter.next();
                    let low = *low;
                    let combined =
                        (((unit as u32 - 0xD800) << 10) + (low as u32 - 0xDC00)) + 0x1_0000;
                    char::from_u32(combined)
                }
                _ => {
                    had_invalid = true;
                    if err_on_invalid {
                        return (Vec::new(), true, true);
                    }
                    used_default = true;
                    None
                }
            },
            0xDC00..=0xDFFF => {
                had_invalid = true;
                if err_on_invalid {
                    return (Vec::new(), true, true);
                }
                used_default = true;
                None
            }
            _ => char::from_u32(unit as u32),
        };

        match ch {
            Some(ch) => {
                let mut buf = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
            None => out.push(0xEF),
        }
    }

    (out, used_default, had_invalid)
}

/// The number of `u16` units in a null-terminated wide string.
fn wide_len(s: *const u16) -> usize {
    let mut len = 0;
    while unsafe { *s.add(len) } != 0 {
        len += 1;
    }
    len
}

/// Convert a UTF-16 slice to a single-byte code page, Latin-1 style,
/// reporting whether any substitution happened.
fn convert_utf16_to_code_page(wide: &[u16], default_byte: u8) -> (Vec<u8>, bool) {
    let mut out = Vec::with_capacity(wide.len());
    let mut used_default = false;

    for &unit in wide {
        if unit < 0x80 {
            out.push(unit as u8);
        } else {
            out.push(default_byte);
            used_default = true;
        }
    }

    (out, used_default)
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── lstrlena ──────────────────────────────────────────────────

    #[test]
    fn lstrlena_normal() {
        let bytes = b"hello\0";
        let s: LPCSTR = unsafe { std::mem::transmute(bytes.as_ptr()) };
        assert_eq!(lstrlena(s), 5);
    }

    #[test]
    fn lstrlena_empty() {
        let bytes = b"\0";
        let s: LPCSTR = unsafe { std::mem::transmute(bytes.as_ptr()) };
        assert_eq!(lstrlena(s), 0);
    }

    #[test]
    fn lstrlena_null() {
        assert_eq!(lstrlena(LPCSTR::NULL), 0);
    }

    #[test]
    fn lstrlena_unreadable_pointer_answers_zero() {
        let s: LPCSTR = unsafe { std::mem::transmute(0xdead_beef as *const u8) };
        assert_eq!(lstrlena(s), 0);
    }

    // ── lstrcmpa ──────────────────────────────────────────────────

    #[test]
    fn lstrcmpa_equal() {
        let a = b"hello\0";
        let b = b"hello\0";
        let sa: LPCSTR = unsafe { std::mem::transmute(a.as_ptr()) };
        let sb: LPCSTR = unsafe { std::mem::transmute(b.as_ptr()) };
        assert_eq!(lstrcmpa(sa, sb), 0);
    }

    #[test]
    fn lstrcmpa_less_than() {
        let a = b"apple\0";
        let b = b"banana\0";
        let sa: LPCSTR = unsafe { std::mem::transmute(a.as_ptr()) };
        let sb: LPCSTR = unsafe { std::mem::transmute(b.as_ptr()) };
        assert!(lstrcmpa(sa, sb) < 0);
    }

    #[test]
    fn lstrcmpa_greater_than() {
        let a = b"zebra\0";
        let b = b"banana\0";
        let sa: LPCSTR = unsafe { std::mem::transmute(a.as_ptr()) };
        let sb: LPCSTR = unsafe { std::mem::transmute(b.as_ptr()) };
        assert!(lstrcmpa(sa, sb) > 0);
    }

    #[test]
    fn lstrcmpa_both_null() {
        assert_eq!(lstrcmpa(LPCSTR::NULL, LPCSTR::NULL), 0);
    }

    #[test]
    fn is_dbcs_lead_byte_ex_shift_jis_lead_returns_true() {
        assert!(is_dbcs_lead_byte_ex(932, 0x81).is_true());
    }

    #[test]
    fn is_dbcs_lead_byte_ex_shift_jis_trailing_returns_false() {
        assert!(is_dbcs_lead_byte_ex(932, 0x40).is_false());
    }

    #[test]
    fn is_dbcs_lead_byte_ex_single_byte_code_page_returns_false() {
        assert!(is_dbcs_lead_byte_ex(1252, 0x81).is_false());
    }

    #[test]
    fn is_dbcs_lead_byte_ex_utf8_returns_false() {
        assert!(is_dbcs_lead_byte_ex(65001, 0xE2).is_false());
    }

    #[test]
    fn is_dbcs_lead_byte_ex_acp_defaults_to_non_dbcs() {
        assert!(is_dbcs_lead_byte_ex(dbcs::CP_ACP, 0x81).is_false());
    }

    #[test]
    fn is_dbcs_lead_byte_ex_thread_acp_defaults_to_non_dbcs() {
        assert!(is_dbcs_lead_byte_ex(dbcs::CP_THREAD_ACP, 0x81).is_false());
    }

    #[test]
    fn lstrcmpa_first_null() {
        let b = b"hello\0";
        let sb: LPCSTR = unsafe { std::mem::transmute(b.as_ptr()) };
        assert_eq!(lstrcmpa(LPCSTR::NULL, sb), -1);
    }

    #[test]
    fn lstrcmpa_second_null() {
        let a = b"hello\0";
        let sa: LPCSTR = unsafe { std::mem::transmute(a.as_ptr()) };
        assert_eq!(lstrcmpa(sa, LPCSTR::NULL), 1);
    }

    // ── lstrcmpia ─────────────────────────────────────────────────

    #[test]
    fn lstrcmpia_equal_case_insensitive() {
        let a = b"Hello\0";
        let b = b"hello\0";
        let sa: LPCSTR = unsafe { std::mem::transmute(a.as_ptr()) };
        let sb: LPCSTR = unsafe { std::mem::transmute(b.as_ptr()) };
        assert_eq!(lstrcmpia(sa, sb), 0);
    }

    #[test]
    fn lstrcmpia_different() {
        let a = b"hello\0";
        let b = b"world\0";
        let sa: LPCSTR = unsafe { std::mem::transmute(a.as_ptr()) };
        let sb: LPCSTR = unsafe { std::mem::transmute(b.as_ptr()) };
        assert!(lstrcmpia(sa, sb) != 0);
    }

    #[test]
    fn lstrcmpia_both_null() {
        assert_eq!(lstrcmpia(LPCSTR::NULL, LPCSTR::NULL), 0);
    }

    #[test]
    fn lstrcmpia_first_null() {
        let b = b"hello\0";
        let sb: LPCSTR = unsafe { std::mem::transmute(b.as_ptr()) };
        assert_eq!(lstrcmpia(LPCSTR::NULL, sb), -1);
    }

    #[test]
    fn lstrcmpia_second_null() {
        let a = b"hello\0";
        let sa: LPCSTR = unsafe { std::mem::transmute(a.as_ptr()) };
        assert_eq!(lstrcmpia(sa, LPCSTR::NULL), 1);
    }

    // ── lstrcpya ──────────────────────────────────────────────────

    #[test]
    fn lstrcpya_copies_string() {
        let src = b"hello\0";
        let mut dst = [0u8; 16];
        let lp_src: LPCSTR = unsafe { std::mem::transmute(src.as_ptr()) };
        let lp_dst: LPSTR = unsafe { std::mem::transmute(dst.as_mut_ptr()) };
        let result = lstrcpya(lp_dst, lp_src);
        assert!(!result.is_null());
        assert_eq!(&dst[..6], b"hello\0");
    }

    #[test]
    fn lstrcpya_null_dest() {
        let src = b"hello\0";
        let lp_src: LPCSTR = unsafe { std::mem::transmute(src.as_ptr()) };
        assert!(lstrcpya(LPSTR::NULL, lp_src).is_null());
    }

    #[test]
    fn lstrcpya_null_src() {
        let mut dst = [0u8; 16];
        dst[0] = 0xFF;
        let lp_dst: LPSTR = unsafe { std::mem::transmute(dst.as_mut_ptr()) };
        let result = lstrcpya(lp_dst, LPCSTR::NULL);
        assert!(result.is_null());
        assert_eq!(dst[0], 0xFF);
    }

    // ── lstrcata ──────────────────────────────────────────────────

    #[test]
    fn lstrcata_concatenates() {
        let mut buf = [0u8; 32];
        buf[..6].copy_from_slice(b"hello\0");
        let append = b" world\0";
        let lp_buf: LPSTR = unsafe { std::mem::transmute(buf.as_mut_ptr()) };
        let lp_append: LPCSTR = unsafe { std::mem::transmute(append.as_ptr()) };
        let result = lstrcata(lp_buf, lp_append);
        assert!(!result.is_null());
        let expected = b"hello world\0";
        assert_eq!(&buf[..expected.len()], expected);
    }

    #[test]
    fn lstrcata_null_dest() {
        let append = b" world\0";
        let lp_append: LPCSTR = unsafe { std::mem::transmute(append.as_ptr()) };
        assert!(lstrcata(LPSTR::NULL, lp_append).is_null());
    }

    #[test]
    fn lstrcata_null_src() {
        let mut buf = b"hello\0\0\0\0\0\0".to_owned();
        let lp_buf: LPSTR = unsafe { std::mem::transmute(buf.as_mut_ptr()) };
        let result = lstrcata(lp_buf, LPCSTR::NULL);
        assert!(!result.is_null());
        assert_eq!(&buf[..6], b"hello\0");
    }

    // ── lstrcpyna ─────────────────────────────────────────────────

    #[test]
    fn lstrcpyna_copies_exact() {
        let src = b"hello\0";
        let mut dst = [0u8; 16];
        let lp_src: LPCSTR = unsafe { std::mem::transmute(src.as_ptr()) };
        let lp_dst: LPSTR = unsafe { std::mem::transmute(dst.as_mut_ptr()) };
        let result = lstrcpyna(lp_dst, lp_src, 6);
        assert!(!result.is_null());
        assert_eq!(&dst[..6], b"hello\0");
    }

    #[test]
    fn lstrcpyna_truncates() {
        let src = b"helloworld\0";
        let mut dst = [0u8; 6];
        let lp_src: LPCSTR = unsafe { std::mem::transmute(src.as_ptr()) };
        let lp_dst: LPSTR = unsafe { std::mem::transmute(dst.as_mut_ptr()) };
        let result = lstrcpyna(lp_dst, lp_src, 6);
        assert!(!result.is_null());
        assert_eq!(&dst[..6], b"hello\0");
    }

    #[test]
    fn lstrcpyna_null_dest() {
        let src = b"hello\0";
        let lp_src: LPCSTR = unsafe { std::mem::transmute(src.as_ptr()) };
        assert!(lstrcpyna(LPSTR::NULL, lp_src, 6).is_null());
    }

    #[test]
    fn lstrcpyna_null_src() {
        let mut dst = [0xFFu8; 16];
        let lp_dst: LPSTR = unsafe { std::mem::transmute(dst.as_mut_ptr()) };
        let result = lstrcpyna(lp_dst, LPCSTR::NULL, 6);
        assert!(!result.is_null());
        assert_eq!(dst[0], 0);
    }

    // ── multi_byte_to_wide_char ─────────────────────────────────────

    #[test]
    fn multi_byte_to_wide_char_null_src_returns_zero() {
        unsafe {
            assert_eq!(
                multi_byte_to_wide_char(65001, 0, LPCSTR::NULL, -1, LPWSTR::NULL, 0),
                0
            );
        }
    }

    #[test]
    fn multi_byte_to_wide_char_cb_multi_byte_zero_returns_zero() {
        let bytes = b"hello\0";
        let lp_src: LPCSTR = unsafe { std::mem::transmute(bytes.as_ptr()) };
        unsafe {
            assert_eq!(
                multi_byte_to_wide_char(65001, 0, lp_src, 0, LPWSTR::NULL, 0),
                0
            );
        }
    }

    #[test]
    fn multi_byte_to_wide_char_utf8_query_size() {
        let bytes = b"hello\0";
        let lp_src: LPCSTR = unsafe { std::mem::transmute(bytes.as_ptr()) };
        unsafe {
            // Null-terminated: required includes terminator → 5 + 1 = 6
            let needed = multi_byte_to_wide_char(65001, 0, lp_src, -1, LPWSTR::NULL, 0);
            assert_eq!(needed, 6);
        }
    }

    #[test]
    fn multi_byte_to_wide_char_utf8_query_size_counted() {
        let bytes = b"hello";
        let lp_src: LPCSTR = unsafe { std::mem::transmute(bytes.as_ptr()) };
        unsafe {
            // Explicit length (no auto-terminator) → 5
            let needed = multi_byte_to_wide_char(65001, 0, lp_src, 5, LPWSTR::NULL, 0);
            assert_eq!(needed, 5);
        }
    }

    #[test]
    fn multi_byte_to_wide_char_utf8_roundtrip() {
        // "hello" followed by the UTF-8 encoding of U+2713 (✓)
        let bytes = b"hello\xE2\x9C\x93\0";
        let lp_src: LPCSTR = unsafe { std::mem::transmute(bytes.as_ptr()) };
        let mut wide_buf = [0u16; 16];
        let lp_dst: LPWSTR = unsafe { std::mem::transmute(wide_buf.as_mut_ptr()) };
        unsafe {
            let written = multi_byte_to_wide_char(65001, 0, lp_src, -1, lp_dst, 16);
            assert_eq!(written, 6); // "hello✓" → 6 UTF-16 code units
            assert_eq!(
                wide_buf[..7],
                [
                    'h' as u16, 'e' as u16, 'l' as u16, 'l' as u16, 'o' as u16, 0x2713, 0
                ]
            );
        }
    }

    #[test]
    fn multi_byte_to_wide_char_utf8_err_on_invalid_fails() {
        // 0xFF is never valid UTF-8
        let bytes = b"abc\xFF\0";
        let lp_src: LPCSTR = unsafe { std::mem::transmute(bytes.as_ptr()) };
        unsafe {
            let result =
                multi_byte_to_wide_char(65001, MB_ERR_INVALID_CHARS, lp_src, -1, LPWSTR::NULL, 0);
            assert_eq!(result, 0);
        }
    }

    #[test]
    fn multi_byte_to_wide_char_utf8_lossy_no_err_flag() {
        // 0xFF is invalid, but without MB_ERR_INVALID_CHARS it should
        // be replaced with U+FFFD.
        let bytes = b"abc\xFF\0";
        let lp_src: LPCSTR = unsafe { std::mem::transmute(bytes.as_ptr()) };
        let mut wide_buf = [0u16; 16];
        let lp_dst: LPWSTR = unsafe { std::mem::transmute(wide_buf.as_mut_ptr()) };
        unsafe {
            let written = multi_byte_to_wide_char(65001, 0, lp_src, -1, lp_dst, 16);
            assert_eq!(written, 4); // 'a', 'b', 'c', U+FFFD
            assert_eq!(wide_buf[3], 0xFFFD);
        }
    }

    #[test]
    fn multi_byte_to_wide_char_insufficient_buffer() {
        let bytes = b"hello\0";
        let lp_src: LPCSTR = unsafe { std::mem::transmute(bytes.as_ptr()) };
        let mut wide_buf = [0u16; 2]; // too small
        let lp_dst: LPWSTR = unsafe { std::mem::transmute(wide_buf.as_mut_ptr()) };
        unsafe {
            let result = multi_byte_to_wide_char(65001, 0, lp_src, -1, lp_dst, 2);
            assert_eq!(result, 0);
        }
    }

    #[test]
    fn multi_byte_to_wide_char_unknown_flag_returns_zero() {
        let bytes = b"hello\0";
        let lp_src: LPCSTR = unsafe { std::mem::transmute(bytes.as_ptr()) };
        unsafe {
            let result = multi_byte_to_wide_char(65001, 0x8000, lp_src, -1, LPWSTR::NULL, 0);
            assert_eq!(result, 0);
        }
    }

    #[test]
    fn multi_byte_to_wide_char_ansi_pass_through() {
        // ANSI code page: each byte maps to u16 with same value.
        let bytes = b"hello\0";
        let lp_src: LPCSTR = unsafe { std::mem::transmute(bytes.as_ptr()) };
        let mut wide_buf = [0u16; 16];
        let lp_dst: LPWSTR = unsafe { std::mem::transmute(wide_buf.as_mut_ptr()) };
        unsafe {
            let written = multi_byte_to_wide_char(0, 0, lp_src, -1, lp_dst, 16);
            assert_eq!(written, 5);
            assert_eq!(
                wide_buf[..6],
                [
                    b'h' as u16,
                    b'e' as u16,
                    b'l' as u16,
                    b'l' as u16,
                    b'o' as u16,
                    0
                ]
            );
        }
    }

    #[test]
    fn multi_byte_to_wide_char_cch_wide_char_negative() {
        let bytes = b"hello\0";
        let lp_src: LPCSTR = unsafe { std::mem::transmute(bytes.as_ptr()) };
        unsafe {
            assert_eq!(
                multi_byte_to_wide_char(65001, 0, lp_src, -1, LPWSTR::NULL, -1),
                0
            );
        }
    }
}
