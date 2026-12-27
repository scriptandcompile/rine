use std::time::{Duration, Instant};

use rine_common_kernel32::thread as common_thread;
use rine_types::errors::{BOOL, ERROR_ACCESS_DENIED, ERROR_GEN_FAILURE};
use rine_types::handles::HANDLE;
use rine_types::threading::{self, ThreadContextRedirect};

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
            // The vendored port's `test_stack` reads the dword above
            // the argument slot and answers the zero Windows leaves on
            // the fresh thread stack there, so the entry frame rides a
            // zeroed scratch region shaped like one (issue #112).
            call_start_routine(start_address, parameter)
        },
    )
}

/// Call the start routine stdcall on a scratch stack: a Windows thread's
/// entry frame tops out inside a zeroed stack page, and the vendored
/// port's `test_stack` reads the untouched dword at that page's top. The
/// closure's host stack has no such shape, and touching its pages would
/// take live runtime data down, so the argument slot lands at the top of
/// a zeroed region whose last page ends a page boundary higher (issue
/// #112). The region is held across the call and dropped after it.
fn call_start_routine(start_address: usize, parameter: usize) -> u32 {
    // Room for the entry frame and every frame the routine builds under
    // it — the test's routine answers and returns, and the thread rows
    // that park instead come back this frame never sees.
    const SCRATCH_SLOTS: usize = 16 * 1024;

    let scratch = vec![0u32; SCRATCH_SLOTS];
    let scratch_end = (scratch.as_ptr() as usize) + SCRATCH_SLOTS * 4;
    let page_end = scratch_end & !0xfff;
    let code: u32;
    unsafe {
        core::arch::asm!(
            "push ebp",
            "mov ebp, esp",
            "sub esp, 8",
            // The host stack this frame lives on, saved under it. The
            // guest's own frame registers get saved to the scratch too.
            "mov [ebp-8], esp",
            // Switch to the scratch: the argument slot lands 16 bytes
            // under the page top, the way a Windows thread's does under
            // the call's return address. The dword at the page top is
            // the one `test_stack` reads, and stays zero. The odd push
            // keeps the entry stack 16-byte aligned for the SSE spills
            // of every routine and host call down the chain.
            "mov esp, {frame_top}",
            "push ecx",
            "call {start_address}",
            // The routine returned to the scratch frame: the host frame
            // below the switch takes over again. A routine ending at its
            // `ExitThread` parks this host thread past the restores, its
            // row landed, and the scratch region dies with the frame.
            "mov ecx, [ebp-8]",
            "mov esp, ecx",
            "leave",
            frame_top = in(reg) page_end as u32 - 12,
            start_address = in(reg) start_address as u32,
            inout("ecx") parameter as u32 => _,
            out("eax") code,
            // The stdcall start routine keeps its own caller-saved
            // registers to the scratch frame and leaves the host's
            // scratch dirty: the block declares them.
            lateout("edx") _,
            options(),
        );
    }
    code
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

/// The slice the `Sleep` seam rechecks the row's suspend count on, in
/// milliseconds: fine enough for a `SuspendThread` and `SetThreadContext`
/// pair to land inside a sleep the way Windows stops the thread at the
/// suspension, and coarse enough to leave the timing checks beside the
/// sleep alone.
const SUSPEND_SEAM_SLICE_MS: u64 = 5;

/// Cause the current thread to sleep for the specified duration.
///
/// # Arguments
/// * `duration`: The duration to sleep for.
///
/// # Safety
/// The caller is responsible for ensuring that sleeping is appropriate in the current context
/// (e.g., not holding locks that would cause deadlocks).
/// The caller should also be aware that sleeping does not guarantee precise timing and may be affected by system scheduling and load.
///
/// # Notes
/// Missing implementation features:
/// - The seam reads no instruction pointer: a redirect landed during the
///   park calls its entry at the seam, but a row suspended outside a
///   sleep stays runnable until the next slice (issue #112).
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Sleep(milliseconds: u32) {
    let total = Duration::from_millis(milliseconds as u64);
    let started = Instant::now();
    loop {
        // The parked-row seam: while the row's suspend count stands the
        // thread may not run, and the resume that drops the count to
        // zero answers a `SetThreadContext` redirect, if one landed, by
        // calling that entry in place of the sleep's remainder — the
        // shape Windows turns a suspended thread back into a call of
        // the caller's `EIP` (issue #112).
        if let Some(suspension) = common_thread::caller_thread_suspension() {
            // A row that never stood suspended at the seam's look still
            // owes the entry a `SetThreadContext` parked beside a
            // `ResumeThread` that landed first: the seam answers the
            // redirect there, in place of the sleep's remainder, as the
            // suspension's own seam does.
            let parked = suspension.suspended();
            let redirect = if parked {
                suspension.park_for_suspension()
            } else {
                suspension.take_redirect()
            };
            if let Some(redirect) = redirect {
                call_thread_context_redirect(redirect);
            }
            if parked || redirect.is_some() {
                continue;
            }
        }
        let Some(remaining) = total.checked_sub(started.elapsed()) else {
            break;
        };
        std::thread::sleep(remaining.min(Duration::from_millis(SUSPEND_SEAM_SLICE_MS)));
    }
}

/// Start the entry a `SetThreadContext` parked for the suspended row on
/// the frame the call names. Windows restarts a redirected thread at the
/// caller's `EIP` with the caller's `ESP` exactly as written — no return
/// address pushed, so the entry reads the slot at `ESP + 4` as its first
/// argument right away. The port's entry ends in `ExitThread`, which
/// parks this host thread for good; should an entry return by `ret`, its
/// popped return address is the `EIP` the caller parked at `ESP`'s first
/// slot, the resume-in-place shape Windows turns to as well.
fn call_thread_context_redirect(redirect: ThreadContextRedirect) {
    unsafe {
        core::arch::asm!(
            "mov esp, edx",
            "jmp edi",
            in("edi") redirect.eip,
            in("edx") redirect.esp as u32,
            // The guest entry owns the registers from here on: its
            // `ExitThread` never hands them back, and an entry `ret`
            // resumes at the caller's parked `EIP`.
            lateout("eax") _,
            lateout("ecx") _,
            lateout("ebx") _,
            options(),
        );
    }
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
            call_start_routine(start_address, parameter)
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
    // A 32-bit guest names processors inside its group's 32-processor
    // space: `MAXIMUM_PROCESSORS` answers 32 for the x86 headers (issue #112).
    common_thread::set_thread_ideal_processor(thread, ideal_processor, 32)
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

/// The i386 `FLOATING_SAVE_AREA` the `CONTEXT` record carries at
/// `0x1C`, spelled field for field like the test build's `winnt.h`: the
/// register file stands in the record's middle, with `Cr0NpxState`
/// trailing it.
#[repr(C)]
struct FloatingSaveArea {
    control_word: u32,
    status_word: u32,
    tag_word: u32,
    error_offset: u32,
    error_selector: u16,
    reserved2: u16,
    data_offset: u32,
    data_selector: u16,
    reserved3: u16,
    register_area: [u8; 80],
    cr0_npx_state: u32,
}

/// The i386 `CONTEXT` record, as laid out by the test build's
/// `winnt.h`: the fields the port reads besides the ones rine answers
/// from the thread row's parked state. The segments stand a `DWORD`
/// wide in the record, unlike the words elsewhere on the run.
#[repr(C, align(1))]
struct Context {
    context_flags: u32,
    dr0: u32,
    dr1: u32,
    dr2: u32,
    dr3: u32,
    dr6: u32,
    dr7: u32,
    float_save: FloatingSaveArea,
    seg_gs: u32,
    seg_fs: u32,
    seg_es: u32,
    seg_ds: u32,
    edi: u32,
    esi: u32,
    ebx: u32,
    edx: u32,
    ecx: u32,
    eax: u32,
    ebp: u32,
    eip: u32,
    seg_cs: u32,
    eflags: u32,
    esp: u32,
    seg_ss: u32,
    extended_registers: [u8; 512],
}

// The record's field offsets, checked against the `winnt.h` the test
// build spells: the context family writes the record beside the
// descriptor table it reads and answers, and a field off by one means
// one and the same write walks over the caller's stack frame beside the
// record.
const _: () = {
    assert!(core::mem::size_of::<FloatingSaveArea>() == 112);
    assert!(core::mem::size_of::<Context>() == 716);
    assert!(core::mem::offset_of!(Context, seg_gs) == 0x8C);
    assert!(core::mem::offset_of!(Context, seg_fs) == 0x90);
    assert!(core::mem::offset_of!(Context, seg_es) == 0x94);
    assert!(core::mem::offset_of!(Context, seg_ds) == 0x98);
    assert!(core::mem::offset_of!(Context, edi) == 0x9C);
    assert!(core::mem::offset_of!(Context, eax) == 0xB0);
    assert!(core::mem::offset_of!(Context, ebp) == 0xB4);
    assert!(core::mem::offset_of!(Context, eip) == 0xB8);
    assert!(core::mem::offset_of!(Context, seg_cs) == 0xBC);
    assert!(core::mem::offset_of!(Context, eflags) == 0xC0);
    assert!(core::mem::offset_of!(Context, esp) == 0xC4);
    assert!(core::mem::offset_of!(Context, seg_ss) == 0xC8);
    assert!(core::mem::offset_of!(Context, extended_registers) == 0xCC);
};

/// The segment selectors the context family answers: their indices ride
/// the synthesized descriptor table [`thread_selector_entry`` maps,
/// so the pair spells one and the same segments. The record answers
/// them a `DWORD` wide.
const SEG_CS: u32 = 0x23;
const SEG_DS: u32 = 0x2B;
const SEG_ES: u32 = 0x2B;
const SEG_FS: u32 = 0x33;
const SEG_GS: u32 = 0x2B;
const SEG_SS: u32 = 0x2B;

/// One `LDT_ENTRY`, its high word split into the `BaseMid`, `Flags1`
/// (`Type:5 | Dpl:2` with `Pres` on top), `Flags2`
/// (`LimitHi:4 | Sys:1 | Reserved_0:1 | Default_Big:1 |
/// Granularity:1`) and `BaseHi` bytes the test's bitfields spell.
#[repr(C)]
struct LdtEntry {
    limit_low: u16,
    base_low: u16,
    base_mid: u8,
    flags1: u8,
    flags2: u8,
    base_hi: u8,
}

/// Fill the segment selectors into a `CONTEXT` the context family
/// answers: every high word stands zero and the indices match the
/// selector-entry lookup beside them.
fn fill_context_segments(context: &mut Context) {
    context.seg_cs = SEG_CS;
    context.seg_ds = SEG_DS;
    context.seg_es = SEG_ES;
    context.seg_fs = SEG_FS;
    context.seg_gs = SEG_GS;
    context.seg_ss = SEG_SS;
}

/// The fake TEB the run installs on the fs segment, read where the
/// guest's own `NtCurrentTeb` read reaches it.
fn current_teb() -> u32 {
    let teb: u32;
    unsafe {
        core::arch::asm!("mov {teb}, fs:[0x18]", teb = out(reg) teb, options(preserves_flags));
    }
    teb
}

/// Write the descriptor the selector's index names in rine's synthesized
/// table into the caller's `LDT_ENTRY` slot.
///
/// # Arguments
/// * `selector`: The selector value to look up.
/// * `entry`: Receives the descriptor entry.
///
/// # Safety
/// `entry` must be a writable `LDT_ENTRY` slot when given.
///
/// # Returns
/// `true` when the index names a descriptor; `false` when it stands out
/// of the table, where the lookup answers `ERROR_GEN_FAILURE` like the
/// Windows thread's lookup does for a selector the table holds no entry
/// for.
unsafe fn thread_selector_entry(selector: u32, entry: *mut u8) -> bool {
    // The index names the LDT slot Windows masks out of the selector;
    // slots 0..=3 answer the bare selectors 0 and 3 the port probes,
    // and the slots beside them answer no lookup at all.
    let index = selector >> 3;
    // (limit_low, flags1, flags2, base): accessed bit set on both types,
    // DPL 3 and present on every entry.
    let entry_fields = match index {
        // The filler slots: writable data, byte granularity.
        0..=3 => Some((0xFFFF_u16, 0xF3_u8, 0xCF_u8, 0_u32)),
        // SegCs: execute, byte granularity, limit spanning the space.
        4 => Some((0xFFFF, 0xFA, 0xCF, 0)),
        // SegDs: writable data, byte granularity, limit spanning the
        // space.
        5 => Some((0xFFFF, 0xF3, 0xCF, 0)),
        // SegFs: the fake TEB beside the 0xFFF window Windows answers,
        // in the flat big-page shape the test reads.
        6 => Some((0x0FFF, 0xF3, 0x40, current_teb())),
        _ => None,
    };
    let Some((limit_low, flags1, flags2, base)) = entry_fields else {
        return false;
    };
    let entry = unsafe { &mut *(entry.cast::<LdtEntry>()) };
    entry.limit_low = limit_low;
    entry.base_low = base as u16;
    entry.base_mid = (base >> 16) as u8;
    entry.flags1 = flags1;
    entry.flags2 = flags2;
    entry.base_hi = (base >> 24) as u8;
    true
}

/// Read a thread's `CONTEXT` structure.
///
/// # Arguments
/// * `thread`: Handle of the thread whose context would be read.
/// * `context`: Receives the thread's context record.
///
/// # Safety
/// `thread` must name a thread row; `context` must be a writable `CONTEXT`
/// block when given.
///
/// # Returns
/// `BOOL::TRUE` with the record written: the running thread answers its
/// own `ESP` and zero debug registers, the suspended row answers the
/// parked frame its scratch holds, and the ended thread answers no read
/// at all — `ERROR_GEN_FAILURE`, or `ERROR_ACCESS_DENIED` for a running
/// row, over a handle check's `ERROR_INVALID_HANDLE`.
///
/// # Notes
/// Missing implementation features:
/// - A suspended row answers `EIP` zero: rine parks a thread in the
///   thread seam, never stopped mid-instruction, so the seam names no
///   parked instruction address to answer (issue #112).
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetThreadContext(thread: HANDLE, context: *mut u8) -> BOOL {
    if !common_thread::thread_context_handle_ok(thread) {
        return BOOL::FALSE;
    }
    let context = unsafe { &mut *(context.cast::<Context>()) };

    if thread == common_thread::current_thread() {
        // The thread answers its own context: the run reads no debug
        // registers, the selectors spell rine's synthesized segments, and
        // ESP names the live stack the call reads its frame from.
        for dr in [
            &mut context.dr0,
            &mut context.dr1,
            &mut context.dr2,
            &mut context.dr3,
            &mut context.dr6,
            &mut context.dr7,
        ] {
            *dr = 0;
        }
        fill_context_segments(context);
        let esp: u32;
        unsafe {
            core::arch::asm!("mov {esp}, esp", esp = out(reg) esp, options(nomem));
        }
        context.esp = esp;
        return BOOL::TRUE;
    }

    let Some(suspension) = common_thread::thread_suspension_lookup(thread) else {
        rine_common_kernel32::process::set_last_error(ERROR_GEN_FAILURE);
        return BOOL::FALSE;
    };
    if suspension.terminated() {
        rine_common_kernel32::process::set_last_error(ERROR_GEN_FAILURE);
        return BOOL::FALSE;
    }
    if !suspension.suspended() {
        rine_common_kernel32::process::set_last_error(ERROR_ACCESS_DENIED);
        return BOOL::FALSE;
    }
    // The parked row: ESP names the scratch frame the caller writes the
    // redirect onto, where the resume's seam reads it (issue #112).
    fill_context_segments(context);
    context.esp = suspension.context_scratch_esp() as u32;
    BOOL::TRUE
}

/// Set a thread's `CONTEXT` structure.
///
/// The record's `EIP` and `ESP` name the entry and frame the row's next
/// thread seam turns into a call, the shape Windows turns a suspended
/// thread back into: the `Sleep` seam parks the row's host thread while
/// the row's suspend count stands, and the resume that drops the count
/// answers the redirect this call parked (issue #112).
///
/// # Arguments
/// * `thread`: Handle of the thread whose context would be written.
/// * `context`: The context record to write.
///
/// # Safety
/// `thread` must name a thread row; `context` must be a readable `CONTEXT`
/// block when given.
///
/// # Returns
/// `BOOL::TRUE` when the redirect lands on the suspended row, and
/// `BOOL::FALSE` with `ERROR_GEN_FAILURE` for the ended thread and
/// `ERROR_ACCESS_DENIED` for a running one over a handle check's
/// `ERROR_INVALID_HANDLE`.
///
/// # Notes
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetThreadContext(thread: HANDLE, context: *const u8) -> BOOL {
    if !common_thread::thread_context_handle_ok(thread) {
        return BOOL::FALSE;
    }
    let context = unsafe { &*(context.cast::<Context>()) };

    if thread == common_thread::current_thread() {
        rine_common_kernel32::process::set_last_error(ERROR_ACCESS_DENIED);
        return BOOL::FALSE;
    }
    let Some(suspension) = common_thread::thread_suspension_lookup(thread) else {
        rine_common_kernel32::process::set_last_error(ERROR_GEN_FAILURE);
        return BOOL::FALSE;
    };
    if suspension.terminated() {
        rine_common_kernel32::process::set_last_error(ERROR_GEN_FAILURE);
        return BOOL::FALSE;
    }
    if !suspension.set_context_redirect(ThreadContextRedirect {
        eip: context.eip,
        esp: context.esp as usize,
    }) {
        rine_common_kernel32::process::set_last_error(ERROR_ACCESS_DENIED);
        return BOOL::FALSE;
    }
    BOOL::TRUE
}

/// Look up a thread's segment-descriptor entry by selector.
///
/// # Arguments
/// * `thread`: Handle of the thread whose descriptor table would be read.
/// * `selector`: The selector value to look up.
/// * `entry`: Receives the descriptor entry.
///
/// # Safety
/// `thread` must name a thread row; `entry` must be a writable
/// `LDT_ENTRY` slot when given.
///
/// # Returns
/// `BOOL::TRUE` with the descriptor written, and `BOOL::FALSE` with
/// `ERROR_GEN_FAILURE` for a selector index rine's table holds no entry
/// for, over a handle check's `ERROR_INVALID_HANDLE`.
///
/// # Notes
/// Missing implementation features:
/// - The lookup answers rine's synthesized descriptors, not the real
///   process-wide segment table a Windows thread runs under: the fs
///   entry names the fake TEB the run installs, and the code and data
///   entries span the address space the way Windows' do. (issue #112).
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetThreadSelectorEntry(
    thread: HANDLE,
    selector: u32,
    entry: *mut u8,
) -> BOOL {
    if !common_thread::thread_selector_handle_ok(thread) {
        return BOOL::FALSE;
    }
    if !unsafe { thread_selector_entry(selector, entry) } {
        rine_common_kernel32::process::set_last_error(ERROR_GEN_FAILURE);
        return BOOL::FALSE;
    }
    BOOL::TRUE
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
pub unsafe extern "stdcall" fn OpenThread(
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
pub unsafe extern "stdcall" fn GetThreadPriorityBoost(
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
pub unsafe extern "stdcall" fn SetThreadPriorityBoost(thread: HANDLE, disable_boost: BOOL) -> BOOL {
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
pub unsafe extern "stdcall" fn GetThreadErrorMode() -> u32 {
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
pub unsafe extern "stdcall" fn SetThreadErrorMode(mode: u32, old_mode_out: *mut u32) -> BOOL {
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
pub unsafe extern "stdcall" fn FlsAlloc(callback: *mut core::ffi::c_void) -> u32 {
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
pub unsafe extern "stdcall" fn FlsFree(fls_index: u32) -> BOOL {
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
pub unsafe extern "stdcall" fn FlsGetValue(fls_index: u32) -> usize {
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
pub unsafe extern "stdcall" fn FlsSetValue(fls_index: u32, value: usize) -> BOOL {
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
pub unsafe extern "stdcall" fn RegisterWaitForSingleObject(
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
pub unsafe extern "stdcall" fn UnregisterWait(wait_handle: HANDLE) -> BOOL {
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
pub unsafe extern "stdcall" fn QueueUserWorkItem(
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
pub unsafe extern "stdcall" fn CreateThreadpool(reserved: *mut core::ffi::c_void) -> usize {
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
pub unsafe extern "stdcall" fn CloseThreadpool(pool: *mut core::ffi::c_void) {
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
pub unsafe extern "stdcall" fn CreateThreadpoolWork(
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
pub unsafe extern "stdcall" fn SubmitThreadpoolWork(work: *mut core::ffi::c_void) {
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
pub unsafe extern "stdcall" fn WaitForThreadpoolWorkCallbacks(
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
pub unsafe extern "stdcall" fn CloseThreadpoolWork(work: *mut core::ffi::c_void) {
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
pub unsafe extern "stdcall" fn GetThreadGroupAffinity(
    thread: HANDLE,
    affinity_out: *mut threading::GroupAffinity,
) -> BOOL {
    common_thread::get_thread_group_affinity(thread, unsafe { affinity_out.as_mut() }, 32)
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
pub unsafe extern "stdcall" fn SetThreadGroupAffinity(
    thread: HANDLE,
    new_affinity: *const threading::GroupAffinity,
    old_affinity_out: *mut threading::GroupAffinity,
) -> BOOL {
    common_thread::set_thread_group_affinity(
        thread,
        unsafe { new_affinity.as_ref() },
        unsafe { old_affinity_out.as_mut() },
        32,
    )
}

/// Answer whether the process runs under the 32-bit-on-64-bit
/// emulation layer — for this x86 image, always true.
///
/// # Arguments
/// * `process`: Handle of the process to read, which rine answers for
///   any handle the way Windows answers for its own.
/// * `is_wow64_out`: Receives true, the emulation answer.
///
/// # Safety
/// `is_wow64_out` must be writable when given.
///
/// # Returns
/// `BOOL::TRUE` with the answer landed.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn IsWow64Process(process: HANDLE, is_wow64_out: *mut BOOL) -> BOOL {
    let _ = process;
    let Some(is_wow64_out) = (unsafe { is_wow64_out.as_mut() }) else {
        rine_common_kernel32::process::set_last_error(rine_types::errors::ERROR_INVALID_PARAMETER);
        return BOOL::FALSE;
    };
    // The x86 image runs under WOW64: the answer the port's ideal-
    // processor probes read (issue #112).
    *is_wow64_out = BOOL::TRUE;
    BOOL::TRUE
}
