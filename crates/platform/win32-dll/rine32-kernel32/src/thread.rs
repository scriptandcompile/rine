use std::time::Duration;

use rine_common_kernel32::thread as common_thread;
use rine_types::errors::BOOL;
use rine_types::handles::HANDLE;
use rine_types::threading;

#[repr(C)]
struct UserDesc {
    entry_number: u32,
    base_addr: u32,
    limit: u32,
    flags: u32,
}

unsafe fn setup_child_teb() {
    const TEB_SIZE: usize = 0x1000;
    const PEB_SIZE: usize = 0x1000;
    const TEB_STACK_BASE: usize = 0x04;
    const TEB_STACK_LIMIT: usize = 0x08;
    const TEB_SELF: usize = 0x18;
    const TEB_PEB: usize = 0x30;
    const WINDOWS_TEB_STACK_BASE_HEADROOM_BYTES: u32 = 0x100000;
    const PAGE_ALIGNMENT_MASK: u32 = 0xFFF;
    const WINDOWS_TEB_STACK_RESERVE_BYTES: u32 = 0x200000;
    const USER_DESC_SEG_32BIT: u32 = 1 << 0;
    const USER_DESC_LIMIT_IN_PAGES: u32 = 1 << 4;
    const USER_DESC_USEABLE: u32 = 1 << 6;

    let teb_layout = std::alloc::Layout::from_size_align(TEB_SIZE, 16).unwrap();
    let peb_layout = std::alloc::Layout::from_size_align(PEB_SIZE, 16).unwrap();

    let teb = unsafe { std::alloc::alloc_zeroed(teb_layout) };
    assert!(!teb.is_null(), "failed to allocate child TEB");

    let peb = unsafe { std::alloc::alloc_zeroed(peb_layout) };
    assert!(!peb.is_null(), "failed to allocate child PEB");

    let stack_base: u32;
    unsafe {
        core::arch::asm!("mov {0:e}, esp", out(reg) stack_base);
    }
    let stack_base =
        stack_base.saturating_add(WINDOWS_TEB_STACK_BASE_HEADROOM_BYTES) & !PAGE_ALIGNMENT_MASK;
    let stack_limit = stack_base.saturating_sub(WINDOWS_TEB_STACK_RESERVE_BYTES);

    unsafe {
        std::ptr::write(teb.add(TEB_STACK_BASE) as *mut u32, stack_base);
        std::ptr::write(teb.add(TEB_STACK_LIMIT) as *mut u32, stack_limit);
        std::ptr::write(teb.add(TEB_SELF) as *mut u32, teb as u32);
        std::ptr::write(teb.add(TEB_PEB) as *mut u32, peb as u32);
    }

    // Install the descriptor on a fixed slot rather than letting the
    // kernel's auto-allocator pick one: on an ia32-compat process the
    // kernel hands out only two slots (the run-time loader took the one
    // below, and a third auto-install answers ENOSPC), and a nested
    // `CreateThread` chain starts where its creating thread's pool left
    // off, exhausting the pool on deep guest-thread nesting (issue #111).
    // An explicit install onto a slot that already answers a descriptor
    // always lands — the kernel replaces the slot's entry — and every OS
    // thread gets its own GDT copy on context switch, so each guest
    // thread installs slot 13 privately and they never see each other.
    const GDT_TLS_SLOT: u32 = 13;

    let mut user_desc = UserDesc {
        entry_number: GDT_TLS_SLOT,
        base_addr: teb as u32,
        limit: 0xFFFFF,
        flags: USER_DESC_SEG_32BIT | USER_DESC_LIMIT_IN_PAGES | USER_DESC_USEABLE,
    };

    let ret = unsafe {
        // x86 Linux installs thread-local segment descriptors via set_thread_area.
        // For Windows PE32 emulation, we bind FS to our fake TEB descriptor.
        libc::syscall(
            libc::SYS_set_thread_area,
            &mut user_desc as *mut UserDesc as *mut libc::c_void,
        )
    };
    assert!(ret == 0, "set_thread_area failed in child thread");

    let selector = ((user_desc.entry_number << 3) | 0x3) as u16;
    unsafe {
        // Load the descriptor selector into FS so PE32 TEB reads via fs: work.
        core::arch::asm!("mov fs, ax", in("ax") selector, options(nostack, preserves_flags));
    }
}

