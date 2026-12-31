use std::alloc::Layout;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use rine_types::errors::BOOL;
use rine_types::handles::{HANDLE, HandleEntry, HeapState, handle_table};

pub const HEAP_ZERO_MEMORY: u32 = 0x00000008;

#[allow(dead_code)]
const HEAP_GENERATE_EXCEPTIONS: u32 = 0x00000004;
#[allow(dead_code)]
const HEAP_NO_SERIALIZE: u32 = 0x00000001;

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
