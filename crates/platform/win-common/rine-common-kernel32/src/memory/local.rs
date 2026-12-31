use rine_types::errors::BOOL;
use rine_types::handles::HLOCAL;

use super::heap::{HEAP_ZERO_MEMORY, default_heap, heap_alloc, heap_free, heap_realloc};

/// Combines `LMEM_MOVEABLE` and `LMEM_ZEROINIT` for LocalAlloc.
pub const LHND: u32 = 0x00000042; // LMEM_MOVEABLE | LMEM_ZEROINIT
/// Allocates fixed memory.
/// The return value is a pointer to the allocated memory block. This value is not a handle and cannot be used with `LocalLock`.
pub const LMEM_FIXED: u32 = 0x00000000;
/// Allocates movable memory.
/// Movable memory is allocated as a global handle that can be locked and unlocked to obtain a pointer to the memory.
/// The return value is a handle to the memory object, which can be used with `LocalLock` to get a pointer to the memory.
/// The value cannot be combined with `LMEM_FIXED`.
pub const LMEM_MOVEABLE: u32 = 0x00000002;
/// Initializes memory to zero.
pub const LMEM_ZEROINIT: u32 = 0x00000040;
/// Combines `LMEM_FIXED` and `LMEM_ZEROINIT` for LocalAlloc.
pub const LPTR: u32 = LMEM_FIXED | LMEM_ZEROINIT;
/// Same as `LMEM_MOVEABLE`.
pub const NONZEROLHND: u32 = 0x00000002; // LMEM_MOVEABLE
/// Same as `LMEM_FIXED`.
pub const NONZEROLPTR: u32 = 0x00000000; // LMEM_FIXED

/// Obsolete flag that is ignored by the system.
/// It was originally used to indicate that the memory could be discarded when no longer needed,
/// but this behavior is not implemented in modern Windows versions.
pub const LMEM_DISCARDABLE: u32 = 0x00000010;
/// Obsolete flag that is ignored by the system.
/// It was originally used to indicate that the memory should not be moved,
/// but this behavior is not implemented in modern Windows versions.
pub const LMEM_NOCOMPACT: u32 = 0x00000080;
/// Obsolete flag that is ignored by the system.
/// It was originally used to indicate that the memory should not be discarded,
/// but this behavior is not implemented in modern Windows versions.
pub const LMEM_NODISCARD: u32 = 0x00000020;

/// Allocates a block of memory from the default process heap.
///
/// # Arguments
/// * `uflags` - Allocation options. Supported flags:
///   - `LMEM_FIXED` (0x00000000): Allocates fixed memory.
///     The return value is a pointer to the allocated memory block.
///     This value is not a handle and cannot be used with `LocalLock`.
///   - `LMEM_MOVEABLE` (0x00000002): Allocates movable memory.
///     Movable memory is allocated as a global handle that can be locked and unlocked to obtain a pointer to the memory.
///     The return value is a handle to the allocated memory block.
///   - `LMEM_ZEROINIT` (0x00000040): Initializes memory to zero.
/// * `size` - The number of bytes to allocate.
///   If this parameter is zero, the function allocates the minimum possible size (1 byte).
///
///
/// # Safety
/// The caller is responsible for ensuring that the allocated memory is freed using `LocalFree` when it is no longer needed.
/// Failure to do so may result in memory leaks or other undefined behavior. Additionally, the caller must ensure that the `uflags`
/// parameter is set to a valid combination of flags, as invalid combinations may result in undefined behavior.
/// For example, `LMEM_MOVEABLE` cannot be combined with `LMEM_FIXED`.
///
/// # Returns
/// If the function succeeds, the return value is a pointer to the allocated memory block if `LMEM_FIXED` is specified,
/// or a handle to the allocated memory block if `LMEM_MOVE` is specified.
/// If the function fails, the return value is `NULL`, and extended error information should be (but currently cannot)
/// obtained by calling `GetLastError`.
///
/// # Notes
/// The default process heap cannot be destroyed, and attempting to do so will fail,
/// but this function can still be used to allocate memory from the default heap.
/// This function is a simplified implementation of the Windows API `LocalAlloc` that only supports allocation from the default process heap,
/// and does not support all of the flags or behaviors of the Windows API. It is provided for compatibility with code that uses `LocalAlloc`,
/// but for new code or code that requires more advanced heap management features,
/// it is recommended to use `HeapAlloc` with the default heap handle instead.
pub unsafe fn local_alloc(_uflags: u32, size: usize) -> HLOCAL {
    HLOCAL::from_raw(heap_alloc(default_heap(), HEAP_ZERO_MEMORY, size) as isize)
}

