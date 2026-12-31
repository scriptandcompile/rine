use std::alloc::Layout;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, Once, OnceLock};

use rine_types::errors::BOOL;
use rine_types::handles::{HANDLE, HGLOBAL, HLOCAL, HandleEntry, HeapState, handle_table};

pub const HEAP_ZERO_MEMORY: u32 = 0x00000008;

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

#[allow(dead_code)]
const HEAP_GENERATE_EXCEPTIONS: u32 = 0x00000004;
#[allow(dead_code)]
const HEAP_NO_SERIALIZE: u32 = 0x00000001;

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
/// Allocates fixed memory for `GlobalAlloc` and `GlobalReAlloc`.
pub const GMEM_FIXED: u32 = 0x00000000;
/// Initializes memory to zero for `GlobalAlloc` and `GlobalReAlloc`.
pub const GMEM_ZEROINIT: u32 = 0x00000040;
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

/// The run's default heap: the row the session's kernel handle space keeps
/// for it, taken at the first use (issue #88, roadmap R10b).
#[derive(Default)]
struct DefaultHeap {
    handle: OnceLock<HANDLE>,
}

/// The default process heap, used by HeapAlloc with a null heap handle.
/// This is lazily initialized on first use.
///
// Owner: the memory module, which `HeapAlloc`/`HeapFree` drive; the cell
// holds the default heap's handle — the value of the row the session's
// kernel handle space keeps — taken at the first use. The run's session
// state bundle owns the cell (issue #88, roadmap R10b).
pub fn default_heap() -> HANDLE {
    *rine_types::session_state::state_cell(DefaultHeap::default)
        .handle
        .get_or_init(|| {
            handle_table().insert(HandleEntry::Heap(HeapState {
                allocations: Mutex::new(HashMap::new()),
                flags: 0,
            }))
        })
}

/// Create a new private heap.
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
/// On success, returns a handle to the newly created heap. On failure, returns `None`.
///
/// # Note
/// The default process heap returned by GetProcessHeap cannot be created or destroyed using
/// HeapCreate or HeapDestroy, and attempting to do so will fail.
pub unsafe fn heap_create(options: u32) -> Option<HANDLE> {
    let heap = HeapState {
        allocations: Mutex::new(HashMap::new()),
        flags: options,
    };
    let handle = handle_table().insert(HandleEntry::Heap(heap));

    rine_types::dev_notify!(on_handle_created(
        handle.as_raw() as i64,
        "Heap",
        &format!("flags={options:#x}")
    ));

    Some(handle)
}

