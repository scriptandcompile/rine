use rine_common_kernel32 as common;
use rine_types::errors::BOOL;
use rine_types::handles::{HANDLE, HGLOBAL, HLOCAL};

/// Get the default process heap handle.
///
/// # Safety
/// The caller must not call HeapDestroy on the returned handle, and must not use the heap after it has been destroyed by the system.
/// The caller is responsible for freeing any memory allocated from the heap using HeapFree before the process exits.
///
/// # Returns
/// A handle to the default process heap. This handle is valid for the lifetime of the process and should not be closed by the caller.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProcessHeap() -> HANDLE {
    common::memory::default_heap()
}

/// HeapCreate — create a new private heap.
///
/// # Arguments
/// * `options`: heap flags (HEAP_GENERATE_EXCEPTIONS, HEAP_NO_SERIALIZE, etc.)
/// * `_initial_size`: ignored.
/// * `_maximum_size`: ignored.
///
/// # Safety
/// The caller must eventually call HeapDestroy on the returned handle, and must not use the heap after it has been destroyed.
/// The caller is responsible for freeing any memory allocated from the heap using HeapFree before destroying the heap.
///
/// # Returns
/// On success, returns a handle to the newly created heap. On failure, returns `NULL` (0).
///
/// # Note
/// The default process heap returned by GetProcessHeap cannot be created or destroyed using
/// HeapCreate or HeapDestroy, and attempting to do so will fail.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HeapCreate(
    options: u32,
    _initial_size: usize,
    _maximum_size: usize,
) -> HANDLE {
    match unsafe { common::memory::heap_create(options) } {
        Some(handle) => handle,
        None => HANDLE::NULL,
    }
}

/// HeapDestroy — destroy a private heap.
///
/// # Arguments
/// * `heap_handle` - A handle to the heap to destroy, returned by HeapCreate.
///
/// # Returns
///
/// `TRUE` if the heap was successfully destroyed, or `FALSE` if the handle was invalid or the heap could not be destroyed.
///
/// # Safety
/// The caller must ensure that `heap_handle` is a valid handle returned by HeapCreate, and that there are no outstanding
/// allocations from the heap.
///
/// # Note
/// The default process heap cannot be destroyed, and attempting to do so will fail.
/// This does not free any outstanding allocations from the heap; it is the caller's responsibility to free them first.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HeapDestroy(heap_handle: HANDLE) -> BOOL {
    rine_types::dev_notify!(on_handle_closed(heap_handle.as_raw() as i64));

    common::memory::heap_destroy(heap_handle)
}

/// Allocate a block from a heap.
///
/// # Arguments
/// * `heap_handle` - A handle to the heap from which the memory will be allocated, returned by HeapCreate or GetProcessHeap.
/// * `flags` - Allocation options. Supported flags:
///     * `HEAP_ZERO_MEMORY` (0x00000008): If this flag is specified, the allocated memory will be initialized to zero.
/// * `size` - The number of bytes to allocate. If this parameter is zero, the function allocates the minimum possible size (1 byte).
///
/// # Returns
/// If the function succeeds, the return value is a pointer to the allocated memory block.
/// If the function fails, the return value is `NULL`.
///
/// # Safety
/// The caller must ensure that `heap_handle` is a valid handle returned by HeapCreate or GetProcessHeap, and that the heap has not been
/// destroyed. The caller is responsible for freeing the allocated memory using HeapFree when it is no longer needed.
///
/// # Note
/// * `HEAP_NO_SERIALIZE` (0x00000001) and `HEAP_GENERATE_EXCEPTIONS` (0x00000004) are accepted but have no effect in this implementation.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HeapAlloc(heap_handle: HANDLE, flags: u32, size: usize) -> *mut u8 {
    if size == 0 {
        // Windows HeapAlloc with size 0 returns a valid non-null pointer.
        return common::memory::heap_alloc(heap_handle, flags, 1);
    }
    common::memory::heap_alloc(heap_handle, flags, size)
}