/// Windows thread start routine: `DWORD WINAPI ThreadProc(LPVOID)`.
type ThreadStartRoutine = unsafe extern "stdcall" fn(usize) -> u32;

/// Create and start a new thread, returning a handle and thread ID.
///
/// # Arguments
/// * `_security_attrs`: Ignored, must be zero.
/// * `_stack_size`: Ignored, must be zero (default stack size is used).
/// * `start_address`: Function pointer to the thread entry point, which must follow the windows x86 stdcall
///   calling convention and return a `DWORD` exit code.
/// * `parameter`: Argument passed to the thread entry point.
/// * `creation_flags`: Creation flags. `CREATE_SUSPENDED` holds the new
///   thread at its start gate until a `ResumeThread` drops the row's
///   suspend count to zero; the other flags ride the launch as the run
///   knows them.
/// * `thread_id_out`: Optional pointer to receive the new thread's ID.
///
/// # Safety
/// The caller must ensure that `start_address` is a valid function pointer with the correct signature and calling convention.
/// The caller must not pass invalid or non-zero values for `_security_attrs` and `_stack_size`.
/// The caller must ensure that `thread_id_out` is either null or a valid pointer to a `u32` variable.
/// The caller is responsible for closing the returned thread handle when it is no longer needed.
///
/// # Returns
/// A handle to the new thread, or `INVALID_HANDLE_VALUE` on failure.
/// The caller can use this handle with other synchronization functions and must close it with `CloseHandle` when done.
///
/// # Notes
/// Missing implementation features:
/// - `_security_attrs` and `_stack_size` semantics are ignored.
/// - Most creation flags beyond basic launch are not implemented.
/// - No Win32-accurate `GetLastError` mapping is provided for failure paths.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateThread(
    _security_attrs: usize,
    _stack_size: usize,
    start_address: usize,
    parameter: usize,
    creation_flags: u32,
    thread_id_out: *mut u32,
) -> HANDLE {
    let thread_id_out = unsafe { thread_id_out.as_mut() };
    common_thread::create_thread(
        start_address,
        parameter,
        creation_flags,
        thread_id_out,
        |start_address, parameter| {
            unsafe {
                setup_child_teb();
            }

            let start_fn: ThreadStartRoutine = unsafe { core::mem::transmute(start_address) };
            unsafe { start_fn(parameter) }
        },
    )
}

// Allocate a TLS index.
///
/// # Safety
/// The caller is responsible for calling `TlsFree` to release the index when it is no longer needed.
///
/// # Returns
/// A TLS index, or `TLS_OUT_OF_INDEXES` (0xFFFFFFFF) on failure.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn TlsAlloc() -> u32 {
    common_thread::tls_alloc()
}

/// Free a TLS index.
///
/// # Arguments
/// * `tls_index`: The TLS index to free, which must have been previously allocated by `TlsAlloc` and not already freed.
///
/// # Safety
/// The caller must ensure that `tls_index` is a valid index previously allocated by `TlsAlloc` and not already freed.
/// The caller is responsible for ensuring that no threads are currently using the TLS index before freeing it.
///
/// # Returns
/// `BOOL::TRUE` on success; `BOOL::FALSE` with `ERROR_INVALID_PARAMETER` for an index `TlsAlloc` never handed out or already freed.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn TlsFree(tls_index: u32) -> BOOL {
    common_thread::tls_free(tls_index)
}