/// Frees the specified local memory object and invalidates its handle.
///
/// # Arguments
/// * `hmem` - A handle to the local memory object. This handle is returned by `LocalAlloc`.
///   If this parameter is `NULL`, the function does nothing and returns `NULL`.
///
/// # Safety
/// The caller must ensure that `hmem` is a valid handle returned by `LocalAlloc`, and that it has not already been freed.
/// Freeing an invalid handle or a handle that has already been freed results in undefined behavior.
/// Additionally, the caller must ensure that the memory being freed is not currently in use by any other part of the program.
///
/// # Returns
/// If the function succeeds, the return value is `NULL`. If the function fails, the return value is the handle passed in `hmem`,
/// and extended error information should be (but currently cannot) obtained by calling `GetLastError`.
pub unsafe fn local_free(hmem: HLOCAL) -> HLOCAL {
    let ptr = hmem.as_raw() as *mut u8;
    if ptr.is_null() {
        return HLOCAL::NULL;
    }

    if heap_free(default_heap(), 0, ptr) == BOOL::TRUE {
        HLOCAL::NULL
    } else {
        hmem
    }
}

/// Lock a local memory object and return a pointer to the first byte of the memory block.
///
/// # Arguments
/// * `hmem` - A handle to the local memory object. This handle is returned by `LocalAlloc`.
///   If this parameter is `NULL`, the function returns `NULL`.
///
/// # Safety
/// The caller must ensure that `hmem` is a valid handle returned by `LocalAlloc`, and that it has not already been freed.
/// Locking an invalid handle or a handle that has already been freed results in undefined behavior.
/// Additionally, the caller must ensure that the memory being accessed through the returned pointer is not currently in use by any
/// other part of the program, and that it is properly synchronized if accessed from multiple threads.
///
/// # Returns
/// If the function succeeds, the return value is a pointer to the first byte of the memory block associated with the handle.
/// If the function fails, the return value is `NULL`, and extended error information should be (but currently cannot)
/// obtained by calling `GetLastError`.
///
/// # Notes
/// This function is a simplified implementation of the Windows API `LocalLock` that only supports locking memory allocated from the default process heap,
/// and does not support all of the flags or behaviors of the Windows API.
pub unsafe fn local_lock(hmem: HLOCAL) -> *mut u8 {
    let ptr = hmem.as_raw() as *mut u8;
    if ptr.is_null() {
        std::ptr::null_mut()
    } else {
        ptr
    }
}

/// Unlock a local memory object.
///
/// # Arguments
/// * `hmem` - A handle to the local memory object. This handle is returned by `LocalAlloc`.
///   If this parameter is `NULL`, the function does nothing and returns `TRUE`.
///
/// # Safety
/// The caller must ensure that `hmem` is a valid handle returned by `LocalAlloc`, and that it has not already been freed.
/// Unlocking an invalid handle or a handle that has already been freed results in undefined behavior.
/// Additionally, the caller must ensure that the memory being accessed through the handle is not
/// currently in use by any other part of the program, and that it is properly synchronized if accessed from multiple threads.
/// Finally, the caller must ensure that the function is not called concurrently from multiple threads with the same handle,
/// as this may also result in undefined behavior.
///
/// # Returns
/// If the function succeeds, the return value is `TRUE`.
/// If the function fails, the return value is `FALSE`, and extended error information should be (but currently cannot)
/// obtained by calling `GetLastError`.
///
/// # Notes
/// Since our `LocalAlloc` implementation doesn't actually support movable memory, there's nothing to do here, and the function always succeeds.
pub unsafe fn local_unlock(_hmem: HLOCAL) -> BOOL {
    // Since our LocalAlloc implementation doesn't actually support movable memory, there's nothing to do here.
    BOOL::TRUE
}