/// Get the size of a heap allocation.
///
/// # Arguments
/// * `heap_handle` - A handle to the heap from which the memory was allocated, returned by HeapCreate or GetProcessHeap.
/// * `_flags` - Ignored in this implementation.
/// * `ptr` - A pointer to a memory block allocated from the heap by HeapAlloc or HeapReAlloc.
///
/// # Safety
/// The caller must ensure that `heap_handle` is a valid handle returned by HeapCreate or GetProcessHeap,
/// and that the heap has not been destroyed.
/// The caller must also ensure that `ptr` is a pointer returned by HeapAlloc or HeapReAlloc from the specified heap,
/// and that it has not already been freed. An invalid handle or pointer results in undefined behavior.
///
/// # Returns
/// The size of the allocated block in bytes, or `-1` (usize::MAX) if the handle or pointer is invalid.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HeapSize(heap_handle: HANDLE, _flags: u32, ptr: *const u8) -> usize {
    common::memory::heap_size(heap_handle, _flags, ptr)
}

/// Free a block of memory allocated from a heap by HeapAlloc.
///
/// # Arguments
/// * `heap_handle` - A handle to the heap from which the memory was allocated, returned by HeapCreate or GetProcessHeap.
/// * `_flags` - Ignored in this implementation.
/// * `ptr` - A pointer to a memory block allocated from the heap by HeapAlloc or HeapReAlloc.
///   If this parameter is `NULL`, the function does nothing and returns `TRUE`.
///
/// # Safety
/// The caller must ensure that `heap_handle` is a valid handle returned by HeapCreate or GetProcessHeap, and that there
/// are no outstanding allocations from the heap. The caller must also ensure that `ptr` is either `NULL` or a pointer
/// returned by HeapAlloc or HeapReAlloc from the specified heap, and that it has not already been freed.
/// Freeing an invalid pointer or a pointer from a different heap results in undefined behavior.
///
/// # Returns
/// If the function succeeds, the return value is `TRUE`. If the function fails, the return value is `FALSE`, and extended
/// error information should be (but currently cannot) be obtained by calling GetLastError.
///
/// # Notes
/// * If `ptr` is `NULL`, the function does nothing and returns `TRUE`.
/// * The default process heap cannot be destroyed, and attempting to do so will fail, but this function can still be used
///   to free allocations from the default heap.
/// * Missing implementation features:
///   * `_flags` semantics are ignored.
///   * No Win32-accurate `GetLastError` mapping is provided on failure.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HeapFree(heap_handle: HANDLE, _flags: u32, ptr: *mut u8) -> BOOL {
    if ptr.is_null() {
        return BOOL::TRUE;
    }

    unsafe { common::memory::heap_free(heap_handle, _flags, ptr) }
}

/// Reallocate a block of memory from a heap by HeapReAlloc.
///
/// # Arguments
/// * `heap_handle` - A handle to the heap from which the memory was allocated, returned by HeapCreate or GetProcessHeap.
/// * `flags` - Allocation options. Supported flags:
///   * `HEAP_ZERO_MEMORY` (0x00000008): If this flag is specified and the new size is larger than the old size,
///     the additional memory will be initialized to zero.
/// * `ptr` - A pointer to a memory block allocated from the heap by HeapAlloc or HeapReAlloc.
///   If this parameter is `NULL`, the function behaves like HeapAlloc.
/// * `new_size` - The new size of the memory block in bytes. If this parameter is zero, the function allocates
///   the minimum possible size (1 byte).
///
/// # Safety
/// The caller must ensure that `heap_handle` is a valid handle returned by HeapCreate or GetProcessHeap, and that there
/// are no outstanding allocations from the heap. The caller must also ensure that `ptr` is either `NULL` or a pointer
/// returned by HeapAlloc or HeapReAlloc from the specified heap, and that it has not already been freed.
///
/// # Returns
/// If the function succeeds, the return value is a pointer to the reallocated memory block, which may be the same
/// as `ptr` or a different location. If the function fails, the return value is `NULL`, and extended error
/// information should be (but currently cannot) be obtained by calling GetLastError.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HeapReAlloc(
    heap_handle: HANDLE,
    flags: u32,
    ptr: *mut u8,
    new_size: usize,
) -> *mut u8 {
    if ptr.is_null() {
        return common::memory::heap_alloc(heap_handle, flags, new_size);
    }

    unsafe { common::memory::heap_realloc(heap_handle, flags, ptr, new_size) }
}

