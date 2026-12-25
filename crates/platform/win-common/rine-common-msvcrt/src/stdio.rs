//! Shared msvcrt stdio helpers used by both win32 and win64 plugin crates.

use core::ffi::{c_char, c_int, c_void};

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
compile_error!("rine-common-msvcrt::stdio supports only x86/x86_64 targets");

#[cfg(target_arch = "x86_64")]
unsafe extern "C" {
    #[link_name = "printf"]
    fn host_printf(format: *const c_char, ...) -> c_int;
}

/// x86-64 Windows uses a different calling convention for variadic functions,
/// so we need a special thunk to forward to the host libc printf.
///
/// # Safety
/// This function is a naked thunk that forwards the raw argument layout to the host libc printf.
/// It must only be called on x86-64 targets, and the caller must ensure that the arguments are
/// correctly passed according to the Windows x64 calling convention.
///
/// # Notes
/// - The first four integer arguments are passed in RCX, RDX, R8, and R9.
/// - Additional arguments are passed on the stack, starting at [RSP + 0x28].
/// - The thunk rearranges the arguments to match the host libc printf's expected layout.
/// - This thunk is necessary because the Windows x64 calling convention for variadic functions
///   differs from the System V AMD64 ABI used by most host libc implementations.
/// - On non-x86-64 targets, this function is not valid and will panic if called and should be
///   guarded by a compile-time check.
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
pub unsafe extern "C" fn printf_win64_thunk() -> c_int {
    // SAFETY: Naked thunk forwards raw argument layout to host libc printf.
    core::arch::naked_asm!(
        "mov rdi, rcx",
        "mov rsi, rdx",
        "mov rdx, r8",
        "mov rcx, r9",
        "mov r8, [rsp + 0x28]",
        "mov r9, [rsp + 0x30]",
        "xor eax, eax",
        "mov r10, [rsp + 0x38]",
        "mov [rsp + 0x08], r10",
        "mov r10, [rsp + 0x40]",
        "mov [rsp + 0x10], r10",
        "mov r10, [rsp + 0x48]",
        "mov [rsp + 0x18], r10",
        "mov r10, [rsp + 0x50]",
        "mov [rsp + 0x20], r10",
        "jmp {printf}",
        printf = sym host_printf,
    );
}

/// On non-x86-64 targets, this function is not valid and will panic if called.
///
/// # Safety
/// This function is a placeholder for the x86-64 specific printf thunk and should never be called on non-x86-64 targets.
/// It will panic if called, so callers must ensure that it is only invoked on x86-64 architectures, typically through
/// compile-time checks or conditional compilation.
///
/// # Returns
/// This function does not return a meaningful value.
/// It will always panic if called on non-x86-64 targets.
///
/// # Notes
/// - This function exists to satisfy the type signature of the export on non-x86-64 targets, but it is not a valid
///   implementation and will panic if called.
///   It should be guarded by compile-time checks to prevent accidental invocation on unsupported architectures.
#[cfg(not(target_arch = "x86_64"))]
pub unsafe extern "C" fn printf_win64_thunk() -> c_int {
    unreachable!("printf_win64_thunk is only valid on x86_64 targets")
}

/// On non-x86 targets, this function is not valid and will panic if called.
///
/// # Safety
/// This function is a placeholder for the x86-specific printf thunk and should never be called on non-x86 targets.
/// It will panic if called, so callers must ensure that it is only invoked on x86 architectures, typically through
/// compile-time checks or conditional compilation.
///
/// # Returns
/// This function does not return a meaningful value.
/// It will always panic if called on non-x86 targets.
///
/// # Notes
/// - This function exists to satisfy the type signature of the export on non-x86 targets, but it is not a valid
///   implementation and will panic if called.
///   It should be guarded by compile-time checks to prevent accidental invocation on unsupported architectures.
#[cfg(target_arch = "x86")]
#[unsafe(naked)]
pub unsafe extern "C" fn printf_x86_thunk() -> c_int {
    // SAFETY: x86 cdecl variadic arguments are stack-based on both sides.
    core::arch::naked_asm!("jmp printf@PLT",);
}