/// Get the current thread's value for a TLS slot.
///
/// # Arguments
/// * `tls_index`: The TLS index to query, which must have been previously allocated by `TlsAlloc` and not already freed.
///
/// # Safety
/// The caller must ensure that `tls_index` is a valid index previously allocated by `TlsAlloc` and not already freed.
/// The caller is responsible for ensuring that the returned value is interpreted correctly based on how it was set with `TlsSetValue`.
///
/// # Returns
/// The value associated with the TLS index for the current thread, or 0 if the index is invalid or has not been set.
///
/// # Note
/// A 0 can also be a valid value set by `TlsSetValue`, so the caller should use `GetLastError` to distinguish between an
/// error and a valid 0 value if needed.
/// Currently, we do not set `GetLastError` to provide more information.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn TlsGetValue(tls_index: u32) -> usize {
    common_thread::tls_get_value(tls_index)
}

/// Set the current thread's value for a slot.
///
/// # Arguments
/// * `tls_index`: The TLS index to set, which must have been previously allocated by `TlsAlloc` and not already freed.
/// * `value`: The value to associate with the TLS index for the current thread. This can be any `usize` value, including 0.
///
/// # Safety
/// The caller must ensure that `tls_index` is a valid index previously allocated by `TlsAlloc` and not already freed.
/// The caller is responsible for ensuring that the value is interpreted correctly based on how it will be used when
/// retrieved with `TlsGetValue`.
/// The caller should also ensure that any necessary synchronization is performed when setting and getting TLS values
/// across threads, as appropriate for the application's logic.
///
/// # Returns
/// `BOOL::TRUE` on success, `BOOL::FALSE` on failure (e.g., invalid index).
///
/// # Notes
/// Missing implementation features:
/// - No Win32-accurate `GetLastError` mapping is provided for invalid TLS index failures.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn TlsSetValue(tls_index: u32, value: usize) -> BOOL {
    common_thread::tls_set_value(tls_index, value)
}

/// Cause the current thread to sleep for the specified duration.
///
/// # Arguments
/// * `duration`: The duration to sleep for.
///
/// # Safety
/// The caller is responsible for ensuring that sleeping is appropriate in the current context
/// (e.g., not holding locks that would cause deadlocks).
/// The caller should also be aware that sleeping does not guarantee precise timing and may be affected by system scheduling and load.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Sleep(milliseconds: u32) {
    let duration = Duration::from_millis(milliseconds as u64);
    common_thread::sleep(duration);
}

/// Get a pseudo-handle for the calling thread.
///
/// # Safety
/// This is not a real handle and cannot be used with all handle functions, but it can be used with certain functions that
/// specifically support it (e.g., `GetExitCodeThread`).
/// The caller should not attempt to close this handle or use it in contexts that require a real handle.
///
/// # Returns
/// A pseudo-handle value that represents the current thread.
/// This value is not a real handle and should only be used with functions that explicitly support it.
///
/// # Notes
/// Missing implementation features:
/// - The pseudo-handle is not currently mapped to a concrete thread entry in
///   the internal handle table.
/// - APIs expecting a queryable thread handle may still reject this pseudo-
///   handle instead of treating it as `GetCurrentThread()`.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetCurrentThread() -> HANDLE {
    common_thread::current_thread()
}

/// Get the current thread's ID.
///
/// # Safety
/// This is a unique identifier for the thread that can be used with certain APIs and for debugging purposes.
/// It is not a handle and cannot be used with handle-based APIs.
/// The thread ID is assigned by our implementation and is not guaranteed to match any OS-level thread ID,
/// but it is unique within the process and can be used to identify threads in logs and debugging tools.
///
/// # Returns
/// The current thread's ID as a `u32`.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetCurrentThreadId() -> u32 {
    common_thread::current_thread_id()
}

