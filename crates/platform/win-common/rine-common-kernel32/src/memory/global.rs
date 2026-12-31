use rine_types::errors::BOOL;
use rine_types::handles::HGLOBAL;

use super::heap::{HEAP_ZERO_MEMORY, default_heap, heap_alloc, heap_realloc};
use super::local::{local_free, local_lock, local_unlock};

/// Allocates fixed memory for `GlobalAlloc` and `GlobalReAlloc`.
pub const GMEM_FIXED: u32 = 0x00000000;
/// Initializes memory to zero for `GlobalAlloc` and `GlobalReAlloc`.
pub const GMEM_ZEROINIT: u32 = 0x00000040;

/// Allocates a block of memory from the default process heap.
///
/// # Arguments
/// * `uflags` - Allocation options. Supported flags:
///   - `GHND` (0x0042): Combines `GMEM_MOVEABLE` and `GMEM_ZEROINIT`.
///   - `GMEM_FIXED` (0x0000): Allocates fixed memory.
///     The return value is a pointer to the allocated memory block.
///     This value is not a handle and cannot be used with `GlobalLock`.
///   - `GMEM_MOVEABLE` (0x0002): Allocates movable memory.
///     Movable memory is allocated as a global handle that can be locked and unlocked to obtain a pointer to the memory.
///     The return value is a handle to the allocated memory block.
///     To translate a movable memory handle to a pointer, use `GlobalLock`.
///   - `GMEM_ZEROINIT` (0x0040): Initializes memory to zero.
///   - `GPTR` (0x0040): Combines `GMEM_FIXED` and `GMEM_ZEROINIT`.
/// * `size` - The number of bytes to allocate.
///   If this parameter is zero, the function allocates the minimum possible size (1 byte).
///
/// # Safety
/// The caller is responsible for ensuring that the allocated memory is freed using `GlobalFree` when it is no longer needed.
/// Failure to do so may result in memory leaks or other undefined behavior. Additionally, the caller must ensure that the `uflags`
/// parameter is set to a valid combination of flags, as invalid combinations may result in undefined behavior.
/// For example, `GMEM_MOVEABLE` cannot be combined with `GMEM_FIXED`.
///
/// # Returns
/// If the function succeeds, the return value is a pointer to the allocated memory block if `GMEM_FIXED` is specified,
/// or a handle to the allocated memory block if `GMEM_MOVEABLE` is specified.
/// If the function fails, the return value is `NULL`, and extended error information should be (but currently cannot)
/// obtained by calling `GetLastError`.
///
/// # Notes
/// The default process heap cannot be destroyed, and attempting to do so will fail,
/// but this function can still be used to allocate memory from the default heap.
/// This function is a simplified implementation of the Windows API `GlobalAlloc` that only supports allocation from the default process heap,
/// and does not support all of the flags or behaviors of the Windows API. It is provided for compatibility with code that uses `GlobalAlloc`,
/// but for new code or code that requires more advanced heap management features,
/// it is recommended to use `HeapAlloc` with the default heap handle instead.
pub unsafe fn global_alloc(_uflags: u32, size: usize) -> HGLOBAL {
    HGLOBAL::from_raw(heap_alloc(default_heap(), HEAP_ZERO_MEMORY, size) as isize)
}

/// Frees the specified global memory object and invalidates its handle.
///
/// # Arguments
/// * `hmem` - A handle to the global memory object. This handle is returned by `GlobalAlloc`.
///   If this parameter is `NULL`, the function does nothing and returns `NULL`.
///
/// # Safety
/// The caller must ensure that `hmem` is a valid handle returned by `GlobalAlloc`, and that it has not already been freed.
/// Freeing an invalid handle or a handle that has already been freed results in undefined behavior.
/// Additionally, the caller must ensure that the memory being freed is not currently in use by any other part of the program.
///
/// # Returns
/// If the function succeeds, the return value is `NULL`. If the function fails, the return value is the handle passed in `hmem`,
/// and extended error information should be (but currently cannot) obtained by calling `GetLastError`.
pub unsafe fn global_free(hmem: HGLOBAL) -> HGLOBAL {
    local_free(hmem.into()).into()
}