/// Allocate memory in the virtual address space of the calling process.
///
/// # Arguments
/// * `address` - The desired starting address of the allocated region. If `NULL`, the system determines where to allocate the region.
/// * `size` - The size of the region in bytes. If this parameter is zero, the function fails.
/// * `alloc_type` - Allocation options. Supported flags:
///   * `MEM_COMMIT` (0x00001000): Allocate physical storage in memory or the paging file for the specified region of pages.
///     The actual allocation of memory for the pages is deferred until the pages are accessed.
///   * `MEM_RESERVE` (0x00002000): Reserve a range of the process's virtual address space without allocating any actual physical storage.
///     The reserved range cannot be used until it is committed.
/// * `protect` - Memory protection options. Supported flags:
///   * `PAGE_READWRITE` (0x04): Enables read and write access to the committed region of pages. If an attempt is made to write to a
///     page that is committed with `PAGE_READWRITE` protection, the system raises a guard page exception.
///   * `PAGE_GUARD` (0x100): ORed onto a base protection, e.g. `PAGE_READWRITE | PAGE_GUARD`: marks the region's pages guard pages. The
///     region record carries the bit and `VirtualQuery` answers it; the record's allocation protection keeps the base protection.
///
/// # Safety
/// The caller is responsible for ensuring that the specified address range is valid and does not overlap with any existing allocations.
/// The caller must also ensure that the allocated memory is freed using VirtualFree when it is no longer needed. Failure to do so may
/// result in memory leaks or other undefined behavior. Additionally, the caller must ensure that the `alloc_type` and `protect`
/// parameters are set to valid combinations of flags, as invalid combinations may result in undefined behavior.
/// For example, `MEM_RELEASE` cannot be used with `MEM_COMMIT` or `MEM_RESERVE`, and `PAGE_EXECUTE` cannot be used with
/// `MEM_RESERVE` alone.
///
/// # Returns
/// If the function succeeds, the return value is a pointer to the allocated memory region. If the function fails, the return value is
/// `NULL`, and extended error information should be (but currently cannot be) obtained by calling GetLastError.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VirtualAlloc(
    address: *mut u8,
    size: usize,
    alloc_type: u32,
    protect: u32,
) -> *mut u8 {
    unsafe { common::memory::virtual_alloc(address, size, alloc_type, protect) }
}

/// Free or decommit memory in the virtual address space of the calling process.
///
/// # Arguments
/// * `address` - A pointer to the base address of the region of pages to be freed or decommitted.
///   This must be a pointer returned by VirtualAlloc.
/// * `size` - The size of the region of pages to be freed or decommitted, in bytes.
///   If `MEM_RELEASE` is specified in `free_type`, this parameter must be 0 (zero), and the
///   function will free the entire region allocated by VirtualAlloc. If `MEM_DECOMMIT` is
///   specified in `free_type`, this parameter must be greater than 0, and the function will
///   decommit the specified range of pages, making them inaccessible but keeping the reservation intact.
/// * `free_type` - Freeing options. Supported flags:
///   * `MEM_DECOMMIT` (0x00004000): Decommit the specified region of committed pages, making them
///     inaccessible and releasing the physical storage but keeping the reservation intact.
///     The function fails if any pages in the specified range are not committed.
///   * `MEM_RELEASE` (0x00008000): Release the entire region of pages allocated by VirtualAlloc,
///     starting at the specified address. The function fails if the specified address is not the
///     base address returned by VirtualAlloc or if any pages in the region are still committed.
///     `MEM_RELEASE` cannot be used with `MEM_DECOMMIT` or with a non-zero `size` parameter, as it
///     always releases the entire region allocated by VirtualAlloc.
///
/// # Safety
/// The caller is responsible for ensuring that the specified address range is valid and was allocated by VirtualAlloc.
/// The caller must also ensure that the `free_type` parameter is set to a valid combination of flags, as invalid
/// combinations may result in undefined behavior. For example, `MEM_RELEASE` cannot be used with `MEM_DECOMMIT`
/// or with a non-zero `size` parameter, as it always releases the entire region allocated by VirtualAlloc.
/// Additionally, the caller must ensure that the memory being freed or decommitted is not currently in use by
/// any threads, as accessing memory after it has been freed or decommitted may result in undefined behavior.
/// Finally, the caller must ensure that the function is not called on memory that has already been freed or decommitted,
/// as this may also result in undefined behavior.
///
/// # Returns
/// If the function succeeds, the return value is `TRUE`.
/// If the function fails, the return value is `FALSE`, and extended error information should
/// be (but currently cannot be) obtained by calling GetLastError.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VirtualFree(address: *mut u8, _size: usize, free_type: u32) -> BOOL {
    unsafe { common::memory::virtual_free(address, _size, free_type) }
}

