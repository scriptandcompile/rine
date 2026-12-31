use std::collections::BTreeMap;
use std::sync::{Mutex, Once};

use rine_types::errors::BOOL;

pub const MEM_COMMIT: u32 = 0x00001000;
pub const MEM_RESERVE: u32 = 0x00002000;
pub const MEM_RELEASE: u32 = 0x00008000;
/// The state a range no region record covers answers.
pub const MEM_FREE: u32 = 0x00010000;
/// The state and the type of a region an image mapping backs: the main image,
/// or a DLL the module table mapped. One value covers both, as on Windows.
pub const MEM_IMAGE: u32 = 0x01000000;
/// The type of a region the memory APIs allocated for the guest.
pub const MEM_PRIVATE: u32 = 0x00020000;

pub const PAGE_NOACCESS: u32 = 0x01;
pub const PAGE_READONLY: u32 = 0x02;
pub const PAGE_READWRITE: u32 = 0x04;
pub const PAGE_EXECUTE: u32 = 0x10;
pub const PAGE_EXECUTE_READ: u32 = 0x20;
pub const PAGE_EXECUTE_READWRITE: u32 = 0x40;
/// The protection Windows reports for the copy-backed pages of a mapped image.
pub const PAGE_WRITECOPY: u32 = 0x00000008;
/// The modifier Windows ORs onto a base protection to mark guard pages, e.g.
/// `PAGE_READWRITE | PAGE_GUARD`. Windows answers the guest's first access into
/// a guarded page with `STATUS_GUARD_PAGE_VIOLATION`; rine records the bit on
/// the region record and reports it to `VirtualQuery`, and issue #26's
/// dispatcher owns the fault.
pub const PAGE_GUARD: u32 = 0x0000_0100;

/// Strips the `PAGE_GUARD` modifier off a protection value, leaving the base
/// access bits Windows records for the region and maps onto the host pages.
pub fn base_protect(protect: u32) -> u32 {
    protect & !PAGE_GUARD
}

/// One region of the address space, as `VirtualQuery` answers it.
///
/// The record names where the region was allocated (`allocation_base`), where
/// it reaches from (`base`), how far it goes (`size`), the protection it was
/// allocated with and has now, its state (`MEM_COMMIT` and `MEM_RESERVE` bits,
/// or `MEM_FREE`), and its type (`MEM_PRIVATE` or `MEM_IMAGE`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRegionRecord {
    /// Where the region reaches from.
    pub base: usize,
    /// Where the region was allocated.
    pub allocation_base: usize,
    /// How far the region goes, in bytes.
    pub size: usize,
    /// The protection the region was allocated with.
    pub allocation_protect: u32,
    /// The protection the region answers today.
    pub protect: u32,
    /// `MEM_COMMIT` and `MEM_RESERVE` bits for a live region, `MEM_FREE` for a free answer.
    pub state: u32,
    /// `MEM_PRIVATE` or `MEM_IMAGE`.
    pub region_type: u32,
}

impl MemoryRegionRecord {
    /// A region the memory APIs allocated. The record's base and size name the
    /// host mapping `VirtualFree` unmaps.
    fn allocated(address: usize, size: usize, protect: u32, state: u32) -> Self {
        Self {
            base: address,
            allocation_base: address,
            size,
            // The guard modifier is region data the current protection carries,
            // never part of what the region was allocated with.
            allocation_protect: base_protect(protect),
            protect,
            state,
            region_type: MEM_PRIVATE,
        }
    }

    /// A region the loader mapped an image into. Windows reports one protection
    /// for the whole image, the copy-backed page protection.
    fn image(base: usize, size: usize) -> Self {
        Self {
            base,
            allocation_base: base,
            size,
            allocation_protect: PAGE_WRITECOPY,
            protect: PAGE_WRITECOPY,
            state: MEM_IMAGE,
            region_type: MEM_IMAGE,
        }
    }

    /// The region record the run's alloc/free traffic carries beside the
    /// bytes it made (issue #78, roadmap R8g): the protection, state and
    /// type `VirtualQuery` answers today, and the base it was allocated at.
    fn telemetry(&self) -> rine_types::dev_hooks::MemoryRegionTelemetry {
        rine_types::dev_hooks::MemoryRegionTelemetry {
            protect: self.protect,
            state: self.state,
            region_type: self.region_type,
            allocation_base: self.allocation_base as u64,
        }
    }