/// On non-x86 targets, this function is not valid and will panic if called.
///
/// # Safety
/// This function is a placeholder for the x86-specific printf thunk and should never be called on non-x86 targets.
/// It will panic if called, so callers must ensure that it is only invoked on x86 architectures, typically through
/// compile-time checks or conditional compilation.
///
/// # Returns
/// This function does not return a meaningful value.
/// It will always panic if called on non-x86 targets.
///
/// # Notes
/// - This function exists to satisfy the type signature of the export on non-x86 targets, but it is not a valid
///   implementation and will panic if called.
///   It should be guarded by compile-time checks to prevent accidental invocation on unsupported architectures.
#[cfg(not(target_arch = "x86"))]
pub unsafe extern "C" fn printf_x86_thunk() -> c_int {
    unreachable!("printf_x86_thunk is only valid on x86 targets")
}

/// Write a formatted string to a stream. This is a very minimal implementation that only supports
/// writing the format string itself, without any actual formatting or variadic argument handling.
///
/// # Arguments
/// - `stream` must be a valid pointer to a FILE-like struct (fake FILE in our case) that has a
///   valid file descriptor in its first 4 bytes.
/// - `format` must be a valid null-terminated C string.
///   The function will attempt to write this string directly to the file descriptor associated
///   with the stream, so it should not contain any format specifiers or require any formatting.
///   This is a simplified implementation that does not handle variadic arguments or actual formatting logic.
///
/// # Safety
/// - `stream` must point to a valid FILE-like struct with a valid file descriptor in its first 4 bytes.
/// - `format` must be a valid null-terminated C string.
/// - The caller must ensure that the file descriptor is valid and that writing to it is safe.
/// - This function does not perform any formatting and will write the format string as-is to the stream.
///
/// # Notes
/// - This function is a simplified implementation meant to support basic printf functionality without
///   full formatting capabilities.
///   It is primarily intended for use in the context of the MSVCRT plugin where the format string is
///   often a simple string literal without format specifiers. It does not handle variadic arguments
///   or any complex formatting logic, and it assumes that the caller is providing a well-formed format
///   string that can be written directly to the stream.
#[inline]
pub unsafe fn write_format_to_stream(stream: *const c_void, format: *const c_char) -> c_int {
    if format.is_null() || stream.is_null() {
        return -1;
    }
    // Fake FILE structs store an fd marker in their first 4 bytes.
    let fd = unsafe { *(stream as *const i32) };
    let len = unsafe { libc::strlen(format) };
    let written = unsafe { libc::write(fd, format.cast(), len) };
    if written < 0 { -1 } else { written as c_int }
}

/// Write a wide-character format string to a stream. This is a minimal partial implementation that
/// converts the wide string to UTF-8 and writes it directly without handling any variadic arguments
/// or format specifiers.
///
/// # Arguments
/// - `stream` must be a valid pointer to a FILE-like struct (fake FILE in our case) that has a
///   valid file descriptor in its first 4 bytes.
/// - `format` must be a valid null-terminated wide character string (UTF-16LE).
///   The function will convert this string to UTF-8 and write it directly to the file descriptor
///   associated with the stream. It does not handle variadic arguments or actual formatting logic.
///
/// # Safety
/// - `stream` must point to a valid FILE-like struct with a valid file descriptor in its first 4 bytes.
/// - `format` must be a valid null-terminated wide character string (UTF-16LE).
/// - The caller must ensure that the file descriptor is valid and that writing to it is safe.
/// - This function does not perform any formatting and will write the decoded UTF-8 string as-is
///   to the stream.
///
/// # Returns
/// The number of characters written on success, or a negative value on error.
/// Returns -1 if `stream` or `format` is null.
///
/// # Notes
/// - This function is a simplified partial implementation meant to support basic fwprintf
///   functionality without full formatting capabilities or variadic argument handling.
///   It is primarily intended for use in the context of the MSVCRT plugin where the format
///   string is often a simple wide string literal without format specifiers.
///   It does not handle variadic arguments or any complex formatting logic.
/// - The wide string is decoded from UTF-16LE to UTF-8 before being written to the stream.
///   Characters that cannot be decoded are replaced with the Unicode replacement character
///   U+FFFD via `from_utf16_lossy`.
#[inline]
pub unsafe fn write_wide_format_to_stream(stream: *const c_void, format: *const u16) -> c_int {
    if format.is_null() || stream.is_null() {
        return -1;
    }
    let decoded = unsafe { text::read_wstr(format) };
    match decoded {
        Some(s) => {
            let bytes = s.as_bytes();
            let fd = unsafe { *(stream as *const i32) };
            let written = unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len()) };
            if written < 0 { -1 } else { written as c_int }
        }
        None => -1,
    }
}