/// Reallocates a local memory object.
///
/// # Arguments
/// * `hmem` - A handle to the local memory object. This handle is returned by `LocalAlloc`.
/// * `new_size` - The new size of the memory block, in bytes.
///   If this parameter is zero, the function allocates the minimum possible size (1 byte).
/// * `flags` - The reallocation flags.
///   If `LMEM_MOVEABLE` is specified, the function allocates a new block of memory,
///   copies the data from the old block to the new block, frees the old block, and returns a handle to the new block.
///   If `LMEM_MOVEABLE` is not specified, the function attempts to resize the existing block in place, and returns the same handle on success.
///
/// # Safety
/// The caller must ensure that `hmem` is a valid handle returned by `LocalAlloc`, and that it has not already been freed.
/// Reallocating an invalid handle or a handle that has already been freed results in undefined behavior.
/// Additionally, the caller must ensure that the memory being accessed through the handle is not currently in use by any other
/// part of the program, and that it is properly synchronized if accessed from multiple threads.
///
/// # Returns
/// If the function succeeds, the return value is a handle to the reallocated memory block.
/// If the function fails, the return value is `NULL`, and extended error information should be (but currently cannot)
/// obtained by calling `GetLastError`.
///
/// # Notes
/// Since our `LocalAlloc` implementation doesn't actually support movable memory, the realloc runs through the heap seam: the block's
/// bytes are copied into the resized block, and the old handle is retired when the block has to move. The flags choose only whether
/// the grown tail is zeroed.
pub unsafe fn local_realloc(hmem: HLOCAL, new_size: usize, flags: u32) -> HLOCAL {
    // Our `LocalAlloc` doesn't support movable memory, so the flags choose
    // only whether the grown tail is zeroed. The heap seam copies the
    // block's bytes into the smaller or grown block — the Windows 95 notepad
    // shrinks its string block with `LocalReAlloc` and reads the loaded
    // strings back off it, so the copy is what a guest sees (issue #131).
    let heap_flags = if flags & LMEM_ZEROINIT != 0 {
        HEAP_ZERO_MEMORY
    } else {
        0
    };
    HLOCAL::from_raw(heap_realloc(
        default_heap(),
        heap_flags,
        hmem.as_raw() as *mut u8,
        new_size,
    ) as isize)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Windows 95 notepad loads its caption parts with `LoadStringA` into
    /// one `LocalAlloc` block and shrinks the block with `LocalReAlloc`
    /// before reading those strings back off it (issue #131): the smaller
    /// block must carry the bytes the guest wrote.
    #[test]
    fn local_realloc_into_a_smaller_block_carries_the_written_bytes() {
        let block = unsafe { local_alloc(LMEM_FIXED, 64) };
        assert!(!block.is_null());
        unsafe { std::ptr::write_bytes(block.as_raw() as *mut u8, 0x42, 64) };

        let smaller = unsafe { local_realloc(block, 16, LMEM_MOVEABLE | LMEM_ZEROINIT) };
        assert!(!smaller.is_null(), "the shrinking realloc answers a block");

        let carried = unsafe { std::slice::from_raw_parts(smaller.as_raw() as *const u8, 16) };
        assert!(
            carried.iter().all(|&b| b == 0x42),
            "a shrinking LocalReAlloc must carry the written bytes into the smaller block"
        );
        unsafe {
            local_free(smaller);
        }
    }
}