/// Get the exit code of a thread.
///
/// # Arguments
/// * `thread_handle`: A handle to the thread, which can be a real thread handle or the pseudo-handle returned by `current_thread()`.
/// * `exit_code_out`: Optional pointer to receive the thread's exit code.
///   If the thread is still active, this will be set to `STILL_ACTIVE` (259).
///
/// # Safety
/// The caller must ensure that `thread_handle` is a valid thread handle or the pseudo-handle for the current thread.
/// The caller must also ensure that `exit_code_out` is either null or a valid pointer to a `u32` variable.
/// The caller is responsible for interpreting the returned exit code correctly, especially if the thread is still
/// active (in which case it will be set to `STILL_ACTIVE`).
///
/// # Returns
/// `BOOL::TRUE` on success, with the thread's exit code written to `exit_code_out` if it is not null.
/// `BOOL::FALSE` on failure (e.g., invalid handle).
///
/// # Notes
/// Missing implementation features:
/// - No Win32-accurate `GetLastError` mapping is provided for invalid-handle
///   or null-output-pointer failures.
/// - No explicit access-right checks are enforced against per-handle granted
///   permissions.
/// - Pseudo-handle semantics (`GetCurrentThread`) are not normalized here.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetExitCodeThread(
    thread_handle: HANDLE,
    exit_code_out: *mut u32,
) -> BOOL {
    let exit_code_out = unsafe { exit_code_out.as_mut() };
    common_thread::get_exit_code_thread(thread_handle, exit_code_out)
}

/// Block the current thread until the specified handle is signalled or the timeout elapses.
///
/// # Arguments
/// * `handle`: A handle to wait on, which can be a thread handle, process handle, or synchronization object handle.
/// * `timeout_ms`: The timeout in milliseconds to wait, or `INFINITE` (0xFFFFFFFF) to wait indefinitely.
///
/// # Safety
/// The caller should be aware that the actual wait time may be affected by system scheduling and load, and that the
/// function may return before the timeout elapses if the handle is signalled.
///
/// # Returns
/// `WAIT_OBJECT_0` if the handle was signalled, `WAIT_TIMEOUT` if the timeout elapsed, or `WAIT_FAILED` on error.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WaitForSingleObject(handle: HANDLE, timeout_ms: u32) -> u32 {
    let duration = Duration::from_millis(timeout_ms as u64);
    common_thread::wait_for_single_object(handle, duration)
}

/// Block the current thread until one or all of the specified handles are signalled, or the timeout elapses.
///
/// # Arguments
/// * `count`: The number of handles in the array pointed to by `handles_ptr`.
/// * `handles_ptr`: Pointer to an array of handles to wait on, which can be thread handles, process handles,
///   or synchronization object handles.
/// * `wait_all`: If `BOOL::TRUE`, the function returns when all handles are signalled;
///   if `BOOL::FALSE`, it returns when any one handle is signalled.
/// * `timeout_ms`: The timeout in milliseconds to wait, or `INFINITE` (0xFFFFFFFF) to wait indefinitely.
///
/// # Safety
/// The caller must ensure that `handles_ptr` points to a valid array of `count` handles, and that each handle
/// is valid and of a type that can be waited on.
/// The caller should also be aware that the actual wait time may be affected by system scheduling and load,
/// and that the function may return before the timeout elapses if the specified condition is met (e.g., a handle is signalled).
///
/// # Returns
/// If `wait_all` is `BOOL::FALSE`, returns `WAIT_OBJECT_0 + i` if the handle at index `i` is signalled,
/// `WAIT_TIMEOUT` if the timeout elapsed, or `WAIT_FAILED` on error.
/// If `wait_all` is `BOOL::TRUE`, returns `WAIT_OBJECT_0` if all handles are signalled,
/// `WAIT_TIMEOUT` if the timeout elapsed, or `WAIT_FAILED` on error.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WaitForMultipleObjects(
    count: u32,
    handles_ptr: *const HANDLE,
    wait_all: BOOL,
    timeout_ms: u32,
) -> u32 {
    if handles_ptr.is_null() {
        return threading::WaitStatus::WAIT_FAILED.0;
    }

    let handles = unsafe { std::slice::from_raw_parts(handles_ptr, count as usize) };
    let duration = Duration::from_millis(timeout_ms as u64);
    common_thread::wait_for_multiple_objects(handles, wait_all.is_true(), duration)
}