/// Change the protection on a region of committed pages in the virtual address space of the calling process.
///
/// # Arguments
/// * `address` - A pointer to the base address of the region of pages whose access protection attributes are to be changed.
///   This must be a pointer returned by VirtualAlloc.
/// * `size` - The size of the region whose access protection attributes are to be changed, in bytes.
///   The function rounds this value up to the next page boundary. If this parameter is zero, the function fails.
/// * `new_protect` - The memory protection option. Supported flags:
///   * `PAGE_NOACCESS` (0x01): Disables all access to the committed region of pages.
///     An attempt to read from, write to, or execute a page that is committed with `PAGE_NOACCESS` protection causes the
///     system to raise a guard page exception.
///   * `PAGE_READONLY` (0x02): Enables read-only access to the committed region of pages. An attempt to write to a page
///     that is committed with `PAGE_READONLY` protection causes the system to raise a guard page exception.
///   * `PAGE_READWRITE` (0x04): Enables read and write access to the committed region of pages. An attempt to write to
///     a page that is committed with `PAGE_READWRITE` protection causes the system to raise a guard page exception.
///   * `PAGE_EXECUTE` (0x10): Enables execute access to the committed region of pages. An attempt to read from or write
///     to a page that is committed with `PAGE_EXECUTE` protection causes the system to raise a guard page exception.
///   * `PAGE_EXECUTE_READ` (0x20): Enables execute and read access to the committed region of pages. An attempt to write
///     to a page that is committed with `PAGE_EXECUTE_READ` protection causes the system to raise a guard page exception.
///   * `PAGE_EXECUTE_READWRITE` (0x40): Enables execute, read, and write access to the committed region of pages.
///     An attempt to write to a page that is committed with `PAGE_EXECUTE_READWRITE` protection causes the system to
///     raise a guard page exception.
///   * `PAGE_GUARD` (0x100): ORed onto a base protection, e.g. `PAGE_READWRITE | PAGE_GUARD`: commits guard pages. The
///     region record carries the bit and `VirtualQuery` answers it.
/// * `old_protect` - An optional pointer to a variable that receives the previous access protection of the first page in
///   the specified region of pages, read from the region record. If this parameter is `NULL`, the function does not
///   return the previous access protection. The function fails if this parameter is not `NULL` and the caller does not
///   have read access to the memory pointed to by this parameter.
///
/// # Safety
/// The caller is responsible for ensuring that the specified address range is valid and was allocated by VirtualAlloc.
/// The caller must also ensure that the `new_protect` parameter is set to a valid combination of flags, as invalid
/// combinations may result in undefined behavior. For example, `PAGE_EXECUTE` cannot be used with `MEM_RESERVE` alone.
/// Additionally, the caller must ensure that the memory whose protection is being changed is not currently in use by any
/// threads, as accessing memory after its protection has been changed may result in undefined behavior. Finally, the caller
/// must ensure that the function is not called on memory that has already been freed or decommitted, as this may also result
/// in undefined behavior.
///
/// # Returns
/// If the function succeeds, the return value is `TRUE`. If the function fails, the return value is `FALSE`, and extended
/// error information should be (but currently cannot be) obtained by calling GetLastError.
///
/// # Notes
/// Missing implementation features:
/// - One protection per region record: a protect over part of a region
///   records its protection on the whole region.
/// - A range no region record covers answers `PAGE_READWRITE` for the prior
///   protection; the records are where the prior protection lives.
/// - A `NULL` `lpflOldProtect` is accepted; Windows fails the call when its
///   `lpflOldProtect` is `NULL`.
/// - The guard bit is region data, not a host fault: reading a guarded page
///   answers the page's data, not `STATUS_GUARD_PAGE_VIOLATION` — the
///   dispatcher of issue #26's design owns that fault.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VirtualProtect(
    address: *mut u8,
    size: usize,
    new_protect: u32,
    old_protect: *mut u32,
) -> BOOL {
    unsafe { common::memory::virtual_protect(address, size, new_protect, old_protect) }
}