/// Lock a global memory object and return a pointer to the first byte of the memory block.
///
/// # Arguments
/// * `hmem` - A handle to the global memory object. This handle is returned by `GlobalAlloc`.
///   If this parameter is `NULL`, the function returns `NULL`.
///
/// # Safety
/// The caller must ensure that `hmem` is a valid handle returned by `GlobalAlloc`, and that it has not already been freed.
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
/// This function is a simplified implementation of the Windows API `GlobalLock` that only supports locking memory allocated from the default process heap,
/// and does not support all of the flags or behaviors of the Windows API.
pub unsafe fn global_lock(hmem: HGLOBAL) -> *mut u8 {
    local_lock(hmem.into())
}

/// Unlock a global memory object.
///
/// # Arguments
/// * `hmem` - A handle to the global memory object. This handle is returned by `GlobalAlloc`.
///   If this parameter is `NULL`, the function does nothing and returns `TRUE`.
///
/// # Safety
/// The caller must ensure that `hmem` is a valid handle returned by `GlobalAlloc`, and that it has not already been freed.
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
/// Since our `GlobalAlloc` implementation doesn't actually support movable memory, there's nothing to do here, and the function always succeeds.
pub unsafe fn global_unlock(hmem: HGLOBAL) -> BOOL {
    local_unlock(hmem.into())
}

/// Reallocates a global memory object.
///
/// # Arguments
/// * `hmem` - A handle to the global memory object. This handle is returned by `GlobalAlloc`.
/// * `new_size` - The new size of the memory block, in bytes.
///   If this parameter is zero, the function allocates the minimum possible size (1 byte).
/// * `flags` - The reallocation flags.
///   If `LMEM_MOVEABLE` is specified, the function allocates a new block of memory,
///   copies the data from the old block to the new block, frees the old block, and returns a handle to the new block.
///   If `LMEM_MOVEABLE` is not specified, the function attempts to resize the existing block in place, and returns the same handle on success.
///
/// # Safety
/// The caller must ensure that `hmem` is a valid handle returned by `GlobalAlloc`, and that it has not already been freed.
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
/// Since our `GlobalAlloc` implementation doesn't actually support movable memory, the realloc runs through the heap seam: the block's
/// bytes are copied into the resized block, and the old handle is retired when the block has to move. The flags choose only whether
/// the grown tail is zeroed.
pub unsafe fn global_realloc(hmem: HGLOBAL, new_size: usize, flags: u32) -> HGLOBAL {
    // The mirror of `local_realloc`: the heap seam copies the block's bytes
    // into the smaller or grown block, and the flags choose only whether the
    // grown tail is zeroed.
    let heap_flags = if flags & GMEM_ZEROINIT != 0 {
        HEAP_ZERO_MEMORY
    } else {
        0
    };
    HGLOBAL::from_raw(heap_realloc(
        default_heap(),
        heap_flags,
        hmem.as_raw() as *mut u8,
        new_size,
    ) as isize)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `GlobalReAlloc` mirror of the `LocalReAlloc` seam: a shrinking
    /// realloc carries the written bytes into the smaller block.
    #[test]
    fn global_realloc_into_a_smaller_block_carries_the_written_bytes() {
        let block = unsafe { global_alloc(GMEM_FIXED, 64) };
        assert!(!block.is_null());
        unsafe { std::ptr::write_bytes(block.as_raw() as *mut u8, 0x42, 64) };

        let smaller = unsafe { global_realloc(block, 16, GMEM_ZEROINIT) };
        assert!(!smaller.is_null(), "the shrinking realloc answers a block");

        let carried = unsafe { std::slice::from_raw_parts(smaller.as_raw() as *const u8, 16) };
        assert!(
            carried.iter().all(|&b| b == 0x42),
            "a shrinking GlobalReAlloc must carry the written bytes into the smaller block"
        );
        unsafe {
            global_free(smaller);
        }
    }
}