    /// The answer for a range no record covers, as Windows answers it: state
    /// `MEM_FREE`, every other field zero.
    fn free() -> Self {
        Self {
            base: 0,
            allocation_base: 0,
            size: 0,
            allocation_protect: 0,
            protect: 0,
            state: MEM_FREE,
            region_type: 0,
        }
    }

    /// Whether `address` falls inside the region.
    fn covers(&self, address: usize) -> bool {
        self.size != 0 && address >= self.base && address < self.base + self.size
    }
}

/// The run's region table: every region rine's memory APIs and the loader
/// know about, keyed by base address so a query walks the range ending at
/// or before the queried address.
///
/// `VirtualQuery` answers a record from the rows, and `VirtualProtect`
/// reads its prior protection from the same record it then updates.
/// Its owner: the memory APIs in this module, which `VirtualAlloc` inserts
/// a record for and `VirtualFree` drops it; the loader, whose `LoadLibrary`
/// and `FreeLibrary` in `process` insert and drop the images it maps; and
/// the launcher, whose published environment names the main image. The
/// run's session state bundle owns the rows (issue #88, roadmap R10b); see
/// [`region_table`].
#[derive(Default)]
struct RegionTable {
    rows: Mutex<BTreeMap<usize, MemoryRegionRecord>>,
    /// The main image's record enters the table once, from the base and
    /// size the launcher publishes. The kernel32 image's plugin copy never
    /// sees the launcher's mapping, so the environment is the channel (see
    /// `main_image_base`). The guard travels with the rows it seeds, so a
    /// fresh bundle answers a fresh main-image row.
    main_image_seeded: Once,
}

/// The run's region table, answered from the run's session state bundle
/// (issue #88, roadmap R10b); the fallback where no host accessor resolves
/// is spelled out in [`rine_types::session_state::state_cell`].
fn region_table() -> &'static RegionTable {
    rine_types::session_state::state_cell(RegionTable::default)
}

/// The record covering `address`, keyed by its base address so `VirtualProtect`
/// can write its protection onto the record `VirtualQuery` answers.
fn covering_mut(
    table: &mut BTreeMap<usize, MemoryRegionRecord>,
    address: usize,
) -> Option<&mut MemoryRegionRecord> {
    table
        .range_mut(..=address)
        .next_back()
        .map(|(_, record)| record)
        .filter(|record| record.covers(address))
}

/// Records an image region the loader mapped, so a query inside it answers an
/// image region rather than a free range.
pub fn map_image_region(base: usize, size: usize) {
    if base == 0 || size == 0 {
        return;
    }
    region_table()
        .rows
        .lock()
        .unwrap()
        .insert(base, MemoryRegionRecord::image(base, size));
}

/// Drops the image region a `FreeLibrary` unmapped.
pub fn unmap_image_region(base: usize) {
    region_table().rows.lock().unwrap().remove(&base);
}

/// Puts the main image's region in the table, once, reading the launcher's
/// published base and size.
fn seed_main_image_region() {
    region_table().main_image_seeded.call_once(|| {
        let (base, size) = crate::process::main_image_region();
        map_image_region(base, size);
    });
}