/// Reports information about a range of pages in the guest's virtual address
/// space, answering the region record that covers the queried address.
///
/// # Arguments
/// * `address` - Any address in the process's virtual address space. It does
///   not need to be the base address of an allocated region.
/// * `buffer` - A pointer to the `MEMORY_BASIC_INFORMATION` that receives the
///   answer for the region covering `address`.
/// * `length` - The size of the buffer in bytes. The function fails if this
///   parameter is smaller than the size of `MEMORY_BASIC_INFORMATION`.
///
/// # Safety
/// `buffer` must point to `length` writable bytes, at least
/// `MEMORY_BASIC_INFORMATION`'s size. `address` may be any address in the
/// process's virtual address space, allocated or not.
///
/// # Returns
/// The size of `MEMORY_BASIC_INFORMATION` in bytes on success, or `0` when
/// `buffer` is `NULL` or `length` names too little space, in which case
/// `GetLastError` returns `ERROR_INVALID_PARAMETER`.
///
/// A range no region record covers answers state `MEM_FREE` with every other
/// field zero, the way Windows answers an unreserved range. A region
/// `VirtualAlloc` allocated answers `MEM_PRIVATE`, and the main image or a DLL
/// the loader mapped answers `MEM_IMAGE`. A region carrying guard pages answers
/// its base protection ORed with `PAGE_GUARD` (0x100); the query itself never
/// faults.
///
/// # Notes
/// Missing implementation features:
/// - The `MEM_FREE` answer names no range: Windows answers the base address
///   and the size of the free range the query lands in.
/// - An image answers one record for the whole mapping, so the protection of
///   its first page stands in for every page.
/// - A guarded region answers the guard bit but keeps answering its own data:
///   a guest read into one takes no `STATUS_GUARD_PAGE_VIOLATION` (issue #26's
///   dispatcher owns the fault).
/// - A region mapped from a file answers no `MEM_MAPPED` type: the table holds
///   only the regions the memory APIs allocated and the images it mapped.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VirtualQuery(
    address: *const u8,
    buffer: *mut u8,
    length: usize,
) -> usize {
    if !common::memory::query_buffer_accepts(
        buffer,
        length,
        std::mem::size_of::<MemoryBasicInformation>(),
    ) {
        return 0;
    }

    let record = common::memory::virtual_query(address as usize);

    // The layout the x86 guest names `MEMORY_BASIC_INFORMATION`: every field
    // one pointer wide, so the record is 28 bytes with no padding.
    let answered = MemoryBasicInformation {
        base_address: record.base as u32,
        allocation_base: record.allocation_base as u32,
        allocation_protect: record.allocation_protect,
        region_size: record.size as u32,
        state: record.state,
        protect: record.protect,
        region_type: record.region_type,
    };

    // SAFETY: `buffer` names `length` writable bytes, which covers the record.
    // The write needs no alignment: an unaligned store carries the bytes.
    unsafe {
        std::ptr::write_unaligned(buffer as *mut MemoryBasicInformation, answered);
    }

    std::mem::size_of::<MemoryBasicInformation>()
}