// ── CreateRemoteThread ───────────────────────────────────────────

/// Create a thread in another process of the run.
///
/// # Arguments
/// * `process`: Handle of the process to create the thread in; only the
///   run's own process answers.
/// * `_thread_params`: Ignored thread-attribute size.
/// * `_stack_size`: Ignored stack reserve.
/// * `start_address`: Guest entry point the new thread runs.
/// * `parameter`: Argument passed to that entry point.
/// * `creation_flags`: `CREATE_SUSPENDED` and friends.
/// * `thread_id_out`: Receives the new thread's id.
///
/// # Safety
/// `process` must name a process of the run, and `start_address` a readable
/// guest entry point following the windows x86 stdcall calling convention.
///
/// # Returns
/// A thread handle for the run's own process; `HANDLE::NULL` on failure.
///
/// # Notes
/// **Partial implementation** — see [`common_thread::create_remote_thread`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateRemoteThread(
    process: HANDLE,
    _thread_params: usize,
    _stack_size: usize,
    start_address: usize,
    parameter: usize,
    creation_flags: u32,
    thread_id_out: *mut u32,
) -> HANDLE {
    let thread_id_out = unsafe { thread_id_out.as_mut() };
    common_thread::create_remote_thread(
        process,
        start_address,
        parameter,
        creation_flags,
        thread_id_out,
        |start_address, parameter| {
            unsafe {
                setup_child_teb();
            }
            let start_fn: ThreadStartRoutine = unsafe { core::mem::transmute(start_address) };
            unsafe { start_fn(parameter) }
        },
    )
}

// ── Suspending, resuming, and exiting ────────────────────────────

/// Suspend a thread, answering its new suspend count.
///
/// # Arguments
/// * `thread`: Handle of the thread to suspend.
///
/// # Safety
/// `thread` must name a `CreateThread` row of the kernel handle space.
///
/// # Returns
/// The previous suspend count — see [`common_thread::suspend_thread`].
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SuspendThread(thread: HANDLE) -> u32 {
    common_thread::suspend_thread(thread)
}

/// Resume a suspended thread, answering its previous suspend count.
///
/// # Arguments
/// * `thread`: Handle of the thread to resume.
///
/// # Safety
/// `thread` must name a `CreateThread` row of the kernel handle space.
///
/// # Returns
/// The previous suspend count — see [`common_thread::resume_thread`].
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ResumeThread(thread: HANDLE) -> u32 {
    common_thread::resume_thread(thread)
}

/// End a thread, storing its exit code.
///
/// # Arguments
/// * `thread`: Handle of the thread to end.
/// * `exit_code`: Exit code the thread answers with.
///
/// # Safety
/// `thread` must name a `CreateThread` row of the kernel handle space.
///
/// # Returns
/// `BOOL::TRUE` on success — see [`common_thread::terminate_thread`].
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn TerminateThread(thread: HANDLE, exit_code: u32) -> BOOL {
    common_thread::terminate_thread(thread, exit_code)
}

/// End the calling thread, storing its exit code.
///
/// # Arguments
/// * `exit_code`: Exit code the thread answers with.
///
/// # Safety
/// The calling thread's contract is its own: nothing to check.
///
/// # Notes
/// See [`common_thread::exit_thread`]: rine has no way to stop the calling
/// host thread part way through its instructions.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ExitThread(exit_code: u32) {
    common_thread::exit_thread(exit_code)
}

// ── Priority and processor placement ─────────────────────────────

/// Read a thread's scheduling priority.
///
/// # Arguments
/// * `thread`: Handle of the thread to read.
///
/// # Safety
/// `thread` must name a thread row or the `GetCurrentThread` pseudo-handle.
///
/// # Returns
/// The priority — see [`common_thread::get_thread_priority`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetThreadPriority(thread: HANDLE) -> i32 {
    common_thread::get_thread_priority(thread)
}