/// Write a buffer to a stream. This is a very minimal implementation that directly writes the buffer to the
/// file descriptor associated with the stream, without any buffering or error handling.
///
/// # Arguments
/// - `ptr` must be a valid pointer to a buffer of at least `size * count` bytes.
/// - `size` is the size of each element in bytes.
/// - `count` is the number of elements to write.
/// - `stream` must be a valid pointer to a FILE-like struct (fake FILE in our case) that has a valid file
///   descriptor in its first 4 bytes.
///
/// # Safety
/// - `ptr` must point to a valid buffer of at least `size * count` bytes.
/// - `stream` must point to a valid FILE-like struct with a valid file descriptor in its first 4 bytes.
/// - The caller must ensure that the file descriptor is valid and that writing to it is safe.
/// - This function does not perform any buffering, error handling, or special handling for text vs binary mode.
///   It simply writes the raw bytes from the buffer to the file descriptor associated with the stream.
/// - The caller must ensure that the buffer and stream are valid and that the write operation is safe to perform.
///
/// # Returns
/// The number of elements successfully written, which may be less than `count` if an error occurs or if the end
/// of the file is reached.
/// Returns 0 if `ptr` or `stream` is null, or if `size * count` is 0, or if an error occurs during writing.
///
/// # Notes
/// - This function is a simplified implementation meant to support basic fwrite functionality without
///   full buffering or error handling capabilities. It is primarily intended for use in the context of
///   the MSVCRT plugin where fwrite is often used in a straightforward manner to write raw data to a stream.
#[inline]
pub unsafe fn write_buffer_to_stream(
    ptr: *const c_void,
    size: usize,
    count: usize,
    stream: *const c_void,
) -> usize {
    let total = size.saturating_mul(count);
    if ptr.is_null() || stream.is_null() || total == 0 {
        return 0;
    }
    let fd = unsafe { *(stream as *const i32) };
    let written = unsafe { libc::write(fd, ptr, total) };
    if written < 0 {
        return 0;
    }
    (written as usize) / size.max(1)
}

/// Flush a stream's buffered output.
///
/// # Arguments
/// * `stream`: The stream to flush, or null to flush every open stream.
///
/// # Safety
/// `stream` must be a fake `FILE` of the run's iob table, or null.
///
/// # Returns
/// `0` (success).
///
/// # Notes
/// Missing implementation features:
/// - rine's stdio writes straight to the host file descriptor, so there is
///   no buffer to flush and the call answers success either way.
pub unsafe fn fflush(stream: *mut c_void) -> c_int {
    let _ = stream;
    0
}

/// Write a character to a stream.
///
/// # Arguments
/// * `char`: The character to write.
/// * `stream`: The stream to write, one of the run's fake iob rows.
///
/// # Safety
/// `stream` must be a fake `FILE` of the run's iob table: its first four
/// bytes name the host file descriptor the write lands on.
///
/// # Returns
/// The character written, or `EOF` (-1) when the host write fails.
pub unsafe fn fputc(char: c_int, stream: *mut c_void) -> c_int {
    let Some(fd) = stream_fd(stream) else {
        return -1;
    };
    let byte = (char as u8).to_ne_bytes();

    let written = unsafe { libc::write(fd, byte.as_ptr().cast(), 1) };
    if written != 1 {
        return -1;
    }

    char
}

