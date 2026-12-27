//! kernel32 threading: CreateThread, TLS, Wait*, GetCurrentThread, Sleep.

use std::alloc::{Layout, alloc_zeroed};
use std::ptr;
use std::time::Duration;

use rine_common_kernel32::thread as common_thread;
use rine_types::errors::BOOL;
use rine_types::handles::HANDLE;
use rine_types::threading;

use tracing::debug;

/// Allocate and install a TEB for the current (child) thread.
///
/// # Safety
/// Must be called exactly once per thread, before any PE code runs.
unsafe fn setup_child_teb() {
    const TEB_SIZE: usize = 0x1000;
    const PEB_SIZE: usize = 0x1000;
    const TIB_STACK_BASE: usize = 0x08;
    const TIB_STACK_LIMIT: usize = 0x10;
    const TEB_SELF: usize = 0x30;
    const TEB_PEB: usize = 0x60;
    const ARCH_SET_GS: i32 = 0x1001;
    const WINDOWS_TEB_STACK_BASE_HEADROOM_BYTES: u64 = 0x100000;
    const PAGE_ALIGNMENT_MASK: u64 = 0xFFF;
    const WINDOWS_TEB_STACK_RESERVE_BYTES: u64 = 0x200000;

    let layout = Layout::from_size_align(TEB_SIZE, 16).unwrap();
    let teb = unsafe { alloc_zeroed(layout) };
    assert!(!teb.is_null(), "failed to allocate child TEB");

    let peb_layout = Layout::from_size_align(PEB_SIZE, 16).unwrap();
    let peb = unsafe { alloc_zeroed(peb_layout) };
    assert!(!peb.is_null(), "failed to allocate child PEB");

    unsafe {
        let stack_base: u64;
        core::arch::asm!("mov {}, rsp", out(reg) stack_base);
        let stack_base =
            stack_base.saturating_add(WINDOWS_TEB_STACK_BASE_HEADROOM_BYTES) & !PAGE_ALIGNMENT_MASK;
        let stack_limit = stack_base.saturating_sub(WINDOWS_TEB_STACK_RESERVE_BYTES);

        ptr::write(teb.add(TIB_STACK_BASE) as *mut u64, stack_base);
        ptr::write(teb.add(TIB_STACK_LIMIT) as *mut u64, stack_limit);
        ptr::write(teb.add(TEB_SELF) as *mut u64, teb as u64);
        ptr::write(teb.add(TEB_PEB) as *mut u64, peb as u64);
    }

    let ret = unsafe {
        // x86_64 Linux uses arch_prctl to install the per-thread GS base.
        // We emulate the Windows x64 TEB by pointing GS at our fake TEB page.
        libc::syscall(
            libc::SYS_arch_prctl,
            ARCH_SET_GS as libc::c_ulong,
            teb as u64,
        )
    };
    assert!(ret == 0, "arch_prctl(ARCH_SET_GS) failed in child thread");

    debug!(
        teb = format_args!("{teb:#p}"),
        "child thread TEB initialized"
    );
}

// ── CreateThread ─────────────────────────────────────────────────

/// Windows thread start routine: `DWORD WINAPI ThreadProc(LPVOID)`.
type ThreadStartRoutine = unsafe extern "win64" fn(usize) -> u32;

/// Create and start a new thread, returning a handle and thread ID.
///
/// # Arguments
/// * `_security_attrs`: Ignored, must be zero.
/// * `_stack_size`: Ignored, must be zero (default stack size is used).
/// * `start_address`: Function pointer to the thread entry point, which must follow the Windows x64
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
pub unsafe extern "win64" fn CreateThread(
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
        |start_address, parameter| unsafe {
            setup_child_teb();
            let start_fn: ThreadStartRoutine = core::mem::transmute(start_address);
            start_fn(parameter)
        },
    )
}

// ── TLS ──────────────────────────────────────────────────────────