/// `MEMORY_BASIC_INFORMATION` as the x86 guest lays it out: every field is one
/// pointer wide, so the bases are 32 bits, `region_size` is 32 bits, and the
/// record needs no padding. The fields stay `u32` rather than pointers so the
/// layout cannot drift when the crate builds for a 64-bit host.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MemoryBasicInformation {
    base_address: u32,
    allocation_base: u32,
    allocation_protect: u32,
    region_size: u32,
    state: u32,
    protect: u32,
    region_type: u32,
}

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
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LocalAlloc(_uflags: u32, size: usize) -> HLOCAL {
    unsafe { common::memory::local_alloc(_uflags, size) }
}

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
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GlobalAlloc(_uflags: u32, size: usize) -> HGLOBAL {
    unsafe { common::memory::global_alloc(_uflags, size) }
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
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LocalFree(hmem: HLOCAL) -> HLOCAL {
    unsafe { common::memory::local_free(hmem) }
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
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GlobalFree(hmem: HGLOBAL) -> HGLOBAL {
    unsafe { common::memory::global_free(hmem) }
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
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LocalLock(hmem: HLOCAL) -> *mut u8 {
    unsafe { common::memory::local_lock(hmem) }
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
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GlobalLock(hmem: HGLOBAL) -> *mut u8 {
    unsafe { common::memory::global_lock(hmem) }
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
#[rine_dlls::stubbed]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LocalUnlock(_hmem: HLOCAL) -> BOOL {
    // Since our LocalAlloc implementation doesn't actually support movable memory, there's nothing to do here.
    BOOL::TRUE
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
#[rine_dlls::stubbed]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GlobalUnlock(hmem: HGLOBAL) -> BOOL {
    unsafe { LocalUnlock(hmem.into()) }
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
/// Since our `LocalAlloc` implementation doesn't actually support movable memory, we ignore the flags and just allocate a new block of memory,
/// copy the data, and free the old block. This means that the function always returns a new handle, and the old handle is always freed,
/// regardless of the flags.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LocalReAlloc(
    _hmem: HLOCAL,
    _new_size: usize,
    _flags: u32,
) -> HLOCAL {
    unsafe { common::memory::local_realloc(_hmem, _new_size, _flags) }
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
/// Since our `GlobalAlloc` implementation doesn't actually support movable memory, we ignore the flags and just allocate a new block of memory,
/// copy the data, and free the old block. This means that the function always returns a new handle, and the old handle is always freed,
/// regardless of the flags.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GlobalReAlloc(
    _hmem: HGLOBAL,
    _new_size: usize,
    _flags: u32,
) -> HGLOBAL {
    unsafe { common::memory::global_realloc(_hmem, _new_size, _flags) }
}

// ===========================================================================
// Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The `MEMORY_BASIC_INFORMATION` an x86 guest reads is 28 bytes: every
    /// field one pointer wide, no padding.
    #[test]
    fn memory_basic_information_matches_the_guests_layout() {
        use std::mem::{offset_of, size_of};
        assert_eq!(size_of::<MemoryBasicInformation>(), 28);
        assert_eq!(offset_of!(MemoryBasicInformation, base_address), 0);
        assert_eq!(offset_of!(MemoryBasicInformation, allocation_base), 4);
        assert_eq!(offset_of!(MemoryBasicInformation, allocation_protect), 8);
        assert_eq!(offset_of!(MemoryBasicInformation, region_size), 12);
        assert_eq!(offset_of!(MemoryBasicInformation, state), 16);
        assert_eq!(offset_of!(MemoryBasicInformation, protect), 20);
        assert_eq!(offset_of!(MemoryBasicInformation, region_type), 24);
    }

    #[test]
    fn heap_create_returns_handle_or_null() {
        let heap = unsafe { HeapCreate(0, 0, 0) };
        assert_ne!(heap, HANDLE::NULL);

        let destroyed = unsafe { HeapDestroy(heap) };
        assert!(destroyed.is_true());
    }
}