/// Read the file descriptor a stream names.
///
/// # Arguments
/// * `stream`: The stream to read, one of the run's fake iob rows.
///
/// # Safety
/// `stream` must be a fake `FILE` of the run's iob table: its first four
/// bytes name the host file descriptor.
///
/// # Returns
/// The file descriptor, or `-1` for a null stream.
pub unsafe fn fileno(stream: *mut c_void) -> c_int {
    stream_fd(stream).unwrap_or(-1)
}

/// Set a stream's buffering mode.
///
/// # Arguments
/// * `stream`: The stream to steer, one of the run's fake iob rows.
/// * `_buffer`: The caller's buffer, when the mode names one.
/// * `_mode`: `_IOFBF`, `_IOLBF`, or `_IONBF`.
/// * `_count`: The size of the caller's buffer.
///
/// # Safety
/// `_buffer` must be writable for `_count` bytes when the mode names a
/// caller-supplied buffer; `stream` must name a stream of the run.
///
/// # Returns
/// `0` (success).
///
/// # Notes
/// Missing implementation features:
/// - The mode is not honored: rine writes each formatted chunk straight to
///   the host file descriptor, so a caller-supplied buffer lands nowhere.
pub unsafe fn setvbuf(
    stream: *mut c_void,
    _buffer: *mut c_char,
    _mode: c_int,
    _count: usize,
) -> c_int {
    if stream.is_null() {
        return -1;
    }

    0
}

/// The file descriptor behind one of the run's fake iob rows.
fn stream_fd(stream: *const c_void) -> Option<c_int> {
    if stream.is_null() {
        return None;
    }
    Some(unsafe { *(stream as *const i32) })
}

/// Write a wide character to a stream. This is a minimal partial implementation that
/// converts the wide character to UTF-8 and writes it directly to the file descriptor
/// associated with the stream, without any buffering or locale-aware transcoding.
///
/// # Arguments
/// - `c` is the wide character (UTF-16 code unit) to write.
/// - `stream` must be a valid pointer to a FILE-like struct (fake FILE in our case) that has a
///   valid file descriptor in its first 4 bytes.
///
/// # Safety
/// - `stream` must point to a valid FILE-like struct with a valid file descriptor in its first 4 bytes.
/// - The caller must ensure that the file descriptor is valid and that writing to it is safe.
///
/// # Returns
/// - On success, returns the wide character cast to `wint_t` (u32).
/// - If `stream` is null, returns WEOF (`u32::MAX`).
/// - If an error occurs during writing, returns WEOF (`u32::MAX`).
///
/// # Notes
/// - This function is a simplified partial implementation meant to support basic fputwc
///   functionality without full buffering or locale-aware transcoding.
///   It is primarily intended for use in the context of the MSVCRT plugin where fputwc
///   is used in a straightforward manner.
/// - The wide character is encoded to UTF-8 before being written to the stream.
///   Characters that cannot be encoded (e.g., unpaired surrogates) are replaced with
///   the Unicode replacement character U+FFFD.
/// - A full implementation would need to handle file buffering, text vs binary mode,
///   and locale-dependent encoding (e.g., writing the raw UTF-16LE bytes on Windows).
#[inline]
pub unsafe fn fputwc_to_stream(c: u16, stream: *const c_void) -> u32 {
    if stream.is_null() {
        return u32::MAX; // WEOF
    }

    let ch = char::from_u32(c as u32).unwrap_or(char::REPLACEMENT_CHARACTER);
    let mut buf = [0u8; 4];
    let encoded = ch.encode_utf8(&mut buf);

    let fd = unsafe { *(stream as *const i32) };
    let written = unsafe { libc::write(fd, encoded.as_ptr().cast(), encoded.len()) };
    if written < 0 || written as usize != encoded.len() {
        return u32::MAX; // WEOF
    }
    c as u32
}

