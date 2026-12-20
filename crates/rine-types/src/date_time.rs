#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[allow(non_snake_case)]
#[repr(C)]
pub struct SYSTEMTIME {
    pub wYear: u16,
    pub wMonth: u16,
    pub wDayOfWeek: u16,
    pub wDay: u16,
    pub wHour: u16,
    pub wMinute: u16,
    pub wSecond: u16,
    pub wMilliseconds: u16,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[allow(non_snake_case)]
#[repr(C)]
pub struct PSYSTEMTIME(*mut SYSTEMTIME);

impl PSYSTEMTIME {
    pub fn is_null(&self) -> bool {
        self.0.is_null()
    }
}

impl AsRef<SYSTEMTIME> for PSYSTEMTIME {
    fn as_ref(&self) -> &SYSTEMTIME {
        unsafe { &*self.0 }
    }
}

impl AsMut<SYSTEMTIME> for PSYSTEMTIME {
    fn as_mut(&mut self) -> &mut SYSTEMTIME {
        unsafe { &mut *self.0 }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[allow(non_snake_case)]
#[repr(C)]
pub struct LPSYSTEMTIME(*mut SYSTEMTIME);

impl LPSYSTEMTIME {
    /// The named seam: build the pointer from the raw pointer a wrapper slot carries.
    #[inline]
    pub const fn from_raw(pointer: *mut SYSTEMTIME) -> Self {
        Self(pointer)
    }

    /// The named seam: widen the pointer back out of the newtype.
    #[inline]
    pub const fn as_raw(self) -> *mut SYSTEMTIME {
        self.0
    }

    pub fn is_null(&self) -> bool {
        self.0.is_null()
    }
}

impl AsRef<SYSTEMTIME> for LPSYSTEMTIME {
    fn as_ref(&self) -> &SYSTEMTIME {
        unsafe { &*self.0 }
    }
}

impl AsMut<SYSTEMTIME> for LPSYSTEMTIME {
    fn as_mut(&mut self) -> &mut SYSTEMTIME {
        unsafe { &mut *self.0 }
    }
}

/// FILETIME — a 60-bit value in 100-nanosecond intervals since
/// 1601-01-01, spelled the way the Win32 struct spells itself.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[allow(non_snake_case)]
#[repr(C)]
pub struct FILETIME {
    pub dwLowDateTime: u32,
    pub dwHighDateTime: u32,
}

impl FILETIME {
    /// The whole 60-bit instant as one value: the high half beside the low.
    pub fn as_u64(self) -> u64 {
        (u64::from(self.dwHighDateTime)) << 32 | u64::from(self.dwLowDateTime)
    }

    /// Split one 100-nanosecond instant into the two halves the struct
    /// carries.
    pub const fn from_u64(instant: u64) -> Self {
        Self {
            dwLowDateTime: instant as u32,
            dwHighDateTime: (instant >> 32) as u32,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[allow(non_snake_case)]
#[repr(C)]
pub struct LPFILETIME(*mut FILETIME);

impl LPFILETIME {
    /// The named seam: build the pointer from the raw pointer a wrapper slot carries.
    #[inline]
    pub const fn from_raw(pointer: *mut FILETIME) -> Self {
        Self(pointer)
    }

    /// The named seam: widen the pointer back out of the newtype.
    #[inline]
    pub const fn as_raw(self) -> *mut FILETIME {
        self.0
    }

    pub fn is_null(&self) -> bool {
        self.0.is_null()
    }
}

impl AsRef<FILETIME> for LPFILETIME {
    fn as_ref(&self) -> &FILETIME {
        unsafe { &*self.0 }
    }
}

impl AsMut<FILETIME> for LPFILETIME {
    fn as_mut(&mut self) -> &mut FILETIME {
        unsafe { &mut *self.0 }
    }
}

/// LARGE_INTEGER — the Win32 union's 64-bit spelling carries its one
/// quad-part member. The union's other members size the same eight bytes;
/// rine's time exports answer through `QuadPart`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[allow(non_snake_case)]
#[repr(C)]
pub struct LARGE_INTEGER {
    pub QuadPart: i64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[allow(non_snake_case)]
#[repr(C)]
pub struct LPLARGE_INTEGER(*mut LARGE_INTEGER);

impl LPLARGE_INTEGER {
    /// The named seam: build the pointer from the raw pointer a wrapper slot carries.
    #[inline]
    pub const fn from_raw(pointer: *mut LARGE_INTEGER) -> Self {
        Self(pointer)
    }

    /// The named seam: widen the pointer back out of the newtype.
    #[inline]
    pub const fn as_raw(self) -> *mut LARGE_INTEGER {
        self.0
    }

    pub fn is_null(&self) -> bool {
        self.0.is_null()
    }
}

impl AsRef<LARGE_INTEGER> for LPLARGE_INTEGER {
    fn as_ref(&self) -> &LARGE_INTEGER {
        unsafe { &*self.0 }
    }
}

impl AsMut<LARGE_INTEGER> for LPLARGE_INTEGER {
    fn as_mut(&mut self) -> &mut LARGE_INTEGER {
        unsafe { &mut *self.0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filetime_splits_and_rejoins_its_halves() {
        for instant in [
            0,
            u32::MIN as u64,
            u32::MAX as u64,
            0x01E0_45F5_A500_0000, // 2009-06-15T00:00:00Z in FILETIME ticks
            u64::MAX,
        ] {
            let file = FILETIME::from_u64(instant);
            assert_eq!(file.as_u64(), instant);
            assert_eq!(file.dwLowDateTime, instant as u32);
            assert_eq!(file.dwHighDateTime, (instant >> 32) as u32);
        }
    }
}