/// The default process heap, used by HeapAlloc with a null heap handle.
/// This is lazily initialized on first use.
///
/// # Arguments
/// * `heap_handle` - A handle to the heap from which the memory will be allocated, returned by HeapCreate or GetProcessHeap.
///   If this parameter is `NULL` (0), the default process heap is used.
/// * `flags` - Allocation options. Supported flags:
///   * `HEAP_ZERO_MEMORY` (0x00000008): If this flag is specified, the allocated memory will be initialized to zero.
/// * `size` - The number of bytes to allocate. If this parameter is zero, the function allocates the minimum possible size (1 byte).
///
/// # Note
/// The default process heap cannot be destroyed, and attempting to do so will fail.
pub fn heap_alloc(heap_handle: HANDLE, flags: u32, size: usize) -> *mut u8 {
    let align = std::mem::align_of::<usize>(); // pointer-width alignment
    let layout = match Layout::from_size_align(size, align) {
        Ok(l) => l,
        Err(_) => return std::ptr::null_mut(),
    };

    let ptr = unsafe { std::alloc::alloc(layout) };
    if ptr.is_null() {
        return std::ptr::null_mut();
    }

    if flags & HEAP_ZERO_MEMORY != 0 {
        unsafe { std::ptr::write_bytes(ptr, 0, size) };
    }

    // Track the allocation in the heap's state.

    handle_table().with_heap(heap_handle, |state| {
        state
            .allocations
            .lock()
            .unwrap()
            .insert(ptr as usize, (size, align));
    });

    // A heap block is not a region the region table knows: its traffic names
    // no region record (issue #78, roadmap R8g).
    rine_types::dev_notify!(on_memory_allocated(
        ptr as u64,
        size as u64,
        "HeapAlloc",
        None
    ));

    ptr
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
pub unsafe fn heap_free(heap_handle: HANDLE, _flags: u32, ptr: *mut u8) -> BOOL {
    if ptr.is_null() {
        return BOOL::TRUE;
    }

    let removed = handle_table().with_heap(heap_handle, |state| {
        state.allocations.lock().unwrap().remove(&(ptr as usize))
    });

    match removed {
        Some(Some((size, align))) => {
            if let Ok(layout) = Layout::from_size_align(size, align) {
                unsafe { std::alloc::dealloc(ptr, layout) };
            }
            rine_types::dev_notify!(on_memory_freed(ptr as u64, size as u64, "HeapFree", None));
            BOOL::TRUE
        }
        _ => BOOL::FALSE,
    }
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
pub unsafe fn heap_realloc(
    heap_handle: HANDLE,
    flags: u32,
    ptr: *mut u8,
    new_size: usize,
) -> *mut u8 {
    if ptr.is_null() {
        return heap_alloc(heap_handle, flags, new_size);
    }

    let actual_new_size = if new_size == 0 { 1 } else { new_size };

    // Look up old allocation.
    let old_info = handle_table().with_heap(heap_handle, |state| {
        state
            .allocations
            .lock()
            .unwrap()
            .get(&(ptr as usize))
            .copied()
    });

    let (old_size, old_align) = match old_info {
        Some(Some(info)) => info,
        _ => return std::ptr::null_mut(),
    };

    let old_layout = match Layout::from_size_align(old_size, old_align) {
        Ok(l) => l,
        Err(_) => return std::ptr::null_mut(),
    };

    let new_ptr = unsafe { std::alloc::realloc(ptr, old_layout, actual_new_size) };
    if new_ptr.is_null() {
        return std::ptr::null_mut();
    }

    // Zero the extra bytes if requested.
    if flags & HEAP_ZERO_MEMORY != 0 && actual_new_size > old_size {
        unsafe {
            std::ptr::write_bytes(new_ptr.add(old_size), 0, actual_new_size - old_size);
        }
    }

    // Update tracking.
    handle_table().with_heap(heap_handle, |state| {
        let mut allocs = state.allocations.lock().unwrap();
        allocs.remove(&(ptr as usize));
        allocs.insert(new_ptr as usize, (actual_new_size, old_align));
    });

    rine_types::dev_notify!(on_memory_freed(
        ptr as u64,
        old_size as u64,
        "HeapReAlloc",
        None
    ));
    rine_types::dev_notify!(on_memory_allocated(
        new_ptr as u64,
        actual_new_size as u64,
        "HeapReAlloc",
        None,
    ));

    new_ptr
}

/// Destroy a heap created by HeapCreate, freeing all outstanding allocations from the heap in the process.
///
/// # Arguments
/// * `heap_handle` - A handle to the heap to destroy, returned by HeapCreate.
///
/// # Note
/// The default process heap cannot be destroyed, and attempting to do so will fail.
pub fn heap_destroy(heap_handle: HANDLE) -> BOOL {
    // Don't allow destroying the default process heap.
    if heap_handle == default_heap() {
        return BOOL::FALSE;
    }

    match handle_table().remove(heap_handle) {
        Some(HandleEntry::Heap(state)) => {
            // Free all outstanding allocations.
            let allocs = state.allocations.lock().unwrap();
            for (&addr, &(size, align)) in allocs.iter() {
                if let Ok(layout) = Layout::from_size_align(size, align) {
                    unsafe { std::alloc::dealloc(addr as *mut u8, layout) };
                }
                rine_types::dev_notify!(on_memory_freed(
                    addr as u64,
                    size as u64,
                    "HeapDestroy",
                    None
                ));
            }
            BOOL::TRUE
        }
        Some(HandleEntry::Window(_)) => {
            // Window handles should not be destroyed via HeapDestroy.
            BOOL::FALSE
        }
        Some(other) => {
            // Put it back — wasn't a heap handle.
            handle_table().insert(other);
            BOOL::FALSE
        }
        None => BOOL::FALSE,
    }
}

/// Return the size of a memory block allocated from a heap by HeapAlloc.
///
/// # Arguments
/// * `heap_handle` - A handle to the heap from which the memory was allocated, returned by HeapCreate or GetProcessHeap.
/// * `flags` - This parameter is reserved and must be 0.
/// * `ptr` - A pointer to the memory block allocated by HeapAlloc.
///
/// # Returns
/// If the function succeeds, the return value is the size of the allocated memory block, in bytes.
/// If the function fails, the return value is `(SIZE_MAX)` (the maximum possible value for a `size_t`),
/// and extended error information should be (but currently cannot) be obtained by calling GetLastError.
///
/// # Notes
/// * The caller must ensure that `heap_handle` is a valid handle returned by HeapCreate or GetProcessHeap,
///   and that there are no outstanding allocations from the heap.
/// * The default process heap cannot be destroyed, and attempting to do so will fail, but this function can
///   still be used to query the size of allocations from the default heap.
/// * Missing implementation features:
///   * Reserved `flags` validation/behavior is not implemented.
///   * No Win32-accurate `GetLastError` mapping is provided for invalid handle or pointer cases.
pub fn heap_size(heap_handle: HANDLE, _flags: u32, ptr: *const u8) -> usize {
    let result = handle_table().with_heap(heap_handle, |state| {
        let allocs = state.allocations.lock().unwrap();
        allocs.get(&(ptr as usize)).map(|&(size, _)| size)
    });

    match result {
        Some(Some(size)) => size,
        _ => usize::MAX,
    }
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