/// Set a thread's scheduling priority.
///
/// # Arguments
/// * `thread`: Handle of the thread to steer.
/// * `priority`: A priority value the call accepts.
///
/// # Safety
/// `thread` must name a thread row or the `GetCurrentThread` pseudo-handle.
///
/// # Returns
/// `BOOL::TRUE` on success — see [`common_thread::set_thread_priority`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetThreadPriority(thread: HANDLE, priority: i32) -> BOOL {
    common_thread::set_thread_priority(thread, priority)
}

/// Suggest a processor for a thread.
///
/// # Arguments
/// * `thread`: Handle of the thread to steer.
/// * `ideal_processor`: Processor number to suggest.
///
/// # Safety
/// `thread` must name a thread row or the `GetCurrentThread` pseudo-handle.
///
/// # Returns
/// The previous suggestion — see [`common_thread::set_thread_ideal_processor`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetThreadIdealProcessor(
    thread: HANDLE,
    ideal_processor: u32,
) -> u32 {
    common_thread::set_thread_ideal_processor(thread, ideal_processor)
}

/// Set a thread's processor affinity mask.
///
/// # Arguments
/// * `thread`: Handle of the thread to steer.
/// * `affinity_mask`: Bitmask of processors the thread may run on.
///
/// # Safety
/// `thread` must name a thread row or the `GetCurrentThread` pseudo-handle.
///
/// # Returns
/// The previous mask — see [`common_thread::set_thread_affinity_mask`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetThreadAffinityMask(thread: HANDLE, affinity_mask: u32) -> u32 {
    common_thread::set_thread_affinity_mask(thread, affinity_mask as usize) as u32
}

/// Read the process and system processor affinity masks.
///
/// # Arguments
/// * `process`: Handle of the process to read.
/// * `process_mask`: Receives the process mask.
/// * `system_mask`: Receives the system mask.
///
/// # Safety
/// Both output pointers must be writable when given.
///
/// # Returns
/// `BOOL::TRUE` on success — see [`common_thread::get_process_affinity_mask`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProcessAffinityMask(
    process: HANDLE,
    process_mask: *mut u32,
    system_mask: *mut u32,
) -> BOOL {
    let (mut process_value, mut system_value) = (0usize, 0usize);
    let answered = common_thread::get_process_affinity_mask(
        process,
        unsafe { process_mask.as_mut() }.map(|_| &mut process_value),
        unsafe { system_mask.as_mut() }.map(|_| &mut system_value),
    );
    if answered.is_true() {
        if let Some(process_mask) = unsafe { process_mask.as_mut() } {
            *process_mask = process_value as u32;
        }
        if let Some(system_mask) = unsafe { system_mask.as_mut() } {
            *system_mask = system_value as u32;
        }
    }
    answered
}

/// Read the stack bounds of the asking-for thread.
///
/// # Arguments
/// * `stack_low`: Receives the lower bound of the thread's stack range.
/// * `stack_high`: Receives the upper bound of the thread's stack range.
///
/// # Safety
/// Both output pointers must be writable when given.
///
/// # Returns
/// `BOOL::TRUE` on success — see [`common_thread::get_current_thread_stack_limits`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetCurrentThreadStackLimits(
    stack_low: *mut u32,
    stack_high: *mut u32,
) -> BOOL {
    unsafe {
        common_thread::get_current_thread_stack_limits(
            stack_low.cast::<usize>(),
            stack_high.cast::<usize>(),
            fake_teb_stack_bounds(),
        )
    }
}