/// Convert Windows memory protection flags to Linux `mmap` protection flags.
///
/// Unsupported or unknown flags are ignored, except that the absence of any
/// known protection flags results in `PROT_READ | PROT_WRITE` to avoid creating inaccessible memory.
///
/// # Arguments
/// * `protect` - Windows memory protection flags, e.g. `PAGE_READWRITE`.
///
/// # Returns
/// Linux `mmap` protection flags, e.g. `PROT_READ | PROT_WRITE`.
///
/// # Note
/// This is used for translating protection flags in memory mapping and protection APIs.
/// It is not a general-purpose flag translator and does not handle all Windows flags or combinations.
/// It covers the most common cases and falls back to read/write access for unknown flags to maintain functionality.
///
/// Supported Windows flags:
/// * `PAGE_NOACCESS` (0x01) → `PROT_NONE`
/// * `PAGE_READONLY` (0x02) → `PROT_READ`
/// * `PAGE_READWRITE` (0x04) → `PROT_READ | PROT_WRITE`
/// * `PAGE_EXECUTE` (0x10) → `PROT_EXEC`
/// * `PAGE_EXECUTE_READ` (0x20) → `PROT_READ | PROT_EXEC`
/// * `PAGE_EXECUTE_READWRITE` (0x40) → `PROT_READ | PROT_WRITE | PROT_EXEC`
///
/// The `PAGE_GUARD` modifier masks off before the translation: rine's host
/// mapping keeps the base access, so the guest never faults through the host
/// because a page is a guard page.
pub fn win_protect_to_linux(protect: u32) -> i32 {
    match base_protect(protect) {
        PAGE_NOACCESS => libc::PROT_NONE,
        PAGE_READONLY => libc::PROT_READ,
        PAGE_READWRITE => libc::PROT_READ | libc::PROT_WRITE,
        PAGE_EXECUTE => libc::PROT_EXEC,
        PAGE_EXECUTE_READ => libc::PROT_READ | libc::PROT_EXEC,
        PAGE_EXECUTE_READWRITE => libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
        _ => libc::PROT_READ | libc::PROT_WRITE,
    }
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
///   * `PAGE_GUARD` (0x100) ORed onto a base protection: marks the region's pages as guard pages. The region record carries
///     the bit in its current protection; its allocation protection keeps the base access.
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
pub unsafe fn virtual_alloc(
    address: *mut u8,
    size: usize,
    alloc_type: u32,
    protect: u32,
) -> *mut u8 {
    // We only handle MEM_COMMIT, MEM_RESERVE, or both.
    if alloc_type & (MEM_COMMIT | MEM_RESERVE) == 0 {
        return std::ptr::null_mut();
    }

    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize };
    let alloc_size = (size + page_size - 1) & !(page_size - 1);
    if alloc_size == 0 {
        return std::ptr::null_mut();
    }

    let prot = win_protect_to_linux(protect);

    let addr_hint = if address.is_null() {
        std::ptr::null_mut()
    } else {
        address.cast()
    };

    let mut flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
    if !address.is_null() {
        flags |= libc::MAP_FIXED;
    }

    let result = unsafe { libc::mmap(addr_hint, alloc_size, prot, flags, -1, 0) };

    if result == libc::MAP_FAILED {
        return std::ptr::null_mut();
    }

    let ptr = result as *mut u8;

    // Track the region so VirtualFree can unmap it and VirtualQuery can
    // answer it, and hand the very record along with the alloc traffic
    // (issue #78, roadmap R8g): the run's region rows answer the same
    // record `VirtualQuery` does.
    let record = MemoryRegionRecord::allocated(
        ptr as usize,
        alloc_size,
        protect,
        alloc_type & (MEM_COMMIT | MEM_RESERVE),
    );
    region_table()
        .rows
        .lock()
        .unwrap()
        .insert(ptr as usize, record.clone());

    rine_types::dev_notify!(on_memory_allocated(
        ptr as u64,
        alloc_size as u64,
        "VirtualAlloc",
        Some(record.telemetry()),
    ));

    ptr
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
pub unsafe fn virtual_free(address: *mut u8, _size: usize, free_type: u32) -> BOOL {
    if address.is_null() {
        return BOOL::FALSE;
    }

    // MEM_RELEASE: release the entire region (size must be 0 on Windows,
    // but we're lenient).
    if free_type & MEM_RELEASE != 0 {
        // Take the record with the free: its fields ride the traffic
        // below (issue #78, roadmap R8g). Only a record the memory APIs
        // made leaves the table here: an image region the loader mapped
        // leaves it through `FreeLibrary`, so an image record put back is
        // the free's answer.
        let record = {
            let mut table = region_table().rows.lock().unwrap();
            match table.remove(&(address as usize)) {
                Some(record) if record.region_type == MEM_PRIVATE => record,
                Some(record) => {
                    table.insert(address as usize, record);
                    return BOOL::FALSE;
                }
                None => return BOOL::FALSE,
            }
        };
        let region_size = record.size;

        let result = unsafe { libc::munmap(address.cast(), region_size) };
        if result != 0 {
            // The mapping outlived the failed unmap: put the record back
            // so `VirtualQuery` and the free's own retry answer the region
            // until a later free takes the record with the traffic.
            region_table()
                .rows
                .lock()
                .unwrap()
                .insert(address as usize, record);
            return BOOL::FALSE;
        }
        // The free's traffic carries the record only once the unmap
        // landed: a failed one above left the region table knowing it.
        rine_types::dev_notify!(on_memory_freed(
            address as u64,
            region_size as u64,
            "VirtualFree",
            Some(record.telemetry()),
        ));
        return BOOL::TRUE;
    }

    // MEM_DECOMMIT: just madvise DONTNEED (keeps reservation).
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize };
    let rounded = (_size + page_size - 1) & !(page_size - 1);
    if rounded > 0 {
        unsafe { libc::madvise(address.cast(), rounded, libc::MADV_DONTNEED) };
    }
    BOOL::TRUE
}

