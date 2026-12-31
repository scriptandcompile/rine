use super::*;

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
}