/// Read the stack window the calling thread's `fs`-named fake TEB answers:
/// the TIB's stack-limit and stack-base fields, in that order (issue #111).
fn fake_teb_stack_bounds() -> (usize, usize) {
    // The x86 TIB offsets the setup sites wrote.
    const TIB_STACK_LIMIT: u32 = 0x08;
    const TIB_STACK_BASE: u32 = 0x04;

    let stack_limit: u32;
    let stack_base: u32;
    unsafe {
        core::arch::asm!(
            "mov {0}, fs:[{1}]",
            "mov {2}, fs:[{3}]",
            out(reg) stack_limit,
            in(reg) TIB_STACK_LIMIT,
            out(reg) stack_base,
            in(reg) TIB_STACK_BASE,
            options(nostack),
        );
    }
    (stack_limit as usize, stack_base as usize)
}

/// Read a thread's creation, exit, kernel, and user times.
///
/// # Arguments
/// * `thread`: Handle of the thread to read.
/// * `creation_time`: Receives the creation time.
/// * `exit_time`: Receives the exit time.
/// * `kernel_time`: Receives the kernel-mode time.
/// * `user_time`: Receives the user-mode time.
///
/// # Safety
/// The four output pointers must be writable `FILETIME` slots when given.
///
/// # Returns
/// `BOOL::TRUE` on success — see [`common_thread::get_thread_times`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetThreadTimes(
    thread: HANDLE,
    creation_time: *mut u64,
    exit_time: *mut u64,
    kernel_time: *mut u64,
    user_time: *mut u64,
) -> BOOL {
    common_thread::get_thread_times(
        thread,
        unsafe { creation_time.as_mut() },
        unsafe { exit_time.as_mut() },
        unsafe { kernel_time.as_mut() },
        unsafe { user_time.as_mut() },
    )
}

// ── Thread context and selector entries ──────────────────────────

/// Read a thread's `CONTEXT` structure.
///
/// # Arguments
/// * `thread`: Handle of the thread whose context would be read.
/// * `_context`: Receives the thread's context record.
///
/// # Safety
/// `thread` must name a thread row; `_context` must be a writable `CONTEXT`
/// block when given.
///
/// # Returns
/// `BOOL::FALSE` — see [`common_thread::thread_context_handle_ok`].
#[rine_dlls::stubbed]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetThreadContext(thread: HANDLE, _context: *mut u8) -> BOOL {
    // The check lands `ERROR_INVALID_HANDLE` on a handle naming no thread
    // row; either way the emulator answers false.
    let _ = common_thread::thread_context_handle_ok(thread);
    BOOL::FALSE
}

/// Set a thread's `CONTEXT` structure.
///
/// # Arguments
/// * `thread`: Handle of the thread whose context would be written.
/// * `_context`: The context record to write.
///
/// # Safety
/// `thread` must name a thread row; `_context` must be a readable `CONTEXT`
/// block when given.
///
/// # Returns
/// `BOOL::FALSE` — see [`common_thread::thread_context_handle_ok`].
#[rine_dlls::stubbed]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetThreadContext(thread: HANDLE, _context: *const u8) -> BOOL {
    // The check lands `ERROR_INVALID_HANDLE` on a handle naming no thread
    // row; either way the emulator answers false.
    let _ = common_thread::thread_context_handle_ok(thread);
    BOOL::FALSE
}

/// Look up a thread's segment-descriptor entry by selector.
///
/// # Arguments
/// * `thread`: Handle of the thread whose descriptor table would be read.
/// * `_selector`: The selector value to look up.
/// * `_entry`: Receives the descriptor entry.
///
/// # Safety
/// `thread` must name a thread row; `_entry` must be a writable
/// `LDT_ENTRY` slot when given.
///
/// # Returns
/// `BOOL::FALSE` — see [`common_thread::thread_selector_handle_ok`].
#[rine_dlls::stubbed]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetThreadSelectorEntry(
    thread: HANDLE,
    _selector: u32,
    _entry: *mut u8,
) -> BOOL {
    // The check lands `ERROR_INVALID_HANDLE` on a handle naming no thread
    // row; either way the emulator answers false.
    let _ = common_thread::thread_selector_handle_ok(thread);
    BOOL::FALSE
}