/// Whether the guest's buffer can hold a `MEMORY_BASIC_INFORMATION` of
/// `record_size` bytes. Both bitness crates share the failure convention: a
/// null buffer or one that names less space than the record needs fails the
/// query with `ERROR_INVALID_PARAMETER`.
pub fn query_buffer_accepts(buffer: *const u8, length: usize, record_size: usize) -> bool {
    if buffer.is_null() || length < record_size {
        crate::process::set_last_error(rine_types::errors::ERROR_INVALID_PARAMETER);
        return false;
    }
    true
}

/// Query information about a range of pages in the virtual address space of
/// the calling process, and answer with the region record that covers it.
///
/// The record carries where the region was allocated, where it reaches from,
/// its size, the protection it was allocated with and has now, its state
/// (`MEM_COMMIT`/`MEM_RESERVE` bits), and its type (`MEM_PRIVATE` or
/// `MEM_IMAGE`). The main image and every DLL the module table mapped enter
/// the same table as the regions `VirtualAlloc` allocated.
///
/// # Arguments
/// * `address` - Any address in the process's virtual address space. It does
///   not need to be the base of an allocated region.
///
/// # Returns
/// The record covering `address`. A range no record covers answers a
/// `MEM_FREE` record whose every other field is zero.
///
/// # Note
/// Missing implementation features:
/// * The `MEM_FREE` answer names no range: Windows answers the base and size
///   of the free range the query lands in.
/// * An image answers one record for the whole mapping, so the protection its
///   first page carries stands in for every page.
/// * A region reserved without being committed still reaches the host as
///   committed pages, so the answer names the state the guest asked for, not
///   a host reservation.
/// * No record carries the `MEM_MAPPED` type a file mapping Windows reports:
///   the table holds only what the memory APIs allocated and what the loader
///   mapped an image into.
pub fn virtual_query(address: usize) -> MemoryRegionRecord {
    seed_main_image_region();
    let record = region_table()
        .rows
        .lock()
        .unwrap()
        .range(..=address)
        .next_back()
        .filter(|(_, record)| record.covers(address))
        .map(|(_, record)| record.clone());
    record.unwrap_or_else(MemoryRegionRecord::free)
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
/// * `old_protect` - An optional pointer to a variable that receives the previous access protection of the first page in
///   the specified region of pages. If this parameter is `NULL`, the function does not return the previous access protection.
///   The function fails if this parameter is not `NULL` and the caller does not have read access to the memory pointed to
///   by this parameter.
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
/// The protection the region record carries is what `old_protect` receives: the
/// region's prior protection, not the `new_protect` the caller asked for. A
/// successful call leaves that record holding the new protection, guard bit
/// included, so `VirtualQuery` answers a guarded region as guarded.
///
/// # Note
/// Missing implementation features:
/// * One protection per record: a protect over part of a region rewrites the
///   whole record.
/// * A range no record covers answers `PAGE_READWRITE` for the prior
///   protection: only the records say what a region's pages were set to.
/// * The guard bit is region data, not a host fault: reading a guarded page
///   answers the page's data, and issue #26's dispatcher owns the fault that
///   would name a `STATUS_GUARD_PAGE_VIOLATION`.
#[allow(non_snake_case)]
pub unsafe fn virtual_protect(
    address: *mut u8,
    size: usize,
    new_protect: u32,
    old_protect: *mut u32,
) -> BOOL {
    // One critical section around the record: read the protection the region
    // carries now, hand it back as the prior protection, and leave the record
    // holding the new one.
    let mut table = region_table().rows.lock().unwrap();
    let prior = covering_mut(&mut table, address as usize).map(|record| record.protect);

    let prot = win_protect_to_linux(new_protect);
    let result = unsafe { libc::mprotect(address.cast(), size, prot) };
    if result != 0 {
        return BOOL::FALSE;
    }
    if let Some(record) = covering_mut(&mut table, address as usize) {
        record.protect = new_protect;
    }

    if !old_protect.is_null() {
        // A range no record covers has no prior protection to answer from.
        unsafe { *old_protect = prior.unwrap_or(PAGE_READWRITE) };
    }
    BOOL::TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    static REGION_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn protect_translation() {
        assert_eq!(win_protect_to_linux(PAGE_NOACCESS), libc::PROT_NONE);
        assert_eq!(win_protect_to_linux(PAGE_READONLY), libc::PROT_READ);
        assert_eq!(
            win_protect_to_linux(PAGE_READWRITE),
            libc::PROT_READ | libc::PROT_WRITE
        );
        assert_eq!(win_protect_to_linux(PAGE_EXECUTE), libc::PROT_EXEC);
        assert_eq!(
            win_protect_to_linux(PAGE_EXECUTE_READ),
            libc::PROT_READ | libc::PROT_EXEC
        );
        assert_eq!(
            win_protect_to_linux(PAGE_EXECUTE_READWRITE),
            libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC
        );
        // Unknown → RW fallback
        assert_eq!(
            win_protect_to_linux(0xFF),
            libc::PROT_READ | libc::PROT_WRITE
        );
        // The guard modifier masks off the base protection: the host mapping
        // keeps the base access, never a guard page's fault.
        assert_eq!(
            win_protect_to_linux(PAGE_READONLY | PAGE_GUARD),
            libc::PROT_READ
        );
        assert_eq!(
            win_protect_to_linux(PAGE_READWRITE | PAGE_GUARD),
            libc::PROT_READ | libc::PROT_WRITE
        );
    }

    #[test]
    fn query_answers_an_allocated_region_and_its_own_range() {
        let _guard = REGION_TEST_LOCK.lock().unwrap();
        let ptr = unsafe {
            virtual_alloc(
                std::ptr::null_mut(),
                4096,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        };
        assert!(!ptr.is_null());

        let record = virtual_query(ptr as usize);
        assert_eq!(record.base, ptr as usize);
        assert_eq!(record.allocation_base, ptr as usize);
        assert!(record.size >= 4096);
        assert_eq!(record.state, MEM_COMMIT | MEM_RESERVE);
        assert_eq!(record.region_type, MEM_PRIVATE);
        assert_eq!(record.allocation_protect, PAGE_READWRITE);
        assert_eq!(record.protect, PAGE_READWRITE);

        // The record owns the range from its base to its end.
        assert!(record.covers(record.base));
        assert!(record.covers(record.base + record.size - 1));
        assert!(!record.covers(record.base + record.size));

        assert_eq!(
            unsafe { virtual_free(ptr, 0, MEM_RELEASE) },
            BOOL::TRUE,
            "the record for an allocation the guest made should answer"
        );
        // A free range keeps no record for it.
        assert_eq!(virtual_query(ptr as usize).state, MEM_FREE);
    }

    #[test]
    fn query_answers_a_range_no_record_covers_with_zeroed_fields() {
        let _guard = REGION_TEST_LOCK.lock().unwrap();
        // The test's own stack belongs to no region record, so the query
        // answers the free answer Windows gives an unreserved range.
        let stack = &0u8 as *const u8 as usize;
        let record = virtual_query(stack);
        assert_eq!(record.state, MEM_FREE);
        assert_eq!(
            (record.base, record.allocation_base, record.size),
            (0, 0, 0)
        );
        assert_eq!(
            (
                record.allocation_protect,
                record.protect,
                record.region_type
            ),
            (0, 0, 0)
        );
    }

    #[test]
    fn protect_answers_the_prior_protection_from_the_record_and_records_the_new_one() {
        let _guard = REGION_TEST_LOCK.lock().unwrap();
        let region = unsafe {
            virtual_alloc(
                std::ptr::null_mut(),
                4096,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        };
        assert!(!region.is_null());

        let mut prior = 0u32;
        let changed = unsafe { virtual_protect(region, 4096, PAGE_READONLY, &raw mut prior) };
        assert!(changed.is_true());
        // The answer names what the pages were before the call, not what the
        // call was asked to set.
        assert_eq!(prior, PAGE_READWRITE);
        // The record carries the new protection, and the allocation it was
        // allocated with stands untouched.
        assert_eq!(virtual_query(region as usize).protect, PAGE_READONLY);
        assert_eq!(
            virtual_query(region as usize).allocation_protect,
            PAGE_READWRITE
        );

        // The prior protection for the new round names the protection the
        // last call recorded.
        let mut prior = 0u32;
        let changed = unsafe { virtual_protect(region, 4096, PAGE_READWRITE, &raw mut prior) };
        assert!(changed.is_true());
        assert_eq!(prior, PAGE_READONLY);

        assert_eq!(unsafe { virtual_free(region, 0, MEM_RELEASE) }, BOOL::TRUE);
    }

    #[test]
    fn protect_and_query_land_the_guard_bit_on_the_region() {
        let _guard = REGION_TEST_LOCK.lock().unwrap();
        let region = unsafe {
            virtual_alloc(
                std::ptr::null_mut(),
                4096,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        };
        assert!(!region.is_null());

        let mut prior = 0u32;
        let changed =
            unsafe { virtual_protect(region, 4096, PAGE_READWRITE | PAGE_GUARD, &raw mut prior) };
        assert!(changed.is_true());
        assert_eq!(prior, PAGE_READWRITE);

        let record = virtual_query(region as usize);
        assert_eq!(record.protect, PAGE_READWRITE | PAGE_GUARD);
        // The guard modifier never reaches the allocation record.
        assert_eq!(record.allocation_protect, PAGE_READWRITE);

        // The guarded region still answers its own data: rine has no fault
        // stage for a guard page until issue #26's dispatcher lands.
        unsafe {
            *region = 0x5A;
            assert_eq!(*region, 0x5A);
        }

        assert_eq!(unsafe { virtual_free(region, 0, MEM_RELEASE) }, BOOL::TRUE);
    }

    #[test]
    fn alloc_accepts_the_guard_bit_and_reports_it() {
        let _guard = REGION_TEST_LOCK.lock().unwrap();
        let region = unsafe {
            virtual_alloc(
                std::ptr::null_mut(),
                4096,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE | PAGE_GUARD,
            )
        };
        assert!(!region.is_null());

        let record = virtual_query(region as usize);
        assert_eq!(record.protect, PAGE_READWRITE | PAGE_GUARD);
        assert_eq!(record.allocation_protect, PAGE_READWRITE);

        assert_eq!(unsafe { virtual_free(region, 0, MEM_RELEASE) }, BOOL::TRUE);
    }

    #[test]
    fn query_answers_a_mapped_image_region_not_free() {
        let _guard = REGION_TEST_LOCK.lock().unwrap();
        // A stand-in for a DLL the loader mapped: the module table's records
        // enter the table through `map_image_region`.
        const IMAGE_BASE: usize = 0x6_8000;
        map_image_region(IMAGE_BASE, 0x2000);

        let record = virtual_query(IMAGE_BASE + 0x1_000);
        assert_eq!(record.base, IMAGE_BASE);
        assert_eq!(record.allocation_base, IMAGE_BASE);
        assert_eq!(record.size, 0x2000);
        assert_eq!(record.state, MEM_IMAGE);
        assert_eq!(record.region_type, MEM_IMAGE);
        assert_eq!(record.allocation_protect, PAGE_WRITECOPY);

        unmap_image_region(IMAGE_BASE);
        assert_eq!(virtual_query(IMAGE_BASE + 0x1_000).state, MEM_FREE);
    }
}
