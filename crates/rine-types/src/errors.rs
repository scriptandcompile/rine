//! Windows error codes and NTSTATUS values used by rine DLL implementations.

/// NTSTATUS — 32-bit status code returned by NT kernel functions.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct NtStatus(pub u32);

impl NtStatus {
    pub const SUCCESS: Self = Self(0x0000_0000);
    pub const INVALID_HANDLE: Self = Self(0xC000_0008);
    pub const INVALID_PARAMETER: Self = Self(0xC000_000D);
    pub const NOT_IMPLEMENTED: Self = Self(0xC000_0002);
    pub const OBJECT_NAME_NOT_FOUND: Self = Self(0xC000_0034);
    pub const OBJECT_NAME_INVALID: Self = Self(0xC000_0033);
    pub const OBJECT_PATH_NOT_FOUND: Self = Self(0xC000_003A);
    pub const ACCESS_DENIED: Self = Self(0xC000_0022);
    pub const NO_MORE_FILES: Self = Self(0x8000_0006);
    pub const END_OF_FILE: Self = Self(0xC000_0011);
    pub const NO_SUCH_FILE: Self = Self(0xC000_000F);

    #[inline]
    pub const fn is_success(self) -> bool {
        (self.0 as i32) >= 0
    }
}

impl core::fmt::Debug for NtStatus {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "NTSTATUS({:#010x})", self.0)
    }
}

/// Win32 BOOL — 0 means FALSE, non-zero means TRUE.
///
/// Represented as a `#[repr(transparent)]` i32 wrapper rather than an
/// enum so that any value received from PE code is valid (Windows only
/// guarantees FALSE == 0; any non-zero value is truthy).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct BOOL(pub i32);

impl BOOL {
    pub const FALSE: Self = Self(0);
    pub const TRUE: Self = Self(1);

    /// Windows-style truth check: anything non-zero is truthy.
    #[inline]
    pub const fn is_true(self) -> bool {
        self.0 != 0
    }

    /// Windows-style falsity check: only zero is false.
    pub const fn is_false(self) -> bool {
        self.0 == 0
    }

    /// Get the raw i32 value of this BOOL, which may be any value where 0 is false and non-zero is true.
    pub const fn as_i32(self) -> i32 {
        self.0
    }

    /// The raw i32 behind this BOOL, spelled like the `as_raw` seam of the
    /// handle newtypes, so a recording wrapper widens a BOOL return the
    /// same way it widens any other named seam.
    #[inline]
    pub const fn as_raw(self) -> i32 {
        self.0
    }

    /// Build a BOOL from the raw i32 a guest slot carries, spelled like the
    /// `from_raw` seam of the handle newtypes, so a recording wrapper builds
    /// a BOOL parameter the way it builds any other named seam.
    #[inline]
    pub const fn from_raw(value: i32) -> Self {
        Self(value)
    }
}

impl From<bool> for BOOL {
    #[inline]
    fn from(value: bool) -> Self {
        if value { BOOL::TRUE } else { BOOL::FALSE }
    }
}

impl core::fmt::Debug for BOOL {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.0 {
            0 => f.write_str("FALSE"),
            1 => f.write_str("TRUE"),
            other => write!(f, "BOOL({other})"),
        }
    }
}

// Win32 error codes (GetLastError / SetLastError values).
pub const ERROR_SUCCESS: u32 = 0;
pub const ERROR_FILE_NOT_FOUND: u32 = 2;
pub const ERROR_PATH_NOT_FOUND: u32 = 3;
pub const ERROR_ACCESS_DENIED: u32 = 5;
/// `ERROR_GEN_FAILURE`, which a thread's ended answers where Windows no
/// longer reaches its context.
pub const ERROR_GEN_FAILURE: u32 = 31;
pub const ERROR_INVALID_HANDLE: u32 = 6;
pub const ERROR_NOT_SUPPORTED: u32 = 50;
pub const ERROR_NO_MORE_FILES: u32 = 18;
pub const ERROR_INVALID_PRIORITY: u32 = 1060;
pub const ERROR_BAD_FORMAT: u32 = 199;
pub const ERROR_MOD_NOT_FOUND: u32 = 126;
pub const ERROR_PROC_NOT_FOUND: u32 = 127;
pub const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;
pub const ERROR_ALREADY_EXISTS: u32 = 183;
pub const ERROR_INVALID_PARAMETER: u32 = 87;
pub const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
pub const ERROR_INVALID_FLAGS: u32 = 1004;
pub const ERROR_NOACCESS: u32 = 998;
pub const ERROR_IO_PENDING: u32 = 997;
pub const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
