use core::ffi::c_void;

use rine_types::dev_notify;

use crate::AllocationTracker;

/// CRT memory allocation tracking for debugging purposes.
/// This is used to track allocations made through our custom `malloc`, `calloc`, and `realloc` implementations,
/// so that we can notify the dev tools about memory usage and potential leaks.
// Owner: the CRT memory module's tracker, which dev tools read. It
// addresses no handle space. The run's session state bundle owns the
// tracker (issue #92, roadmap R10e); a second attempt in one process
// tracks only its own allocations.
pub fn crt_allocations() -> &'static AllocationTracker {
    rine_types::session_state::state_cell(AllocationTracker::new)
}

/// Allocate a block of memory.
///
/// # Arguments
/// * `size` - The size of the memory block to allocate, in bytes.
///
/// # Safety
/// This is unsafe because it returns a raw pointer to a memory block. The caller must ensure
/// that the pointer is properly managed and eventually freed to avoid memory leaks or undefined behavior.
///
/// # Returns
/// A pointer to the allocated memory block, or null if the allocation fails.
pub unsafe fn malloc(size: usize) -> *mut c_void {
    let ptr = unsafe { libc::malloc(size) };
    if !ptr.is_null() {
        crt_allocations().record(ptr, size);
        dev_notify!(on_memory_allocated(ptr as u64, size as u64, "malloc", None));
    }
    ptr
}

/// Allocate and zero-initialize an array.
///
/// # Arguments
/// * `count` - The number of elements to allocate.
/// * `size` - The size of each element, in bytes.
///
/// # Safety
/// This is unsafe because it returns a raw pointer to a memory block. The caller must ensure
/// that the pointer is properly managed and eventually freed to avoid memory leaks or undefined behavior.
///
/// # Returns
/// A pointer to the allocated memory block, or null if the allocation fails.
pub unsafe fn calloc(count: usize, size: usize) -> *mut c_void {
    let ptr = unsafe { libc::calloc(count, size) };
    if !ptr.is_null() {
        let total = count.saturating_mul(size);
        crt_allocations().record(ptr, total);
        rine_types::dev_notify!(on_memory_allocated(
            ptr as u64,
            total as u64,
            "calloc",
            None
        ));
    }
    ptr
}

/// Resize a memory block to a new size.
///
/// # Arguments
/// * `ptr` - A pointer to the memory block to resize. This must be a pointer returned by a previous call to
///   `malloc`, `calloc`, or `realloc`.
/// * `size` - The new size for the memory block, in bytes.
///
/// # Safety
/// This is unsafe because it returns a raw pointer to a memory block. The caller must ensure
/// that the pointer is properly managed and eventually freed to avoid memory leaks or undefined behavior.
/// Additionally, the caller must ensure that `ptr` is either null or a pointer returned by a previous call
/// to `malloc`, `calloc`, or `realloc`.
///
/// # Returns
/// A pointer to the resized memory block, which may be the same as `ptr` or a new location.
/// If the allocation fails, returns null and the original block is left unchanged.
///
/// # Notes
/// If `ptr` is null, this function behaves like `malloc(size)`.
/// If `size` is zero and `ptr` is not null, the block pointed to by `ptr` is freed and a null pointer is returned.
/// Otherwise, the function attempts to resize the block pointed to by `ptr` to `size` bytes, possibly moving it to a new location.
/// The contents of the block are preserved up to the lesser of the old and new sizes.
pub unsafe fn realloc(ptr: *mut c_void, size: usize) -> *mut c_void {
    let old_size = crt_allocations().forget(ptr);

    let new_ptr = unsafe { libc::realloc(ptr, size) };
    if new_ptr.is_null() {
        if let Some(sz) = old_size {
            crt_allocations().restore(ptr, sz);
        }
        return new_ptr;
    }

    if let Some(sz) = old_size {
        rine_types::dev_notify!(on_memory_freed(ptr as u64, sz as u64, "realloc", None));
    }

    crt_allocations().record(new_ptr, size);
    rine_types::dev_notify!(on_memory_allocated(
        new_ptr as u64,
        size as u64,
        "realloc",
        None
    ));
    new_ptr
}

/// Free a previously allocated memory block.
///
/// # Arguments
/// * `ptr` - A pointer to the memory block to free.
///   This must be a pointer returned by a previous call to `malloc`, `calloc`, or `realloc`.
///
/// # Safety
/// This is unsafe because it operates on a raw pointer.
/// The caller must ensure that `ptr` is either null or a pointer returned by a previous call to
/// `malloc`, `calloc`, or `realloc`, and that it is not used after being freed to avoid undefined behavior.
///
/// # Notes
/// If `ptr` is null, this function does nothing.
/// Otherwise, it frees the memory block pointed to by `ptr` and removes it from the allocation tracker,
/// notifying the dev tools about the deallocation.
pub unsafe fn free(ptr: *mut c_void) {
    if let Some(sz) = crt_allocations().forget(ptr) {
        rine_types::dev_notify!(on_memory_freed(ptr as u64, sz as u64, "free", None));
    }
    unsafe { libc::free(ptr) }
}