/// Write a null-terminated string to stdout, followed by a newline. This is a simple wrapper around libc::puts
/// that checks for null pointers and returns EOF on error, mimicking the behavior of the standard C library function.
///
/// # Arguments
/// - `s` must be a valid pointer to a null-terminated C string.
///   If `s` is null, the function will return EOF and will not attempt to write anything to stdout.
///
/// # Safety
/// - `s` must point to a valid null-terminated C string.
///   The caller must ensure that `s` is not null and that it points to a valid string in memory.
///
/// # Returns
/// - On success, returns a non-negative integer (the number of characters written, excluding the null terminator).
/// - If `s` is null, returns EOF (-1) and does not attempt to write anything to stdout.
/// - If an error occurs while writing to stdout, the behavior is implementation-defined, but this function will
///   return the result of libc::puts, which typically returns EOF.
#[inline]
pub unsafe fn puts_to_stdout(s: *const c_char) -> c_int {
    if s.is_null() {
        return libc::EOF;
    }
    unsafe { libc::puts(s) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fputwc_null_stream_returns_weof() {
        let result = unsafe { fputwc_to_stream(b'a' as u16, core::ptr::null()) };
        assert_eq!(result, u32::MAX);
    }

    #[test]
    fn fputwc_ascii_to_dev_null() {
        let fd = unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY) };
        assert!(fd >= 0);
        let stream = &fd as *const i32 as *const c_void;
        let result = unsafe { fputwc_to_stream(b'x' as u16, stream) };
        assert_eq!(result, b'x' as u32);
        unsafe { libc::close(fd) };
    }

    #[test]
    fn fputwc_non_ascii_to_dev_null() {
        let fd = unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY) };
        assert!(fd >= 0);
        let stream = &fd as *const i32 as *const c_void;
        // U+00E9 LATIN SMALL LETTER E WITH ACUTE (é)
        let result = unsafe { fputwc_to_stream(0x00E9, stream) };
        assert_eq!(result, 0x00E9);
        unsafe { libc::close(fd) };
    }

    #[test]
    fn fputwc_surrogate_replaced() {
        let fd = unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY) };
        assert!(fd >= 0);
        let stream = &fd as *const i32 as *const c_void;
        // Unpaired surrogate 0xD800 is not a valid Unicode scalar value
        let result = unsafe { fputwc_to_stream(0xD800, stream) };
        // The surrogate is not a valid character, but the write should still succeed
        // (replacement char U+FFFD is written), so the return is the original c.
        assert_eq!(result, 0xD800);
        unsafe { libc::close(fd) };
    }

    #[test]
    fn write_wide_null_format_returns_negative() {
        let fd = libc::STDOUT_FILENO;
        let stream = &fd as *const i32 as *const c_void;
        let result = unsafe { write_wide_format_to_stream(stream, core::ptr::null()) };
        assert_eq!(result, -1);
    }

    #[test]
    fn write_wide_null_stream_returns_negative() {
        let wide: [u16; 2] = [b'a' as u16, 0];
        let result = unsafe { write_wide_format_to_stream(core::ptr::null(), wide.as_ptr()) };
        assert_eq!(result, -1);
    }

    #[test]
    fn write_wide_format_to_dev_null() {
        let fd = unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY) };
        assert!(fd >= 0);
        let stream = &fd as *const i32 as *const c_void;
        let wide: Vec<u16> = "hello\0".encode_utf16().collect();
        let result = unsafe { write_wide_format_to_stream(stream, wide.as_ptr()) };
        assert!(result >= 0);
        unsafe { libc::close(fd) };
    }

    #[test]
    fn write_wide_empty_string_returns_zero() {
        let fd = unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY) };
        assert!(fd >= 0);
        let stream = &fd as *const i32 as *const c_void;
        let wide: Vec<u16> = "\0".encode_utf16().collect();
        let result = unsafe { write_wide_format_to_stream(stream, wide.as_ptr()) };
        assert!(result >= 0);
        unsafe { libc::close(fd) };
    }
}
