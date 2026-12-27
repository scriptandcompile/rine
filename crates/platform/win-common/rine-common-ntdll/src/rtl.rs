use rine_types::os::{
    OsVersionInfoExW, OsVersionInfoW, SIZEOF_OSVERSIONINFOEXW, SIZEOF_OSVERSIONINFOW, get_version,
};
use rine_types::strings::UnicodeString;
use text::wstr_unit_len;

/// The wine launcher's server-call entry point, named so that the vendored
/// wine test framework's `running_under_wine` probe — which asks whether
/// `ntdll.dll` exports `wine_server_call` — recognises rine's ntdll.
///
/// rine answers no wine server request protocol, so a call answers no
/// reply buffer; the probe reads the name alone.
///
/// # Arguments
/// * `attr`: wine's server-request vector, unread here.
///
/// # Safety
/// `attr`, when given, names memory the caller keeps alive.
///
/// # Returns
/// A null reply pointer — rine answers no server request.
pub fn wine_server_call(_attr: *mut u8) -> *mut u8 {
    core::ptr::null_mut()
}

/// The wine launcher's version-string entry point, named beside
/// `wine_server_call` for consumers that read the version when the
/// server-call probe recognises wine.
///
/// # Returns
/// A pointer into the static, null-terminated version string rine
/// answers with.
pub fn wine_get_version() -> *const i8 {
    static VERSION: [u8; 23] = *b"rine (wine-compatible)\0";
    VERSION.as_ptr() as *const i8
}

/// Initialize a `UNICODE_STRING` structure with the given source string.
///
/// # Arguments
/// * `destination_string`: pointer to the `UNICODE_STRING` structure to initialize.
/// * `source_string`: pointer to a null-terminated wide string (PCWSTR) referenced by the `UNICODE_STRING`.
///
/// # Safety
/// All pointer parameters must be valid.
/// The `destination_string` must point to a valid `UNICODE_STRING` structure, and `source_string` must point
/// to a valid null-terminated wide string.
pub unsafe fn rtl_init_unicode_string(
    destination_string: *mut UnicodeString,
    source_string: *const u16,
) {
    if destination_string.is_null() {
        return;
    }

    if source_string.is_null() {
        unsafe {
            (*destination_string).length = 0;
            (*destination_string).maximum_length = 0;
            (*destination_string).buffer = core::ptr::null_mut();
        }
        return;
    }

    let source_units = unsafe { wstr_unit_len(source_string).unwrap_or(0) };
    let unit_size = core::mem::size_of::<u16>();

    let byte_len = source_units
        .saturating_mul(unit_size)
        .min(u16::MAX as usize) as u16;
    let max_byte_len = (usize::from(byte_len) + unit_size).min(u16::MAX as usize) as u16;

    unsafe {
        (*destination_string).length = byte_len;
        (*destination_string).maximum_length = max_byte_len;
        (*destination_string).buffer = source_string.cast_mut();
    }
}