/// Copy n bytes from src to dest.
///
/// # Arguments
/// * `dest` - A pointer to the destination buffer where the content is to be copied.
/// * `src` - A pointer to the source of data to be copied.
/// * `n` - The number of bytes to copy.
///
/// # Safety
/// This is unsafe because it operates on raw pointers.
/// The caller must ensure that `dest` and `src` are valid pointers to memory blocks of at least `n` bytes,
/// and that the memory regions do not overlap in a way that violates Rust's aliasing rules.
/// Additionally, the caller must ensure that the memory pointed to by `dest` is writable and that the memory
/// pointed to by `src` is readable to avoid undefined behavior.
///
/// # Returns
/// A pointer to the destination buffer (`dest`).
///
/// # Notes
/// This function performs a byte-wise copy of `n` bytes from the memory area pointed to by `src` to the
/// memory area pointed to by `dest`.
/// The behavior is undefined if the memory areas overlap.
/// The caller is responsible for ensuring that the destination buffer has enough space to hold the copied
/// data and that both pointers are valid for the specified number of bytes.
pub unsafe fn memcpy(dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    unsafe { libc::memcpy(dest, src, n) }
}

/// Fill a block of memory with a byte value.
///
/// # Arguments
/// * `dest` - A pointer to the destination buffer where the content is to be filled.
/// * `c` - The byte value to fill the memory with (converted to unsigned char internally).
/// * `n` - The number of bytes to fill.
///
/// # Safety
/// This is unsafe because it operates on a raw pointer.
/// The caller must ensure that `dest` is a valid pointer to a memory block of at least `n` bytes and that it is
/// writable to avoid undefined behavior.
///
/// # Returns
/// A pointer to the destination buffer (`dest`).
///
/// # Notes
/// This function fills the first `n` bytes of the memory area pointed to by `dest` with the byte value `c`.
/// The caller is responsible for ensuring that the destination buffer has enough space to hold the filled data
/// and that the pointer is valid for the specified number of bytes.
pub unsafe fn memset(dest: *mut c_void, c: i32, n: usize) -> *mut c_void {
    unsafe { libc::memset(dest, c, n) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memcpy_copies_exact_bytes() {
        let src = b"hello world";
        let mut dst = [0u8; 11];
        unsafe {
            memcpy(
                dst.as_mut_ptr() as *mut c_void,
                src.as_ptr() as *const c_void,
                11,
            );
        }
        assert_eq!(&dst, src);
    }

    #[test]
    fn memcpy_copies_partial() {
        let src = b"abcdefghij";
        let mut dst = [0u8; 5];
        unsafe {
            memcpy(
                dst.as_mut_ptr() as *mut c_void,
                src.as_ptr() as *const c_void,
                5,
            );
        }
        assert_eq!(&dst, b"abcde");
    }

    #[test]
    fn memcpy_zero_bytes_no_op() {
        let src = b"data";
        let mut dst = [0xFFu8; 4];
        unsafe {
            memcpy(
                dst.as_mut_ptr() as *mut c_void,
                src.as_ptr() as *const c_void,
                0,
            );
        }
        assert_eq!(dst, [0xFF, 0xFF, 0xFF, 0xFF]);
    }

    #[test]
    fn memcpy_returns_dest_pointer() {
        let src = b"test";
        let mut dst = [0u8; 4];
        let result = unsafe {
            memcpy(
                dst.as_mut_ptr() as *mut c_void,
                src.as_ptr() as *const c_void,
                4,
            )
        };
        assert_eq!(result, dst.as_mut_ptr() as *mut c_void);
    }

    #[test]
    fn memset_fills_with_byte_value() {
        let mut buf = [0xFFu8; 10];
        unsafe {
            memset(buf.as_mut_ptr() as *mut c_void, 0xAB, 10);
        }
        assert_eq!(buf, [0xAB; 10]);
    }

    #[test]
    fn memset_partial_fill() {
        let mut buf = [0xFFu8; 10];
        unsafe {
            memset(buf.as_mut_ptr() as *mut c_void, 0, 5);
        }
        assert_eq!(&buf[..5], &[0u8; 5]);
        assert_eq!(&buf[5..], &[0xFFu8; 5]);
    }

    #[test]
    fn memset_zero_bytes_no_op() {
        let mut buf = [0x42u8; 5];
        unsafe {
            memset(buf.as_mut_ptr() as *mut c_void, 0, 0);
        }
        assert_eq!(buf, [0x42; 5]);
    }

    #[test]
    fn memset_returns_dest_pointer() {
        let mut buf = [0u8; 4];
        let result = unsafe { memset(buf.as_mut_ptr() as *mut c_void, 0, 4) };
        assert_eq!(result, buf.as_mut_ptr() as *mut c_void);
    }

    #[test]
    fn memset_sign_extension_cast() {
        let mut buf = [0xFFu8; 4];
        unsafe {
            memset(buf.as_mut_ptr() as *mut c_void, -1, 4);
        }
        assert_eq!(buf, [0xFF; 4]);
    }

    #[test]
    fn memcpy_and_memset_roundtrip() {
        let mut buf = [0u8; 8];
        unsafe {
            memset(buf.as_mut_ptr() as *mut c_void, 0xAB, 8);
        }
        assert_eq!(buf, [0xAB; 8]);

        let src = [0x12, 0x34, 0x56, 0x78];
        unsafe {
            memcpy(
                buf.as_mut_ptr() as *mut c_void,
                src.as_ptr() as *const c_void,
                4,
            );
        }
        let mut expected = [0xAB; 8];
        expected[..4].copy_from_slice(&src);
        assert_eq!(buf, expected);
    }
}