/// Allocate a TLS index.
///
/// # Safety
/// The caller is responsible for calling `TlsFree` to release the index when it is no longer needed.
///
/// # Returns
/// A TLS index, or `TLS_OUT_OF_INDEXES` (0xFFFFFFFF) on failure.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TlsAlloc() -> u32 {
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
pub unsafe extern "win64" fn TlsFree(tls_index: u32) -> BOOL {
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
pub unsafe extern "win64" fn TlsGetValue(tls_index: u32) -> usize {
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
pub unsafe extern "win64" fn TlsSetValue(tls_index: u32, value: usize) -> BOOL {
    common_thread::tls_set_value(tls_index, value)
}

// ── Sleep ────────────────────────────────────────────────────────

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
pub unsafe extern "win64" fn Sleep(milliseconds: u32) {
    let duration = Duration::from_millis(milliseconds as u64);
    common_thread::sleep(duration)
}

// ── Thread query ─────────────────────────────────────────────────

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
pub unsafe extern "win64" fn GetCurrentThread() -> HANDLE {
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
pub unsafe extern "win64" fn GetCurrentThreadId() -> u32 {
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
pub unsafe extern "win64" fn GetExitCodeThread(
    thread_handle: HANDLE,
    exit_code_out: *mut u32,
) -> BOOL {
    let exit_code_out = unsafe { exit_code_out.as_mut() };
    common_thread::get_exit_code_thread(thread_handle, exit_code_out)
}

// ── Wait ─────────────────────────────────────────────────────────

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
pub unsafe extern "win64" fn WaitForSingleObject(handle: HANDLE, timeout_ms: u32) -> u32 {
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
pub unsafe extern "win64" fn WaitForMultipleObjects(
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
/// guest entry point following the Windows x64 calling convention.
///
/// # Returns
/// A thread handle for the run's own process; `HANDLE::NULL` on failure.
///
/// # Notes
/// **Partial implementation** — see [`common_thread::create_remote_thread`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateRemoteThread(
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
        |start_address, parameter| unsafe {
            setup_child_teb();
            let start_fn: ThreadStartRoutine = core::mem::transmute(start_address);
            start_fn(parameter)
        },
    )
}

// ── Suspending and resuming ──────────────────────────────────────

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
pub unsafe extern "win64" fn SuspendThread(thread: HANDLE) -> u32 {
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
pub unsafe extern "win64" fn ResumeThread(thread: HANDLE) -> u32 {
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
pub unsafe extern "win64" fn TerminateThread(thread: HANDLE, exit_code: u32) -> BOOL {
    common_thread::terminate_thread(thread, exit_code)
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
pub unsafe extern "win64" fn GetThreadPriority(thread: HANDLE) -> i32 {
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
pub unsafe extern "win64" fn SetThreadPriority(thread: HANDLE, priority: i32) -> BOOL {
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
pub unsafe extern "win64" fn SetThreadIdealProcessor(thread: HANDLE, ideal_processor: u32) -> u32 {
    // A 64-bit guest names processors inside its group's 64-processor
    // space: `MAXIMUM_PROCESSORS` answers 64 for the x64 headers (issue #112).
    common_thread::set_thread_ideal_processor(thread, ideal_processor, 64)
}

/// Set a thread's processor affinity mask.
///
/// # Arguments
/// * `thread`: Handle of the thread to steer.
/// * `affinity_mask`: Bitmask of processors the thread may run on, the
///   `DWORD_PTR` width the Win64 export carries.
///
/// # Safety
/// `thread` must name a thread row or the `GetCurrentThread` pseudo-handle.
///
/// # Returns
/// The previous mask — see [`common_thread::set_thread_affinity_mask`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetThreadAffinityMask(thread: HANDLE, affinity_mask: usize) -> usize {
    common_thread::set_thread_affinity_mask(thread, affinity_mask)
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
pub unsafe extern "win64" fn GetProcessAffinityMask(
    process: HANDLE,
    process_mask: *mut usize,
    system_mask: *mut usize,
) -> BOOL {
    common_thread::get_process_affinity_mask(process, unsafe { process_mask.as_mut() }, unsafe {
        system_mask.as_mut()
    })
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
pub unsafe extern "win64" fn GetCurrentThreadStackLimits(
    stack_low: *mut usize,
    stack_high: *mut usize,
) -> BOOL {
    unsafe {
        common_thread::get_current_thread_stack_limits(
            stack_low,
            stack_high,
            fake_teb_stack_bounds(),
        )
    }
}

/// Read the stack window the calling thread's `gs`-named fake TEB answers:
/// the TIB's stack-limit and stack-base fields, in that order (issue #111).
fn fake_teb_stack_bounds() -> (usize, usize) {
    // The x64 TIB offsets the setup sites wrote.
    const TIB_STACK_LIMIT: usize = 0x10;
    const TIB_STACK_BASE: usize = 0x08;

    let stack_limit: u64;
    let stack_base: u64;
    unsafe {
        core::arch::asm!(
            "mov {0}, gs:[{1}]",
            "mov {2}, gs:[{3}]",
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
pub unsafe extern "win64" fn GetThreadTimes(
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

/// Open a handle for an existing thread by id, landing the rights the
/// call names on the answer handle.
///
/// # Arguments
/// * `access`: The rights the answer handle grants.
/// * `inherit_handle`: Win32's handle-inheritance flag.
/// * `thread_id`: The thread id naming the thread to open.
///
/// # Safety
/// `thread_id` names a thread of the run; the access mask needs no
/// contract beyond its bits.
///
/// # Returns
/// A handle standing for the thread, or `HANDLE::NULL` with
/// `ERROR_INVALID_PARAMETER` for an id naming no thread — see
/// [`common_thread::open_thread`].
///
/// # Notes
/// Missing implementation features:
/// - `inherit_handle` is not recorded: the row lands as if the handle
///   were not inherited.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OpenThread(
    access: u32,
    inherit_handle: BOOL,
    thread_id: u32,
) -> HANDLE {
    common_thread::open_thread(access, inherit_handle.0 != 0, thread_id)
}

/// Read whether priority boost stands disabled for a thread.
///
/// # Arguments
/// * `thread`: Handle of the thread to read.
/// * `disabled_out`: Receives the boost state.
///
/// # Safety
/// `thread` must name a thread row or the `GetCurrentThread`
/// pseudo-handle; `disabled_out` must be writable when given.
///
/// # Returns
/// `BOOL::TRUE` with the state landed — see
/// [`common_thread::get_thread_priority_boost`].
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetThreadPriorityBoost(
    thread: HANDLE,
    disabled_out: *mut u32,
) -> BOOL {
    common_thread::get_thread_priority_boost(thread, unsafe { disabled_out.as_mut() })
}

/// Land a thread's priority-boost state.
///
/// # Arguments
/// * `thread`: Handle of the thread to land.
/// * `disable_boost`: True stands boost disabled, false stands it
///   enabled.
///
/// # Safety
/// `thread` must name a thread row or the `GetCurrentThread`
/// pseudo-handle.
///
/// # Returns
/// `BOOL::TRUE` with the state landed — see
/// [`common_thread::set_thread_priority_boost`].
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetThreadPriorityBoost(thread: HANDLE, disable_boost: BOOL) -> BOOL {
    common_thread::set_thread_priority_boost(thread, disable_boost.0 != 0)
}

/// Read the calling thread's error mode.
///
/// # Safety
/// This call reads nothing from the guest's memory.
///
/// # Returns
/// The mode's `SEM_*` bits — see [`common_thread::get_thread_error_mode`].
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetThreadErrorMode() -> u32 {
    common_thread::get_thread_error_mode()
}

/// Land the calling thread's error mode, answering with the mode the
/// call replaced.
///
/// # Arguments
/// * `mode`: The `SEM_*` bits to stand.
/// * `old_mode_out`: Receives the mode the call replaced.
///
/// # Safety
/// `old_mode_out` must be writable when given.
///
/// # Returns
/// `BOOL::TRUE` with the mode landed — see
/// [`common_thread::set_thread_error_mode`].
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetThreadErrorMode(mode: u32, old_mode_out: *mut u32) -> BOOL {
    common_thread::set_thread_error_mode(mode, unsafe { old_mode_out.as_mut() })
}

/// Allocate a fiber local storage index.
///
/// # Arguments
/// * `callback`: The fiber-free notification entry Windows registers,
///   which rine answers nothing from.
///
/// # Safety
/// `callback` may be null; the call never reads it.
///
/// # Returns
/// A live FLS index, or `TLS_OUT_OF_INDEXES` when the index space runs
/// out — see [`common_thread::fls_alloc`].
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FlsAlloc(callback: *mut core::ffi::c_void) -> u32 {
    let _ = callback;
    common_thread::fls_alloc()
}

/// Free a fiber local storage index.
///
/// # Arguments
/// * `fls_index`: The FLS index to reclaim.
///
/// # Safety
/// The argument is only an index number; the call reads no guest memory.
///
/// # Returns
/// `BOOL::TRUE` with the index reclaimed — see [`common_thread::fls_free`].
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FlsFree(fls_index: u32) -> BOOL {
    common_thread::fls_free(fls_index)
}

/// Read the calling thread's value for an FLS slot.
///
/// # Arguments
/// * `fls_index`: The FLS index to read.
///
/// # Safety
/// The argument is only an index number; the call reads no guest memory.
///
/// # Returns
/// The slot's value — see [`common_thread::fls_get_value`].
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FlsGetValue(fls_index: u32) -> usize {
    common_thread::fls_get_value(fls_index)
}

/// Set the calling thread's value for an FLS slot.
///
/// # Arguments
/// * `fls_index`: The FLS index to land.
/// * `value`: The value to land.
///
/// # Safety
/// Both arguments are plain numbers; the call reads no guest memory.
///
/// # Returns
/// `BOOL::TRUE` with the value landed — see [`common_thread::fls_set_value`].
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FlsSetValue(fls_index: u32, value: usize) -> BOOL {
    common_thread::fls_set_value(fls_index, value)
}

/// Register a wait callback for an object.
///
/// # Arguments
/// * `wait_handle_out`: Receives the registration handle
///   `UnregisterWait` takes.
/// * `event`: The handle the registration waits on.
/// * `callback`: The entry the registration calls with the context and
///   the timer-or-fired answer.
/// * `context`: Argument handed to that entry.
/// * `timeout_ms`: Timeout in milliseconds, or `INFINITE`.
/// * `flags`: The `WT_EXECUTE*` flags.
///
/// # Safety
/// `wait_handle_out` must be writable when given; `event` must name a
/// waitable row; `callback` and `context` must stand readable for the
/// callback's call.
///
/// # Returns
/// `BOOL::TRUE` with the registration landed — see
/// [`common_thread::register_wait_for_single_object`].
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn RegisterWaitForSingleObject(
    wait_handle_out: *mut HANDLE,
    event: HANDLE,
    callback: *mut core::ffi::c_void,
    context: *mut core::ffi::c_void,
    timeout_ms: u32,
    flags: u32,
) -> BOOL {
    common_thread::register_wait_for_single_object(
        unsafe { wait_handle_out.as_mut() },
        event,
        callback as usize,
        context as usize,
        timeout_ms,
        flags,
    )
}

/// Cancel a wait registration.
///
/// # Arguments
/// * `wait_handle`: The registration handle to cancel.
///
/// # Safety
/// `wait_handle` must be a handle this run handed out earlier.
///
/// # Returns
/// `BOOL::TRUE` with the registration gone — see
/// [`common_thread::unregister_wait`].
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn UnregisterWait(wait_handle: HANDLE) -> BOOL {
    common_thread::unregister_wait(wait_handle)
}

/// Land a work item on the run's worker pool.
///
/// # Arguments
/// * `callback`: The entry the worker calls with the context.
/// * `context`: Argument handed to that entry.
/// * `flags`: The `WT_EXECUTE*` flags, which answer the same way.
///
/// # Safety
/// `callback` and `context` must stand readable for the worker's call.
///
/// # Returns
/// `BOOL::TRUE` with the item landed — see
/// [`common_thread::queue_user_work_item`].
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn QueueUserWorkItem(
    callback: *mut core::ffi::c_void,
    context: *mut core::ffi::c_void,
    flags: u32,
) -> BOOL {
    common_thread::queue_user_work_item(callback as usize, context as usize, flags)
}

/// Create a threadpool, answered as a closeable pool handle.
///
/// # Arguments
/// * `reserved`: Win32's pool-environment pointer, which rine answers
///   a bare pool for.
///
/// # Safety
/// `reserved` may be null; the call never reads it.
///
/// # Returns
/// A pool handle — see [`common_thread::create_threadpool`].
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateThreadpool(reserved: *mut core::ffi::c_void) -> usize {
    let _ = reserved;
    common_thread::create_threadpool(0)
}

/// Close a threadpool created by `CreateThreadpool`.
///
/// # Arguments
/// * `pool`: The pool handle to close.
///
/// # Safety
/// `pool` must stand as `CreateThreadpool` answered it.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CloseThreadpool(pool: *mut core::ffi::c_void) {
    common_thread::close_threadpool(pool as usize);
}

/// Create a threadpool work item naming the callback and context.
///
/// # Arguments
/// * `callback`: The entry `SubmitThreadpoolWork` runs.
/// * `context`: Argument handed to that entry.
/// * `environ`: The pool environment the item rides, which rine answers
///   bare.
///
/// # Safety
/// `callback` and `context` must stand readable for the work item's
/// calls.
///
/// # Returns
/// A work handle — see [`common_thread::create_threadpool_work`].
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateThreadpoolWork(
    callback: *mut core::ffi::c_void,
    context: *mut core::ffi::c_void,
    environ: *mut core::ffi::c_void,
) -> usize {
    let _ = environ;
    common_thread::create_threadpool_work(callback as usize, context as usize, 0)
}

/// Run a threadpool work item's callback once more.
///
/// # Arguments
/// * `work`: The work handle to submit.
///
/// # Safety
/// `work` must stand as `CreateThreadpoolWork` answered it.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SubmitThreadpoolWork(work: *mut core::ffi::c_void) {
    common_thread::submit_threadpool_work(work as usize);
}

/// Join every worker a threadpool work item landed.
///
/// # Arguments
/// * `work`: The work handle to wait on.
/// * `cancel_pending_callbacks`: Win32's cancel flag, which rine joins
///   instead of cancelling.
///
/// # Safety
/// `work` must stand as `CreateThreadpoolWork` answered it.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WaitForThreadpoolWorkCallbacks(
    work: *mut core::ffi::c_void,
    cancel_pending_callbacks: BOOL,
) {
    common_thread::wait_for_threadpool_work_callbacks(
        work as usize,
        cancel_pending_callbacks.0 != 0,
    );
}

/// Close a threadpool work item.
///
/// # Arguments
/// * `work`: The work handle to close.
///
/// # Safety
/// `work` must stand as `CreateThreadpoolWork` answered it.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CloseThreadpoolWork(work: *mut core::ffi::c_void) {
    common_thread::close_threadpool_work(work as usize);
}

/// Read a thread's processor-group affinity.
///
/// # Arguments
/// * `thread`: Handle of the thread to read.
/// * `affinity_out`: Receives the record.
///
/// # Safety
/// `thread` must name a thread row or the `GetCurrentThread`
/// pseudo-handle; `affinity_out` must be writable when given.
///
/// # Returns
/// `BOOL::TRUE` with the record landed — see
/// [`common_thread::get_thread_group_affinity`].
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetThreadGroupAffinity(
    thread: HANDLE,
    affinity_out: *mut threading::GroupAffinity,
) -> BOOL {
    common_thread::get_thread_group_affinity(thread, unsafe { affinity_out.as_mut() }, 64)
}

/// Land a thread's processor-group affinity.
///
/// # Arguments
/// * `thread`: Handle of the thread to land.
/// * `new_affinity`: The record to land.
/// * `old_affinity_out`: Receives the record the call replaced.
///
/// # Safety
/// `thread` must name a thread row or the `GetCurrentThread`
/// pseudo-handle; `new_affinity` must be readable when given and
/// `old_affinity_out` writable when given.
///
/// # Returns
/// `BOOL::TRUE` with the group stood at — see
/// [`common_thread::set_thread_group_affinity`].
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetThreadGroupAffinity(
    thread: HANDLE,
    new_affinity: *const threading::GroupAffinity,
    old_affinity_out: *mut threading::GroupAffinity,
) -> BOOL {
    common_thread::set_thread_group_affinity(
        thread,
        unsafe { new_affinity.as_ref() },
        unsafe { old_affinity_out.as_mut() },
        64,
    )
}

/// Answer whether the process runs under the 32-bit-on-64-bit
/// emulation layer — for this x64 image, always false.
///
/// # Arguments
/// * `process`: Handle of the process to read, which rine answers for
///   any handle the way Windows answers for its own.
/// * `is_wow64_out`: Receives false, standing no emulation layer runs.
///
/// # Safety
/// `is_wow64_out` must be writable when given.
///
/// # Returns
/// `BOOL::TRUE` with the answer landed.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn IsWow64Process(process: HANDLE, is_wow64_out: *mut BOOL) -> BOOL {
    let _ = process;
    let Some(is_wow64_out) = (unsafe { is_wow64_out.as_mut() }) else {
        rine_common_kernel32::process::set_last_error(rine_types::errors::ERROR_INVALID_PARAMETER);
        return BOOL::FALSE;
    };
    // The x64 image runs native: the WOW64 probes stand skipped (issue #112).
    *is_wow64_out = BOOL::FALSE;
    BOOL::TRUE
}