/// Fill an `OSVERSIONINFOEXW` with the current (spoofed) Windows version.
/// Unlike `GetVersionEx` this function is not subject to application compatibility shims.
///
/// # Arguments
/// * `info`: pointer to a writable `OSVERSIONINFOW` or `OSVERSIONINFOEXW` structure with
///   `dwOSVersionInfoSize` set correctly.
///
/// # Safety
/// `info` must point to a writable `OSVERSIONINFOW` or `OSVERSIONINFOEXW`
/// with `dwOSVersionInfoSize` set correctly.
///
/// # Returns
/// `STATUS_SUCCESS` (0) on success. `STATUS_INVALID_PARAMETER` (0xC000_000D) if `info` is null or has an unexpected size.
///
/// # Notes
/// This function fills the provided structure with a spoofed Windows version, which can be configured
/// via environment variables. The version information is logged for debugging purposes.
pub unsafe fn rtl_get_version(info: *mut OsVersionInfoW) -> u32 {
    if info.is_null() {
        return 0xC000_000D; // STATUS_INVALID_PARAMETER
    }

    let ver = get_version();
    let size = unsafe { (*info).os_version_info_size };

    match size {
        SIZEOF_OSVERSIONINFOW => {
            tracing::debug!(
                "RtlGetVersion: {}.{}.{} (OSVERSIONINFOW)",
                ver.major,
                ver.minor,
                ver.build
            );
            unsafe { ver.fill_w(info) };
        }
        SIZEOF_OSVERSIONINFOEXW | 0 => {
            // Size 0 is accepted by some callers; treat as Ex.
            tracing::debug!(
                "RtlGetVersion: {}.{}.{} SP{}.{} (OSVERSIONINFOEXW)",
                ver.major,
                ver.minor,
                ver.build,
                ver.service_pack_major,
                ver.service_pack_minor
            );
            let ex = info.cast::<OsVersionInfoExW>();
            unsafe {
                (*ex).os_version_info_size = SIZEOF_OSVERSIONINFOEXW;
                ver.fill_ex_w(ex);
            }
        }
        _ => {
            tracing::warn!("RtlGetVersion: unexpected size {size}");
            return 0xC000_000D; // STATUS_INVALID_PARAMETER
        }
    }

    0 // STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use rine_types::os::{VER_NT_WORKSTATION, VER_PLATFORM_WIN32_NT, VER_SUITE_SINGLEUSERTS};

    #[test]
    fn rtl_get_version_with_osversioninfow() {
        let mut info = OsVersionInfoW {
            os_version_info_size: SIZEOF_OSVERSIONINFOW,
            major_version: 0,
            minor_version: 0,
            build_number: 0,
            platform_id: 0,
            csd_version: [0u16; 128],
        };
        let ret = unsafe { rtl_get_version(&mut info) };
        assert_eq!(ret, 0); // STATUS_SUCCESS
        assert_eq!(info.major_version, 10);
        assert_eq!(info.minor_version, 0);
        assert_eq!(info.build_number, 22631);
        assert_eq!(info.platform_id, VER_PLATFORM_WIN32_NT);
    }

    #[test]
    fn rtl_get_version_with_osversioninfoexw() {
        let mut info = OsVersionInfoExW {
            os_version_info_size: SIZEOF_OSVERSIONINFOEXW,
            major_version: 0,
            minor_version: 0,
            build_number: 0,
            platform_id: 0,
            csd_version: [0u16; 128],
            service_pack_major: 0xFFFF,
            service_pack_minor: 0xFFFF,
            suite_mask: 0,
            product_type: 0,
            reserved: 0xFF,
        };
        let ret =
            unsafe { rtl_get_version(core::ptr::addr_of_mut!(info).cast::<OsVersionInfoW>()) };
        assert_eq!(ret, 0);
        assert_eq!(info.major_version, 10);
        assert_eq!(info.minor_version, 0);
        assert_eq!(info.build_number, 22631);
        assert_eq!(info.platform_id, VER_PLATFORM_WIN32_NT);
        assert_eq!(info.service_pack_major, 0);
        assert_eq!(info.service_pack_minor, 0);
        assert_eq!(info.suite_mask, VER_SUITE_SINGLEUSERTS);
        assert_eq!(info.product_type, VER_NT_WORKSTATION);
        assert_eq!(info.reserved, 0);
    }

    #[test]
    fn rtl_get_version_zero_size_treated_as_ex() {
        let mut info = OsVersionInfoExW {
            os_version_info_size: 0,
            major_version: 0,
            minor_version: 0,
            build_number: 0,
            platform_id: 0,
            csd_version: [0u16; 128],
            service_pack_major: 0xFFFF,
            service_pack_minor: 0xFFFF,
            suite_mask: 0,
            product_type: 0,
            reserved: 0xFF,
        };
        let ret =
            unsafe { rtl_get_version(core::ptr::addr_of_mut!(info).cast::<OsVersionInfoW>()) };
        assert_eq!(ret, 0);
        assert_eq!(info.os_version_info_size, SIZEOF_OSVERSIONINFOEXW);
        assert_eq!(info.major_version, 10);
        assert_eq!(info.service_pack_major, 0);
    }

    #[test]
    fn rtl_get_version_null_returns_invalid_parameter() {
        let ret = unsafe { rtl_get_version(core::ptr::null_mut()) };
        assert_eq!(ret, 0xC000_000D); // STATUS_INVALID_PARAMETER
    }

    #[test]
    fn rtl_get_version_invalid_size_returns_invalid_parameter() {
        let mut info = OsVersionInfoW {
            os_version_info_size: 0xDEAD,
            major_version: 0,
            minor_version: 0,
            build_number: 0,
            platform_id: 0,
            csd_version: [0u16; 128],
        };
        let ret = unsafe { rtl_get_version(&mut info) };
        assert_eq!(ret, 0xC000_000D);
    }

    #[test]
    fn init_with_valid_string() {
        let wide: Vec<u16> = "Hello\0".encode_utf16().collect();
        let mut us = UnicodeString::empty();
        unsafe {
            rtl_init_unicode_string(&mut us, wide.as_ptr());
        }
        assert_eq!(us.length, 10); // "Hello" = 10 bytes
        assert_eq!(us.maximum_length, 12); // 10 + 2 (one extra u16)
        assert_eq!(us.buffer, wide.as_ptr() as *mut u16);
    }

    #[test]
    fn init_with_empty_string() {
        let wide: Vec<u16> = "\0".encode_utf16().collect();
        let mut us = UnicodeString::empty();
        unsafe {
            rtl_init_unicode_string(&mut us, wide.as_ptr());
        }
        assert_eq!(us.length, 0);
        assert_eq!(us.maximum_length, 2); // 0 + 2
    }

    #[test]
    fn init_with_null_destination() {
        let wide: Vec<u16> = "test\0".encode_utf16().collect();
        unsafe {
            rtl_init_unicode_string(core::ptr::null_mut(), wide.as_ptr());
        }
        // no crash = success
    }

    #[test]
    fn init_with_null_source_sets_empty() {
        let mut us = UnicodeString {
            length: 0xFFFF,
            maximum_length: 0xFFFF,
            buffer: core::ptr::null_mut(),
        };
        unsafe {
            rtl_init_unicode_string(&mut us, core::ptr::null());
        }
        assert_eq!(us.length, 0);
        assert_eq!(us.maximum_length, 0);
        assert!(us.buffer.is_null());
    }
}
