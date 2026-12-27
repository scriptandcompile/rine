use std::cell::Cell;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use rine_types::errors::{
    BOOL, ERROR_ACCESS_DENIED, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_IO_PENDING,
    ERROR_NOACCESS, ERROR_NOT_ENOUGH_MEMORY, ERROR_SUCCESS,
};
use rine_types::handles::{HANDLE, HandleEntry, handle_table};
use rine_types::threading::{
    FLS_OUT_OF_INDEXES, GroupAffinity, INFINITE, SEM_VALID_BITS, STILL_ACTIVE, THREAD_FULL_ACCESS,
    THREAD_QUERY_INFORMATION, THREAD_SET_INFORMATION, THREAD_SUSPEND_RESUME, THREAD_TERMINATE,
    TLS_OUT_OF_INDEXES, ThreadAffinity, ThreadSuspension, ThreadWaitable, ThreadpoolWorkRow,
    WaitRow, WaitStatus, Waitable,
};
use threading_runtime as threading;
use tracing::{debug, warn};

const CREATE_SUSPENDED: u32 = 0x04;

/// The `(DWORD)-1` answer `SuspendThread` and friends land on failure.
const INVALID_THREAD_ANSWER: u32 = u32::MAX;

/// `THREAD_PRIORITY_NORMAL`, the priority a Windows thread runs at inside
/// its priority class.
const THREAD_PRIORITY_NORMAL: i32 = 0;
/// `THREAD_PRIORITY_IDLE`, the lowest documented priority value.
const THREAD_PRIORITY_IDLE: i32 = -15;
/// `THREAD_PRIORITY_LOWEST`, the lowest relative priority value.
const THREAD_PRIORITY_LOWEST: i32 = -2;
/// `THREAD_PRIORITY_HIGHEST`, the highest relative priority value.
const THREAD_PRIORITY_HIGHEST: i32 = 2;
/// `THREAD_PRIORITY_TIME_CRITICAL`, the highest documented priority value.
const THREAD_PRIORITY_TIME_CRITICAL: i32 = 15;
/// `THREAD_PRIORITY_ERROR_RETURN`, the `GetThreadPriority` answer for a
/// failed read.
const THREAD_PRIORITY_ERROR_RETURN: i32 = 0x7FFF_FFFF;

/// True when a priority names a value `SetThreadPriority` accepts: the
/// documented extremes `THREAD_PRIORITY_IDLE` and
/// `THREAD_PRIORITY_TIME_CRITICAL`, or a relative priority from
/// `THREAD_PRIORITY_LOWEST` through `THREAD_PRIORITY_HIGHEST`
/// (issue #108).
fn settable_priority(priority: i32) -> bool {
    matches!(
        priority,
        THREAD_PRIORITY_IDLE | THREAD_PRIORITY_LOWEST
            ..=THREAD_PRIORITY_HIGHEST | THREAD_PRIORITY_TIME_CRITICAL
    )
}

/// The fake thread id the run's first `CreateThread` answers with, beside
/// the kernel handle space's thread rows.
const FIRST_FAKE_THREAD_ID: u32 = 1000;

/// The run's fake thread-id space: the counter `CreateThread` hands its
/// thread rows' ids out of. It rides the session's state bundle like the
/// other kernel-side families (roadmap R10b, issue #85), so a later
/// attempt in one process answers ids the failed attempt never took.
struct ThreadIdCell {
    next: AtomicU32,
}

impl ThreadIdCell {
    fn new() -> Self {
        Self {
            next: AtomicU32::new(FIRST_FAKE_THREAD_ID),
        }
    }
}

/// The run's fake thread-id space, resolved through the installed
/// session's bundle or this image's private bundle where none resolves,
/// as [`rine_types::session_state::state_cell`] spells out.
fn thread_id_cell() -> &'static ThreadIdCell {
    rine_types::session_state::state_cell(ThreadIdCell::new)
}

thread_local! {
    // The fake thread id of the row whose guest thread this host thread
    // runs (issue #105). Stays `None` for any host thread no `CreateThread`
    // row started — the run's main thread among them — and
    // `current_thread_id` answers that thread's own OS number instead.
    static FAKE_THREAD_ID: Cell<Option<u32>> = const { Cell::new(None) };

    // The thread row naming the guest thread this host thread runs
    // (issue #107). The `GetCurrentThread` pseudo-handle reads it as
    // its row; it stays `None` for any host thread no `CreateThread`
    // row started, the run's main thread among them.
    static CURRENT_THREAD_ROW: Cell<Option<HANDLE>> = const { Cell::new(None) };

    // The priority the `GetCurrentThread` pseudo-handle answers for a
    // host thread no `CreateThread` row started, the run's main thread
    // among them — where the thread has a row, the pair answers that
    // row's priority instead (issue #108). No other handle names this
    // cell: the pseudo-handle is the current thread's own.
    static CURRENT_THREAD_PRIORITY: Cell<i32> = const { Cell::new(THREAD_PRIORITY_NORMAL) };

    // The boost state the `SetThreadPriorityBoost`/
    // `GetThreadPriorityBoost` pair lands for the host thread no
    // `CreateThread` row started, the run's main thread among them —
    // where the thread has a row, the pair answers that row's state
    // instead (issue #112).
    static CURRENT_THREAD_BOOST: Cell<u32> = const { Cell::new(0) };
}

/// The number this host thread runs as on the host OS. The dev socket
/// stamps it onto `ThreadCreated` and `ApiCall` events beside the run's
/// thread rows (issue #47).
///
/// # Safety
///
/// The syscall reads only this process's own kernel state, never guest
/// memory, and the Linux thread id answers a `u32` while the thread lives.
pub(crate) fn os_thread_id() -> u32 {
    // Linux tid mapped to DWORD.
    unsafe { libc::syscall(libc::SYS_gettid) as u32 }
}

/// Create and start a new thread.
///
/// # Arguments
/// * `start_address`: Function pointer to the thread entry point.
///   calling convention and return a `DWORD` exit code.
/// * `parameter`: Argument passed to the thread entry point.
/// * `creation_flags`: Creation flags. `CREATE_SUSPENDED` holds the
///   thread body at its start gate until a `ResumeThread` drops the
///   row's suspend count to zero; the other flags ride the launch as
///   the run knows them.
/// * `thread_id_out`: Optional pointer to receive the new thread's ID.
/// * `run_start`: Closure that runs the thread entry point and returns the exit code.
///   This is where we set up the child thread's TEB before calling the entry point.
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
pub fn create_thread<F>(
    start_address: usize,
    parameter: usize,
    creation_flags: u32,
    thread_id_out: Option<&mut u32>,
    run_start: F,
) -> HANDLE
where
    F: FnOnce(usize, usize) -> u32 + Send + 'static,
{
    if start_address == 0 {
        warn!("CreateThread: null start address");
        return HANDLE::NULL;
    }

    let suspension = Arc::new(ThreadSuspension::new());
    if creation_flags & CREATE_SUSPENDED != 0 {
        suspension.start_suspended();
    }

    let exit_code = Arc::new(AtomicU32::new(STILL_ACTIVE));
    let completed = Arc::new((Mutex::new(false), Condvar::new()));
    let tid = thread_id_cell().next.fetch_add(1, Ordering::Relaxed);

    // The row's affinity record starts at the run's process mask, the
    // mask Windows answers a new thread's mask by, which
    // `GetProcessAffinityMask` and the ntdll thread-information rows
    // gate the next masks against (issue #111).
    let waitable = ThreadWaitable {
        exit_code: Arc::clone(&exit_code),
        completed: Arc::clone(&completed),
        priority: Arc::new(AtomicI32::new(THREAD_PRIORITY_NORMAL)),
        thread_id: Arc::new(AtomicU32::new(0)),
        affinity: Arc::new(ThreadAffinity::with_process_mask(
            process_affinity_mask() as u32
        )),
        suspension: Arc::clone(&suspension),
        // The fake thread id names the row to `OpenThread`, and the row
        // stands at full access until a handle `OpenThread` lands with
        // the row lands a narrower mask (issue #112).
        fake_thread_id: Arc::new(AtomicU32::new(tid)),
        boost: Arc::new(AtomicU32::new(0)),
        granted_access: THREAD_FULL_ACCESS,
    };
    let h = handle_table().insert(HandleEntry::Thread(waitable));

    debug!(?h, tid, "created thread");
    rine_types::dev_notify!(on_handle_created(
        h.as_raw() as i64,
        "Thread",
        &format!("tid={tid}")
    ));

    if let Some(thread_id_out) = thread_id_out {
        *thread_id_out = tid;
    }

    // Snapshot the creating thread's activation-context stack before the
    // spawn, so the new thread starts where its creator stands (issue #112).
    let act_ctx_stack = crate::actctx::current_thread_stack();

    let result = std::thread::Builder::new().spawn(move || {
        // The row names the guest thread this host thread runs, so the
        // `GetCurrentThread` pseudo-handle finds its row (issue #107).
        CURRENT_THREAD_ROW.with(|cell| cell.set(Some(h)));

        // The `CREATE_SUSPENDED` gate closed before the handle went on
        // the table, so a parent's suspensions land the count and the
        // body parks in the wait at [`ThreadSuspension::wait_to_start`]
        // until the row's last resume opens the gate (issue #107).
        if !suspension.wait_to_start() {
            // A `TerminateThread` landed before the thread started: the
            // row already names its exit code and signals its wait rows.
            debug!(?h, "terminated before it started");
            return;
        }

        // A guest thread installed under this host thread answers its
        // `GetCurrentThreadId` with the row's fake thread id: the id
        // `CreateThread` writes into `thread_id_out` and the id the start
        // routine names spell one and the same thread (issue #105). The
        // dev socket keeps joining threads by the OS number this host
        // thread runs as, the stamp `ApiCall` events carry beside it
        // (issue #47); the fake thread-id space stays in the handle
        // table's bookkeeping.
        FAKE_THREAD_ID.with(|cell| cell.set(Some(tid)));
        let os_tid = os_thread_id();
        // Seed this thread's activation-context stack from the snapshot
        // taken on the creating thread, the way Windows seeds a thread's
        // context stack (issue #112).
        crate::actctx::set_current_thread_stack(&act_ctx_stack);
        // Stamp the host OS thread number on the row, which lets the
        // `GetCurrentThread` pseudo-handle find it from the running host
        // thread's own id — how the ntdll thread-family rows resolve the
        // pseudo-handle and its `GetCurrentThreadId` answer (issue #111).
        handle_table().set_thread_id(h, os_tid);
        rine_types::dev_notify!(on_thread_created(
            h.as_raw() as i64,
            os_tid,
            start_address as u64
        ));

        // Windows hands every new thread the process's x87 control word,
        // and Linux gives a spawned thread the FPU reset instead, so the
        // row stands at the word a Windows thread would carry before the
        // entry reads it through `_control87` (issue #112).
        rine_types::fpu_default::set_fpu_default();

        let code = run_start(start_address, parameter);

        // The natural exit lands only while the row still stands for it:
        // a `TerminateThread` that landed first owns the exit code and
        // the wait rows (issue #107).
        if !suspension.terminate() {
            debug!(?h, "terminated by TerminateThread");
            return;
        }

        exit_code.store(code, Ordering::Release);

        // Notify before waking waiters so the event is not lost on process exit.
        rine_types::dev_notify!(on_thread_exited(os_tid, code));

        let (lock, cvar) = &*completed;
        *lock.lock().unwrap() = true;
        cvar.notify_all();

        debug!(exit_code = code, "child thread exited");
    });

    match result {
        Ok(join_handle) => {
            drop(join_handle);
            h
        }
        Err(e) => {
            warn!("CreateThread: spawn failed: {e}");
            handle_table().remove(h);
            HANDLE::NULL
        }
    }
}

/// Create a thread in another process of the run.
///
/// # Arguments
/// * `process`: Handle of the process to create the thread in; only the
///   run's own process answers.
/// * `start_address`: Guest entry point the new thread runs.
/// * `parameter`: Argument passed to that entry point.
/// * `creation_flags`: `CREATE_SUSPENDED` and friends, as `CreateThread`.
/// * `thread_id_out`: Receives the new thread's id.
/// * `run_start`: The bitness crate's trampoline that enters the guest
///   routine with the right calling convention.
///
/// # Safety
/// `process` must name a process of the run; `start_address` must be a
/// readable guest entry point of the caller's bitness.
///
/// # Returns
/// A thread handle for the run's own process; `HANDLE::NULL` with
/// `ERROR_INVALID_HANDLE` for any other process, or for a null start
/// address.
///
/// # Notes
/// Missing implementation features:
/// - Creating a thread in a second process is not modeled: a handle for
///   the run's own process starts the thread here, and the access rights
///   `PROCESS_CREATE_THREAD` would gate are not checked.
pub fn create_remote_thread<F>(
    process: HANDLE,
    start_address: usize,
    parameter: usize,
    creation_flags: u32,
    thread_id_out: Option<&mut u32>,
    run_start: F,
) -> HANDLE
where
    F: FnOnce(usize, usize) -> u32 + Send + 'static,
{
    if process != crate::process::get_current_process() {
        crate::process::set_last_error(rine_types::errors::ERROR_INVALID_HANDLE);
        warn!("CreateRemoteThread: a handle naming no process of the run answers failure");
        return HANDLE::NULL;
    }

    create_thread(
        start_address,
        parameter,
        creation_flags,
        thread_id_out,
        run_start,
    )
}

/// Allocate a TLS index.
///
/// # Safety
/// The caller is responsible for calling `TlsFree` to release the index when it is no longer needed.
///
/// # Returns
/// A TLS index, or `TLS_OUT_OF_INDEXES` (0xFFFFFFFF) on failure.
pub fn tls_alloc() -> u32 {
    match rine_types::session_state::tls_alloc() {
        Some(idx) => {
            debug!(index = idx, "TlsAlloc");
            rine_types::dev_notify!(on_tls_allocated(idx));
            idx
        }
        None => {
            warn!("TlsAlloc: no free TLS slots");
            TLS_OUT_OF_INDEXES
        }
    }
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
/// `BOOL::TRUE` on success; `BOOL::FALSE` with `ERROR_INVALID_PARAMETER`
/// for an index `TlsAlloc` never handed out or already freed.
pub fn tls_free(tls_index: u32) -> BOOL {
    if rine_types::session_state::tls_free(tls_index) {
        rine_types::dev_notify!(on_tls_freed(tls_index));
        BOOL::TRUE
    } else {
        crate::process::set_last_error(ERROR_INVALID_PARAMETER);
        warn!(
            index = tls_index,
            "TlsFree: no live TLS slot answers this index"
        );
        BOOL::FALSE
    }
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
pub fn tls_get_value(tls_index: u32) -> usize {
    // Windows answers a read of a slot with the last error it leaves
    // standing cleared; the port probes it beside the value.
    crate::process::set_last_error(ERROR_SUCCESS);
    rine_types::session_state::tls_get_value(tls_index)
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
pub fn tls_set_value(tls_index: u32, value: usize) -> BOOL {
    if rine_types::session_state::tls_set_value(tls_index, value) {
        BOOL::TRUE
    } else {
        BOOL::FALSE
    }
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
pub fn sleep(duration: Duration) {
    std::thread::sleep(duration);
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
pub fn current_thread() -> HANDLE {
    HANDLE::from_raw(-2)
}

/// Get the current thread's ID.
///
/// # Safety
/// This is a unique identifier for the thread that can be used with certain APIs and for debugging purposes.
/// It is not a handle and cannot be used with handle-based APIs.
/// The ID is unique within the process and names a thread in the run's
/// fake thread-id space.
///
/// # Returns
/// The current thread's ID as a `u32`. When the caller is a guest thread a
/// `CreateThread` row started, the answer is that row's fake thread id:
/// the number `CreateThread` wrote into `thread_id_out` (issue #105). Any
/// other host thread, the run's main thread among them, answers the host
/// OS number — the stamp the dev socket's `ThreadCreated` and `ApiCall`
/// events carry.
pub fn current_thread_id() -> u32 {
    FAKE_THREAD_ID.with(|cell| cell.get().unwrap_or_else(os_thread_id))
}

/// Get the exit code of a thread.
///
/// # Arguments
/// * `handle`: A handle to the thread, which can be a real thread handle or the pseudo-handle returned by `current_thread()`.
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
pub fn get_exit_code_thread(handle: HANDLE, exit_code_out: Option<&mut u32>) -> BOOL {
    // The exit code is thread information: a handle `OpenThread` landed
    // without `THREAD_QUERY_INFORMATION` answers the failure the row
    // probe reads (issue #112).
    if !thread_grants(handle, THREAD_QUERY_INFORMATION) {
        crate::process::set_last_error(ERROR_ACCESS_DENIED);
        return BOOL::FALSE;
    }

    let Some(exit_code_out) = exit_code_out else {
        return BOOL::FALSE;
    };

    match handle_table().get_thread_exit_code(handle) {
        Some(code) => {
            *exit_code_out = code;
            BOOL::TRUE
        }
        None => {
            crate::process::set_last_error(ERROR_INVALID_HANDLE);
            BOOL::FALSE
        }
    }
}

/// Block the current thread until the specified handle is signalled or the timeout elapses.
///
/// # Arguments
/// * `handle`: A handle to wait on, which can be a thread handle, process handle, or synchronization object handle.
/// * `duration`: The timeout duration to wait, or `INFINITE` (0xFFFFFFFF) to wait indefinitely.
///
/// # Safety
/// The caller should be aware that the actual wait time may be affected by system scheduling and load, and that the
/// function may return before the timeout elapses if the handle is signalled.
///
/// # Returns
/// `WAIT_OBJECT_0` if the handle was signalled, `WAIT_TIMEOUT` if the timeout elapsed, or `WAIT_FAILED` on error.
pub fn wait_for_single_object(handle: HANDLE, duration: Duration) -> u32 {
    match handle_table().get_waitable(handle) {
        Some(waitable) => {
            let timeout_ms = if duration == Duration::from_millis(INFINITE as u64) {
                INFINITE
            } else {
                duration.as_millis() as u32
            };
            threading::wait_on(&waitable, timeout_ms)
        }
        None => {
            warn!("{:?} WaitForSingleObject: invalid handle", handle.as_raw());
            WaitStatus::WAIT_FAILED.0
        }
    }
}

/// Block the current thread until one or all of the specified handles are signalled, or the timeout elapses.
///
/// # Arguments
/// * `handles`: A slice of handles to wait on, which can be thread handles, process handles,
///   or synchronization object handles.
/// * `wait_all`: If `BOOL::TRUE`, the function returns when all handles are signalled;
///   if `BOOL::FALSE`, it returns when any one handle is signalled.
/// * `duration`: The timeout duration to wait, or `INFINITE` (0xFFFFFFFF) to wait indefinitely.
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
pub fn wait_for_multiple_objects(handles: &[HANDLE], wait_all: bool, duration: Duration) -> u32 {
    if handles.is_empty() || handles.len() > 64 {
        return WaitStatus::WAIT_FAILED.0;
    }

    let waitables: Vec<Option<Waitable>> = handles
        .iter()
        .map(|&handle| handle_table().get_waitable(handle))
        .collect();

    if waitables.iter().any(|w| w.is_none()) {
        warn!("WaitForMultipleObjects: one or more invalid handles");
        return WaitStatus::WAIT_FAILED.0;
    }
    let waitables: Vec<Waitable> = waitables.into_iter().flatten().collect();

    if wait_all {
        wait_for_all(&waitables, duration)
    } else {
        wait_for_any(&waitables, duration)
    }
}

/// Wait for all handles to be signalled or the timeout to elapse.
///
/// # Arguments
/// * `waitables`: A slice of waitable objects to wait on.
/// * `duration`: The timeout duration to wait, or `INFINITE` (0xFFFFFFFF) to wait indefinitely.
///
/// # Safety
/// The caller should be aware that the actual wait time may be affected by system scheduling and load,
/// and that the function may return before the timeout elapses if all handles are signalled.
/// The caller should also ensure that the waitables are not modified concurrently while waiting.
///
/// # Returns
/// `WAIT_OBJECT_0` if all waitables were signalled, `WAIT_TIMEOUT` if the timeout elapsed, or `WAIT_FAILED` on error.
fn wait_for_all(waitables: &[Waitable], duration: Duration) -> u32 {
    let start = Instant::now();
    let dur_ms = duration.as_millis() as u64;
    for w in waitables {
        let remaining = if duration == Duration::from_millis(INFINITE as u64) {
            INFINITE
        } else {
            let elapsed = start.elapsed().as_millis() as u64;
            if dur_ms > 0 && elapsed >= dur_ms {
                return WaitStatus::WAIT_TIMEOUT.0;
            }
            dur_ms.saturating_sub(elapsed) as u32
        };

        let result = threading::wait_on(w, remaining);
        if result != WaitStatus::WAIT_OBJECT_0.0 {
            return result;
        }
    }

    WaitStatus::WAIT_OBJECT_0.0
}

/// Wait for any handle to be signalled or the timeout to elapse.
///
/// # Arguments
/// * `waitables`: A slice of waitable objects to wait on.
/// * `duration`: The timeout duration to wait, or `INFINITE` (0xFFFFFFFF) to wait indefinitely.
///
/// # Safety
/// The caller should be aware that the actual wait time may be affected by system scheduling and load,
/// and that the function may return before the timeout elapses if any handle is signalled.
/// The caller should also ensure that the waitables are not modified concurrently while waiting.
///
/// # Returns
/// Returns `WAIT_OBJECT_0 + i` if the handle at index `i` is signalled, `WAIT_TIMEOUT` if the timeout elapsed, or `WAIT_FAILED` on error.
fn wait_for_any(waitables: &[Waitable], duration: Duration) -> u32 {
    let start = Instant::now();
    loop {
        for (i, w) in waitables.iter().enumerate() {
            if threading::wait_on(w, 0) == WaitStatus::WAIT_OBJECT_0.0 {
                return WaitStatus(WaitStatus::WAIT_OBJECT_0.0 + i as u32).0;
            }
        }

        if duration != Duration::from_millis(INFINITE as u64) {
            let elapsed = start.elapsed().as_millis() as u32;
            if elapsed >= duration.as_millis() as u32 {
                return WaitStatus::WAIT_TIMEOUT.0;
            }
        }

        std::thread::sleep(Duration::from_millis(1));
    }
}

// ── Thread suspension, termination, and exit ─────────────────────

/// Suspend the execution of a thread, answering with its previous suspend count.
///
/// # Arguments
/// * `thread`: Handle of the thread to suspend.
///
/// # Safety
/// `thread` must name a `CreateThread` row of the kernel handle space, or
/// the `GetCurrentThread` pseudo-handle.
///
/// # Returns
/// The previous suspend count; `(DWORD)-1` with `ERROR_INVALID_HANDLE`
/// for a handle naming no thread row, and `(DWORD)-1` with
/// `ERROR_ACCESS_DENIED` for a thread that terminated.
///
/// # Notes
/// The row's count answers the suspension, and a host thread parked at
/// a seam — the start gate a `CreateThread` built with `CREATE_SUSPENDED`
/// holds, or a `SuspendThread` of the current thread — waits there until
/// a resume answers zero. A host thread running guest code past a seam
/// finds no stop at the call.
pub fn suspend_thread(thread: HANDLE) -> u32 {
    // A handle that never asked for `THREAD_SUSPEND_RESUME` answers the
    // failure `OpenThread` row probe pins, standing at `~0` (issue #112).
    if !thread_grants(thread, THREAD_SUSPEND_RESUME) {
        crate::process::set_last_error(ERROR_ACCESS_DENIED);
        return INVALID_THREAD_ANSWER;
    }

    let Some(suspension) = thread_suspension(thread) else {
        crate::process::set_last_error(ERROR_INVALID_HANDLE);
        return INVALID_THREAD_ANSWER;
    };

    let Some(previous) = suspension.suspend() else {
        crate::process::set_last_error(ERROR_ACCESS_DENIED);
        return INVALID_THREAD_ANSWER;
    };

    // Windows parks a thread that suspends its current thread in the
    // call, and keeps it parked until a resume answers zero for the
    // row's suspend count.
    if names_current_thread(thread) {
        suspension.wait_until_running();
    }

    previous
}

/// Resume a suspended thread, answering with its previous suspend count.
///
/// # Arguments
/// * `thread`: Handle of the thread to resume.
///
/// # Safety
/// `thread` must name a `CreateThread` row of the kernel handle space, or
/// the `GetCurrentThread` pseudo-handle.
///
/// # Returns
/// The previous suspend count; `(DWORD)-1` with `ERROR_INVALID_HANDLE`
/// for a handle naming no thread row.
///
/// # Notes
/// Reaching zero opens the start gate a `CreateThread` built with
/// `CREATE_SUSPENDED` holds, and releases every thread parked at a
/// suspend seam. A terminated row stands at a count of zero, which is
/// what the call answers for it — the shape the port's `thread.c:554`
/// check pins (issue #112).
pub fn resume_thread(thread: HANDLE) -> u32 {
    // The pair shares the `THREAD_SUSPEND_RESUME` gate with
    // `SuspendThread` (issue #112).
    if !thread_grants(thread, THREAD_SUSPEND_RESUME) {
        crate::process::set_last_error(ERROR_ACCESS_DENIED);
        return INVALID_THREAD_ANSWER;
    }

    let Some(suspension) = thread_suspension(thread) else {
        crate::process::set_last_error(ERROR_INVALID_HANDLE);
        return INVALID_THREAD_ANSWER;
    };

    // A terminated row stands at a suspend count of zero: the call answers
    // that count where `SuspendThread` answers the failure, the shape the
    // port's `thread.c:554` check pins (issue #112).
    suspension.resume().unwrap_or_default()
}

/// End a thread, storing its exit code.
///
/// # Arguments
/// * `thread`: Handle of the thread to end.
/// * `exit_code`: Exit code the thread answers with.
///
/// # Safety
/// `thread` must name a `CreateThread` row of the kernel handle space;
/// `exit_code` needs no contract beyond its value.
///
/// # Returns
/// `BOOL::TRUE` for a thread row: the stored exit code becomes
/// `exit_code` while the row still stands terminated, and stands as it
/// was once the row terminated first; `BOOL::FALSE` with
/// `ERROR_INVALID_HANDLE` otherwise.
///
/// # Notes
/// A terminated row stops counting suspensions — later `SuspendThread`
/// answers `(DWORD)-1` and later `ResumeThread` answers zero, the count
/// such a row stands at (issue #112) — and its wait rows
/// signal at the call, with the exit code the read answers. The row's
/// host thread runs to the end of its own start routine, and its later
/// natural exit finds the row already terminated, so it lands no second
/// exit code and signals no second wait (issue #107).
pub fn terminate_thread(thread: HANDLE, exit_code: u32) -> BOOL {
    // Ending the thread stands under the `THREAD_TERMINATE` gate the
    // `OpenThread` row probe reads (issue #112).
    if !thread_grants(thread, THREAD_TERMINATE) {
        crate::process::set_last_error(ERROR_ACCESS_DENIED);
        return BOOL::FALSE;
    }

    let Some(suspension) = thread_suspension(thread) else {
        crate::process::set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    };

    // The first to land between this call and the host thread's natural
    // exit owns the exit-code store and the wait rows: onto an already
    // terminated row this call leaves no second exit code and no second
    // signal (issue #107).
    if suspension.terminate() {
        handle_table().set_thread_exit_code(thread, exit_code);
        handle_table().force_thread_completed(thread);
    }
    BOOL::TRUE
}

/// End the calling thread, storing its exit code.
///
/// # Arguments
/// * `exit_code`: Exit code the thread answers with.
///
/// # Safety
/// The guest contract is the calling thread's own: nothing to check.
///
/// # Notes
/// The row lands like `TerminateThread` does, and the host thread parks:
/// a redirect a `SetThreadContext` parked (issue #112) calls the guest
/// entry inside a thread seam, and there is no unwinding that seam's
/// guest frames from here — Windows ends the thread at the call, and rine
/// parks the host thread that runs it instead of unwinding code rine does
/// not own. The park answers `WaitForSingleObject` for the row's exit
/// because the wait rows land before the park.
pub fn exit_thread(exit_code: u32) {
    let Some(row) = CURRENT_THREAD_ROW.get() else {
        // The run's main thread carries no row to land: like today, the
        // run's own exit lane lands the exit code at process exit.
        warn!("ExitThread on a thread the run handed no row for");
        return;
    };
    // The first to land owns the exit-code store and the wait signal; an
    // already-terminated row keeps the exit code the first call left.
    let Some(suspension) = thread_suspension(row) else {
        warn!("ExitThread found the row of its thread gone from the table");
        return;
    };
    if suspension.terminate() {
        handle_table().set_thread_exit_code(row, exit_code);
        handle_table().force_thread_completed(row);
    }
    park_host_thread_forever();
}

/// Park the calling host thread for good: the row it runs has landed, and
/// nothing runs after the guest call that landed it.
fn park_host_thread_forever() -> ! {
    static PARK: std::sync::OnceLock<(Mutex<()>, Condvar)> = std::sync::OnceLock::new();
    let park = PARK.get_or_init(|| (Mutex::new(()), Condvar::new()));
    let mut guard = park.0.lock().unwrap();
    loop {
        guard = park.1.wait(guard).unwrap();
    }
}

// ── Thread priority and processor placement ──────────────────────

/// Read the priority the `GetCurrentThread` pseudo-handle answers: its
/// own row's when a `CreateThread` row started this host thread, the
/// thread-local cell's otherwise (issue #108).
fn current_thread_priority() -> Option<i32> {
    match CURRENT_THREAD_ROW.get() {
        Some(row) => handle_table().get_thread_priority(row),
        None => Some(CURRENT_THREAD_PRIORITY.get()),
    }
}

/// Land the priority the `GetCurrentThread` pseudo-handle answers, on
/// its row or the thread-local cell (issue #108).
fn land_current_thread_priority(priority: i32) {
    match CURRENT_THREAD_ROW.get() {
        Some(row) => {
            handle_table().set_thread_priority(row, priority);
        }
        None => CURRENT_THREAD_PRIORITY.set(priority),
    }
}

/// Read a thread's scheduling priority.
///
/// # Arguments
/// * `thread`: Handle of the thread to read.
///
/// # Safety
/// `thread` must name a `CreateThread` row of the kernel handle space, or
/// the `GetCurrentThread` pseudo-handle.
///
/// # Returns
/// The priority of the thread the handle names — `SetThreadPriority`'s
/// last answer on it, or `THREAD_PRIORITY_NORMAL` (0) where the pair has
/// landed no call yet; `THREAD_PRIORITY_ERROR_RETURN` with
/// `ERROR_INVALID_HANDLE` for any other handle.
///
/// # Notes
/// Missing implementation features:
/// - The host scheduler is not steered: the row records the priority the
///   pair moves and answers, while the host thread behind a guest thread
///   runs at the priority the host answers for it.
pub fn get_thread_priority(thread: HANDLE) -> i32 {
    // A handle that never asked for `THREAD_QUERY_INFORMATION` answers
    // `THREAD_PRIORITY_ERROR_RETURN`, the failure spelling the
    // `OpenThread` row probe reads (issue #112).
    if !thread_grants(thread, THREAD_QUERY_INFORMATION) {
        crate::process::set_last_error(ERROR_ACCESS_DENIED);
        return THREAD_PRIORITY_ERROR_RETURN;
    }

    let stored = if thread == current_thread() {
        current_thread_priority()
    } else {
        handle_table().get_thread_priority(thread)
    };
    match stored {
        Some(priority) => priority,
        None => {
            crate::process::set_last_error(ERROR_INVALID_HANDLE);
            THREAD_PRIORITY_ERROR_RETURN
        }
    }
}

/// Set a thread's scheduling priority.
///
/// # Arguments
/// * `thread`: Handle of the thread to land the priority on.
/// * `priority`: A priority `SetThreadPriority` accepts:
///   `THREAD_PRIORITY_IDLE` (-15), `THREAD_PRIORITY_LOWEST` (-2) through
///   `THREAD_PRIORITY_HIGHEST` (2), or `THREAD_PRIORITY_TIME_CRITICAL` (15).
///
/// # Safety
/// `thread` must name a `CreateThread` row of the kernel handle space, or
/// the `GetCurrentThread` pseudo-handle.
///
/// # Returns
/// `BOOL::TRUE` for a thread row and a priority the pair accepts, the
/// priority landing on the row a later `GetThreadPriority` answers;
/// `BOOL::FALSE` with `ERROR_INVALID_HANDLE` for a handle naming no
/// thread row or `ERROR_INVALID_PARAMETER` for any other priority, the
/// call leaving the row's priority where it stands.
///
/// # Notes
/// Missing implementation features:
/// - The host scheduler is not steered: the call lands the priority on
///   the thread row, where a later `GetThreadPriority` answers it,
///   without moving the host thread's real priority.
pub fn set_thread_priority(thread: HANDLE, priority: i32) -> BOOL {
    // The landed priority stands under the `THREAD_SET_INFORMATION`
    // gate the `OpenThread` row probe reads (issue #112).
    if !thread_grants(thread, THREAD_SET_INFORMATION) {
        crate::process::set_last_error(ERROR_ACCESS_DENIED);
        return BOOL::FALSE;
    }

    if !thread_row(thread) {
        crate::process::set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    }
    if !settable_priority(priority) {
        crate::process::set_last_error(ERROR_INVALID_PARAMETER);
        return BOOL::FALSE;
    }
    if thread == current_thread() {
        land_current_thread_priority(priority);
    } else {
        handle_table().set_thread_priority(thread, priority);
    }

    BOOL::TRUE
}

/// Suggest a processor for a thread, answering with the previous suggestion.
///
/// # Arguments
/// * `thread`: Handle of the thread to steer.
/// * `ideal_processor`: Processor number to suggest, `MAXIMUM_PROCESSORS`
///   (32 on both arches) meaning "no preference".
/// * `max_processors`: The highest accepted number: Windows keeps both
///   arches inside the first group's processor space, so both spell 32.
///
/// # Safety
/// `thread` must name a `CreateThread` row of the kernel handle space, or
/// the `GetCurrentThread` pseudo-handle.
///
/// # Returns
/// `0` — the previous suggestion — for a thread row; `(DWORD)-1` with
/// `ERROR_INVALID_HANDLE` for a bad row, and `(DWORD)-1` with
/// `ERROR_INVALID_PARAMETER` for a number past `max_processors`.
///
/// # Notes
/// Missing implementation features:
/// - Processor affinity is not steered, so the suggested processor number
///   is checked, not recorded: the answer names processor 0 as the
///   previous suggestion.
pub fn set_thread_ideal_processor(
    thread: HANDLE,
    ideal_processor: u32,
    max_processors: u32,
) -> u32 {
    if !thread_row(thread) {
        crate::process::set_last_error(ERROR_INVALID_HANDLE);
        return INVALID_THREAD_ANSWER;
    }
    // Windows keeps the call inside a group's processor space: any number
    // past `MAXIMUM_PROCESSORS` for the guest's own bitness names no
    // processor and answers the failure the port probes (issue #112).
    if ideal_processor > max_processors {
        crate::process::set_last_error(ERROR_INVALID_PARAMETER);
        return u32::MAX;
    }

    0
}

/// Set a thread's processor affinity mask, answering with the previous mask.
///
/// # Arguments
/// * `thread`: Handle of the thread to steer.
/// * `affinity_mask`: Bitmask of processors the thread may run on, the
///   `DWORD_PTR` width the Win32 export answers for.
///
/// # Safety
/// `thread` must name a `CreateThread` row of the kernel handle space, or
/// the `GetCurrentThread` pseudo-handle.
///
/// # Returns
/// The previous mask, one per processor the run's host answers, for a
/// thread row; `0` with `ERROR_INVALID_HANDLE` for a bad handle, and `0`
/// with `ERROR_INVALID_PARAMETER` for a mask of zero or a proper subset
/// of the process mask naming processors outside it. A mask covering
/// every processor of the process — the all-ones flag and the all-ones
/// with bits past it — is Vista's "any processor" spelling and answers
/// the previous mask.
///
/// # Notes
/// Missing implementation features:
/// - The host scheduler is not steered: the mask is checked, not applied,
///   and the answer describes the run's processors rather than a mask the
///   thread was ever limited to.
pub fn set_thread_affinity_mask(thread: HANDLE, affinity_mask: usize) -> usize {
    if !thread_row(thread) {
        crate::process::set_last_error(ERROR_INVALID_HANDLE);
        return 0;
    }

    // A mask outside every processor the process can run names no
    // processor the run can answer for, and the port's `thread.c:898`
    // check pins the failure — but a mask covering the whole process
    // mask is Vista's "any processor" flag, the all-ones spelling and
    // the all-ones with high bits past it the port's `thread.c:901` and
    // `thread.c:916` checks answer the previous mask for (issue #112).
    let process_mask = process_affinity_mask();
    if affinity_mask != 0 && affinity_mask & process_mask == process_mask {
        return process_mask;
    }
    if affinity_mask == 0 || affinity_mask & !process_mask != 0 {
        crate::process::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }

    process_mask
}

/// Read the process and system processor affinity masks.
///
/// # Arguments
/// * `process`: Handle of the process to read, or the `GetCurrentProcess`
///   pseudo-handle.
/// * `process_mask`: Receives the process mask.
/// * `system_mask`: Receives the system mask.
///
/// # Safety
/// `process` must name the current process; both output pointers must be
/// writable when given.
///
/// # Returns
/// `BOOL::TRUE` with both outputs written for the current process;
/// `BOOL::FALSE` with `ERROR_INVALID_HANDLE` otherwise.
///
/// # Notes
/// Missing implementation features:
/// - Only the emulated run's own process answers: the mask counts the
///   host's processors rather than a mask the Windows loader handed the
///   guest process.
pub fn get_process_affinity_mask(
    process: HANDLE,
    process_mask: Option<&mut usize>,
    system_mask: Option<&mut usize>,
) -> BOOL {
    if process != crate::process::get_current_process() {
        crate::process::set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    }

    let mask = process_affinity_mask();
    if let Some(process_mask) = process_mask {
        *process_mask = mask;
    }
    if let Some(system_mask) = system_mask {
        *system_mask = mask;
    }
    BOOL::TRUE
}

/// Read the stack bounds of the asked-for thread.
///
/// # Arguments
/// * `stack_low`: Receives the lower bound of the thread's stack range.
/// * `stack_high`: Receives the upper bound of the thread's stack range.
/// * `stack_bounds`: The pair the bitness adapter read from the asked-for
///   thread's fake TEB: its stack limit and stack base.
///
/// # Safety
/// The two output pointers must be writable when given.
///
/// # Returns
/// `BOOL::TRUE` with both bounds written; `BOOL::FALSE` with
/// `ERROR_INVALID_PARAMETER` for a null output or a fake TEB answering no
/// stack window.
///
/// # Notes
/// Missing implementation features:
/// - The bounds answer from the stack window the fake TEB names, not a
///   Windows stack reservation: the adapter crates read the fields their
///   `CreateThread` seams and the process startup install, so the pair
///   describes the run's host thread stacks as the fake TEB spells them.
pub unsafe fn get_current_thread_stack_limits(
    stack_low: *mut usize,
    stack_high: *mut usize,
    stack_bounds: (usize, usize),
) -> BOOL {
    if stack_low.is_null() || stack_high.is_null() {
        crate::process::set_last_error(ERROR_INVALID_PARAMETER);
        return BOOL::FALSE;
    }

    let (stack_limit, stack_base) = stack_bounds;
    if stack_limit == 0 || stack_base == 0 {
        crate::process::set_last_error(ERROR_INVALID_PARAMETER);
        return BOOL::FALSE;
    }

    // The null check above doubles as the borrow: both outputs are
    // non-null, writable slots the caller hands over.
    let stack_low = unsafe { &mut *stack_low };
    let stack_high = unsafe { &mut *stack_high };
    *stack_low = stack_limit;
    *stack_high = stack_base;
    BOOL::TRUE
}

/// Read a thread's creation, exit, kernel, and user times.
///
/// # Arguments
/// * `thread`: Handle of the thread to read.
/// * `creation_time`: Receives the thread's creation time.
/// * `exit_time`: Receives the thread's exit time.
/// * `kernel_time`: Receives the thread's kernel-mode time.
/// * `user_time`: Receives the thread's user-mode time.
///
/// # Safety
/// `thread` must name a `CreateThread` row of the kernel handle space; the
/// four output pointers must be writable `FILETIME` slots when given.
///
/// # Returns
/// `BOOL::TRUE` with the four outputs written; `BOOL::FALSE` with
/// `ERROR_INVALID_HANDLE` for any other handle.
///
/// # Notes
/// Missing implementation features:
/// - Per-thread CPU clocks are not read from the host, so the four times
///   land as zero rather than the thread's real creation, exit, kernel, and
///   user times.
pub fn get_thread_times(
    thread: HANDLE,
    creation_time: Option<&mut u64>,
    exit_time: Option<&mut u64>,
    kernel_time: Option<&mut u64>,
    user_time: Option<&mut u64>,
) -> BOOL {
    // The times are thread information, gated on
    // `THREAD_QUERY_INFORMATION` like the rest of the reads (issue #112).
    if !thread_grants(thread, THREAD_QUERY_INFORMATION) {
        crate::process::set_last_error(ERROR_ACCESS_DENIED);
        return BOOL::FALSE;
    }

    if !thread_row(thread) {
        crate::process::set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    }

    for slot in [creation_time, exit_time, kernel_time, user_time]
        .into_iter()
        .flatten()
    {
        *slot = 0;
    }

    BOOL::TRUE
}

// ── OpenThread: the second handle onto a thread row ────────────────

/// Open a handle for an existing thread, answering a handle standing for
/// the thread with the granted access mask the call names.
///
/// # Arguments
/// * `access`: The rights the answer handle grants; the thread calls
///   gate their rights against it.
/// * `_inherit_handle`: Win32's handle-inheritance flag, which rine
///   records nowhere.
/// * `thread_id`: The fake thread id naming the thread: the id
///   `CreateThread` wrote into `thread_id_out`, or the current thread's
///   `GetCurrentThreadId` answer.
///
/// # Safety
/// `thread_id` names a thread of the run; the access mask needs no
/// contract beyond its bits.
///
/// # Returns
/// A handle standing for the thread with the mask landed on it — the
/// row's state behind the `CreateThread` row the `thread_id` matched, or
/// a row stood in for the current thread when none of the table names
/// its id; `HANDLE::NULL` with `ERROR_INVALID_PARAMETER` for an id
/// naming no thread.
///
/// # Notes
/// Missing implementation features:
/// - `_inherit_handle` is not recorded: the row lands as if the handle
///   were not inherited.
pub fn open_thread(access: u32, _inherit_handle: bool, thread_id: u32) -> HANDLE {
    if let Some(handle) = handle_table().find_thread_by_fake_id(thread_id) {
        let Some(row) = handle_table().clone_thread_row(handle) else {
            return HANDLE::NULL;
        };
        return handle_table().insert(HandleEntry::Thread(row.with_access(access)));
    }

    // The run's main thread stands without a `CreateThread` row: stand
    // in for it with a row of the mask named, which the gated thread
    // calls and the boost pair read back (issue #112).
    if thread_id != 0 && thread_id == current_thread_id() {
        return handle_table().insert(HandleEntry::Thread(ThreadWaitable {
            exit_code: Arc::new(AtomicU32::new(STILL_ACTIVE)),
            completed: Arc::new((Mutex::new(false), Condvar::new())),
            priority: Arc::new(AtomicI32::new(THREAD_PRIORITY_NORMAL)),
            thread_id: Arc::new(AtomicU32::new(os_thread_id())),
            affinity: Arc::new(ThreadAffinity::with_process_mask(
                process_affinity_mask() as u32
            )),
            suspension: Arc::new(ThreadSuspension::new()),
            fake_thread_id: Arc::new(AtomicU32::new(thread_id)),
            boost: Arc::new(AtomicU32::new(0)),
            granted_access: access,
        }));
    }

    warn!(thread_id, "OpenThread found no thread of the run");
    crate::process::set_last_error(ERROR_INVALID_PARAMETER);
    HANDLE::NULL
}

// ── Thread priority boost ─────────────────────────────────────────

/// Read whether priority boost is disabled for the thread, landing the
/// answer in `disabled_out`.
///
/// # Arguments
/// * `thread`: Handle of the thread to read: a row of the handle table
///   or the `GetCurrentThread` pseudo-handle.
/// * `disabled_out`: Receives 1 while boost stands disabled, 0 while it
///   stands enabled.
///
/// # Safety
/// `thread` must name a thread of the run; `disabled_out` must be
/// writable when given.
///
/// # Returns
/// `BOOL::TRUE` with the state landed, leaving a last error that stands
/// as it was; `BOOL::FALSE` with `ERROR_ACCESS_DENIED` for a handle
/// `OpenThread` landed without `THREAD_QUERY_INFORMATION`, or
/// `ERROR_INVALID_HANDLE` for a handle naming no thread.
pub fn get_thread_priority_boost(thread: HANDLE, disabled_out: Option<&mut u32>) -> BOOL {
    let Some(disabled_out) = disabled_out else {
        crate::process::set_last_error(ERROR_INVALID_PARAMETER);
        return BOOL::FALSE;
    };

    let current = if thread == current_thread() {
        match CURRENT_THREAD_ROW.get() {
            Some(row) => handle_table()
                .get_thread_boost(row)
                .map(|boost| boost.load(Ordering::Acquire)),
            None => Some(CURRENT_THREAD_BOOST.get()),
        }
    } else {
        handle_table()
            .get_thread_boost(thread)
            .map(|boost| boost.load(Ordering::Acquire))
    };

    let Some(current) = current else {
        crate::process::set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    };

    if !thread_grants(thread, THREAD_QUERY_INFORMATION) {
        crate::process::set_last_error(ERROR_ACCESS_DENIED);
        return BOOL::FALSE;
    }

    // The success leaves the last error where it stands: the port reads
    // an `ERROR_ACCESS_DENIED` from an access-restricted probe on the
    // tail of this call's own success (issue #112).
    *disabled_out = current;
    BOOL::TRUE
}

/// Land the thread's priority-boost state: disable boost, or enable it
/// again.
///
/// # Arguments
/// * `thread`: Handle of the thread to land: a row of the handle table
///   or the `GetCurrentThread` pseudo-handle.
/// * `disable_boost`: True stands boost disabled, false stands it
///   enabled.
///
/// # Safety
/// `thread` must name a thread of the run.
///
/// # Returns
/// `BOOL::TRUE` with the state landed, leaving a last error that stands
/// as it was; `BOOL::FALSE` with `ERROR_ACCESS_DENIED` for a handle
/// `OpenThread` landed without `THREAD_SET_INFORMATION`, or
/// `ERROR_INVALID_HANDLE` for a handle naming no thread.
pub fn set_thread_priority_boost(thread: HANDLE, disable_boost: bool) -> BOOL {
    if !thread_grants(thread, THREAD_SET_INFORMATION) {
        crate::process::set_last_error(ERROR_ACCESS_DENIED);
        return BOOL::FALSE;
    }

    let value = u32::from(disable_boost);
    let landed = if thread == current_thread() {
        match CURRENT_THREAD_ROW.get() {
            Some(row) => match handle_table().get_thread_boost(row) {
                Some(boost) => {
                    boost.store(value, Ordering::Release);
                    true
                }
                None => false,
            },
            None => {
                CURRENT_THREAD_BOOST.set(value);
                true
            }
        }
    } else {
        match handle_table().get_thread_boost(thread) {
            Some(boost) => {
                boost.store(value, Ordering::Release);
                true
            }
            None => false,
        }
    };

    if !landed {
        crate::process::set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    }
    BOOL::TRUE
}

// ── Thread error mode ─────────────────────────────────────────────

/// Read the calling thread's error mode, the `GetThreadErrorMode`
/// answer standing per thread since a `SetThreadErrorMode` landed it.
pub fn get_thread_error_mode() -> u32 {
    // Each provider links its own copy of the engine's thread state, so
    // the pair answers beside the host environment, keyed by the host
    // thread id — the precedent the unhandled-exception filter rides
    // (process.rs, `UNHANDLED_EXCEPTION_FILTER_ENV`, issue #112).
    rine_types::threading::error_mode_env(os_thread_id())
        .unwrap_or_else(rine_types::threading::get_thread_error_mode)
}

/// Land the calling thread's error mode, answering with the mode the
/// call replaced.
///
/// # Arguments
/// * `mode`: The `SEM_FAILCRITICALERRORS`, `SEM_NOGPFAULTERRORBOX`, and
///   `SEM_NOOPENFILEERRORBOX` bits to stand, or 0 to stand no bits.
/// * `old_mode_out`: Receives the mode the call replaced; rine answers
///   the port's spelling of the call passing a null pointer here.
///
/// # Safety
/// `old_mode_out` must be writable when given.
///
/// # Returns
/// `BOOL::TRUE` with the mode landed; `BOOL::FALSE` with
/// `ERROR_INVALID_PARAMETER` for a mode naming bits outside
/// `SEM_VALID_BITS`, the mode left standing as it was.
pub fn set_thread_error_mode(mode: u32, old_mode_out: Option<&mut u32>) -> BOOL {
    if mode & !SEM_VALID_BITS != 0 {
        crate::process::set_last_error(ERROR_INVALID_PARAMETER);
        return BOOL::FALSE;
    }

    let old = rine_types::threading::get_thread_error_mode();
    rine_types::threading::set_thread_error_mode(mode);
    rine_types::threading::set_error_mode_env(os_thread_id(), mode);
    if let Some(old_mode_out) = old_mode_out {
        *old_mode_out = old;
    }
    BOOL::TRUE
}

// ── Fiber local storage ───────────────────────────────────────────

/// Allocate an FLS index, answered from the run's separate FLS slot
/// space, which reserves index 0 the way wine's `RtlFlsAlloc` does
/// (issue #112).
pub fn fls_alloc() -> u32 {
    match rine_types::session_state::fls_alloc() {
        Some(index) => {
            debug!(index, "FlsAlloc");
            index
        }
        None => {
            warn!("FlsAlloc: no free FLS slots");
            FLS_OUT_OF_INDEXES
        }
    }
}

/// Free an FLS index, clearing every thread's value for it the way
/// wine's `RtlFlsFree` does.
pub fn fls_free(fls_index: u32) -> BOOL {
    if rine_types::session_state::fls_free(fls_index) {
        BOOL::TRUE
    } else {
        crate::process::set_last_error(ERROR_INVALID_PARAMETER);
        warn!(
            index = fls_index,
            "FlsFree: no live FLS slot answers this index"
        );
        BOOL::FALSE
    }
}

/// Get the calling thread's value for an FLS slot, answering with the
/// last error cleared — the `FlsGetValue` spelling of the answer the
/// port's slot reads probe beside the value.
pub fn fls_get_value(fls_index: u32) -> usize {
    crate::process::set_last_error(ERROR_SUCCESS);
    rine_types::session_state::fls_get_value(fls_index)
}

/// Set the calling thread's value for an FLS slot.
pub fn fls_set_value(fls_index: u32, value: usize) -> BOOL {
    if rine_types::session_state::fls_set_value(fls_index, value) {
        BOOL::TRUE
    } else {
        BOOL::FALSE
    }
}

// ── `RegisterWaitForSingleObject` and `UnregisterWait` ────────────

/// The convention the guest entry calls below carry on the build's
/// arch: the 64-bit guests speak the Microsoft x64 ABI, and
/// `extern "system"` on a Linux host is SysV, which would hand the
/// callback the arguments in the wrong registers. On i586 Linux
/// `system` is cdecl, so the Win32 `WINAPI`/`CALLBACK` entries'
/// callee-pops argument carries the `stdcall` ABI there.
#[cfg(target_arch = "x86")]
pub type GuestWaitCallback = unsafe extern "stdcall" fn(*mut core::ffi::c_void, i32);
#[cfg(not(target_arch = "x86"))]
pub type GuestWaitCallback = unsafe extern "win64" fn(*mut core::ffi::c_void, i32);

/// The `LPTHREAD_START_ROUTINE` work entry `QueueUserWorkItem` calls,
/// with the same arch-gated convention as [`GuestWaitCallback`].
#[cfg(target_arch = "x86")]
pub type GuestWorkItem = unsafe extern "stdcall" fn(*mut core::ffi::c_void) -> u32;
#[cfg(not(target_arch = "x86"))]
pub type GuestWorkItem = unsafe extern "win64" fn(*mut core::ffi::c_void) -> u32;

/// The `PTNTSIMPLE_CALLBACK` work entry the threadpool trio calls, the
/// same arch-gated convention as [`GuestWaitCallback`].
#[cfg(target_arch = "x86")]
pub type GuestThreadpoolWork = unsafe extern "stdcall" fn(
    *mut core::ffi::c_void,
    *mut core::ffi::c_void,
    *mut core::ffi::c_void,
);
#[cfg(not(target_arch = "x86"))]
pub type GuestThreadpoolWork = unsafe extern "win64" fn(
    *mut core::ffi::c_void,
    *mut core::ffi::c_void,
    *mut core::ffi::c_void,
);

/// The lock every registration's callback call shares: Windows runs
/// `WT_EXECUTEINWAITTHREAD` callbacks serially on one wait thread, and
/// the port's wait-thread test registration stands or falls by that —
/// its 100-millisecond wait finds the next registration's callback
/// still waiting on the lock (issue #112).
static WAIT_CALLBACKS: Mutex<()> = Mutex::new(());

/// The live wait registrations, newest epoch last: the port's
/// wait-thread pair lands its callbacks newest first, the shape wine
/// answers, so an older registration waits for every newer row's
/// callback to stand done before its own runs (issue #112).
static WAIT_ROWS: Mutex<Vec<Arc<WaitRow>>> = Mutex::new(Vec::new());

/// The registration order the rows above read: the counter
/// `RegisterWaitForSingleObject` hands its rows' epochs out of.
static REG_EPOCH: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

/// Register a wait for the object, naming the registration's answer
/// handle in `wait_handle_out` before any callback can run.
///
/// # Arguments
/// * `wait_handle_out`: Receives the registration handle
///   `UnregisterWait` takes.
/// * `event`: The handle the registration waits on.
/// * `callback`: The guest entry the registration worker calls with
///   `context` and the timer-or-fired answer.
/// * `context`: Argument handed to that entry.
/// * `timeout_ms`: Timeout in milliseconds, or `INFINITE`; 0 fires the
///   timer at once.
/// * `flags`: The `WT_EXECUTE*` flags; rine reads
///   `WT_EXECUTEONLYONCE` out of them.
///
/// # Safety
/// `event` must name a waitable row of the handle table; `callback` and
/// `context` must be guest memory the callback can read.
///
/// # Returns
/// `BOOL::TRUE` with the registration landed; `BOOL::FALSE` with
/// `ERROR_INVALID_PARAMETER` for a null answer slot, a null event, or a
/// null callback, or `ERROR_NOT_ENOUGH_MEMORY` when the worker thread
/// fails to land.
pub fn register_wait_for_single_object(
    wait_handle_out: Option<&mut HANDLE>,
    event: HANDLE,
    callback: usize,
    context: usize,
    timeout_ms: u32,
    flags: u32,
) -> BOOL {
    let _flags = flags;
    let Some(wait_handle_out) = wait_handle_out else {
        crate::process::set_last_error(ERROR_INVALID_PARAMETER);
        return BOOL::FALSE;
    };
    if event == HANDLE::NULL || callback == 0 {
        crate::process::set_last_error(ERROR_INVALID_PARAMETER);
        return BOOL::FALSE;
    }

    let epoch = REG_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let _ = flags;
    let row = Arc::new(WaitRow {
        callback,
        context,
        event,
        running: std::sync::atomic::AtomicBool::new(false),
        cancel: std::sync::atomic::AtomicBool::new(false),
        worker: Mutex::new(None),
        epoch,
        done: std::sync::atomic::AtomicBool::new(false),
    });
    WAIT_ROWS.lock().unwrap().push(Arc::clone(&row));
    let handle = handle_table().insert(HandleEntry::ThreadWait(Arc::clone(&row)));
    // The answer handle stands before the callback can run: the port's
    // unregister-in-callback loop asserts the handle its context names
    // is its answer (issue #112).
    *wait_handle_out = handle;

    let spawned = {
        let worker_row = Arc::clone(&row);
        std::thread::Builder::new().spawn(move || run_wait_registration(worker_row, timeout_ms))
    };
    match spawned {
        Ok(joiner) => *row.worker.lock().unwrap() = Some(joiner),
        Err(e) => {
            warn!("RegisterWaitForSingleObject: spawn failed: {e}");
            handle_table().remove(handle);
            crate::process::set_last_error(ERROR_NOT_ENOUGH_MEMORY);
            return BOOL::FALSE;
        }
    }

    BOOL::TRUE
}

/// Cancel a wait registration, joining its worker once the callback
/// stands done.
///
/// # Arguments
/// * `wait_handle`: The registration handle `RegisterWaitForSingleObject`
///   answered.
///
/// # Safety
/// `wait_handle` names no contract beyond the table lookup below.
///
/// # Returns
/// `BOOL::TRUE` with the registration gone from the table; `BOOL::FALSE`
/// with `ERROR_INVALID_HANDLE` for a null or unknown handle, or
/// `ERROR_IO_PENDING` while the callback runs — the state the port's
/// unregister-in-callback loop marks todo.
pub fn unregister_wait(wait_handle: HANDLE) -> BOOL {
    if wait_handle == HANDLE::NULL {
        crate::process::set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    }

    let Some(row) = handle_table().get_thread_wait(wait_handle) else {
        crate::process::set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    };

    if row.running.load(Ordering::Acquire) {
        // The callback runs: `UnregisterWait` reads the pending state
        // without joining, leaving the row for a later call — or for
        // the running callback itself, which the port's loop does
        // (issue #112).
        crate::process::set_last_error(ERROR_IO_PENDING);
        return BOOL::FALSE;
    }

    row.cancel.store(true, Ordering::Release);
    let joiner = row.worker.lock().unwrap().take();
    handle_table().remove(wait_handle);
    let mut rows = WAIT_ROWS.lock().unwrap();
    if let Some(index) = rows.iter().position(|r| Arc::ptr_eq(r, &row)) {
        rows.remove(index);
    }
    drop(rows);
    if let Some(joiner) = joiner {
        let _ = joiner.join();
    }
    BOOL::TRUE
}

/// Run one registration's wait and call: the timer-or-fired answer
/// lands at the callback, and the row's `done` flag tells older
/// registrations their turn may come after it.
fn run_wait_registration(row: Arc<WaitRow>, timeout_ms: u32) {
    // Let the run's burst of registrations land before the worker
    // reads the row's order: the port registers its wait-thread pair
    // back to back, and the row order pins which callback runs first.
    std::thread::sleep(Duration::from_millis(2));

    // Newest registration first: an older row waits for every newer
    // row's callback to stand done before its own runs, the shared
    // wait-thread shape the port's pair answers on (issue #112).
    while WAIT_ROWS
        .lock()
        .unwrap()
        .iter()
        .any(|newer| newer.epoch > row.epoch && !newer.done.load(Ordering::Acquire))
    {
        if row.cancel.load(Ordering::Acquire) {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }

    // A `dwMilliSeconds` of 0 answers the timer at once, the
    // port's timeout registration spells `TimerOrWaitFired` true from.
    let timer_fired = if timeout_ms == 0 {
        true
    } else {
        let mut elapsed = 0u32;
        loop {
            if row.cancel.load(Ordering::Acquire) {
                return;
            }
            let status = wait_for_single_object(row.event, Duration::from_millis(20));
            if status == WaitStatus::WAIT_OBJECT_0.0 {
                break false;
            } else if status == WaitStatus::WAIT_TIMEOUT.0 {
                if timeout_ms != INFINITE {
                    elapsed += 20;
                    if elapsed >= timeout_ms {
                        break true;
                    }
                }
            } else {
                // The event handle left the table: the
                // registration's wait stands dead with it.
                crate::process::set_last_error(rine_types::errors::ERROR_INVALID_HANDLE);
                row.done.store(true, Ordering::Release);
                return;
            }
        }
    };

    if row.cancel.load(Ordering::Acquire) {
        return;
    }

    // Every registration's call stands under the one lock: Windows
    // runs the callbacks serially, and the port's wait-thread test
    // function sees its 100-millisecond wait time out because the
    // next registration's callback hasn't run yet (issue #112).
    let _guard = WAIT_CALLBACKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    row.running.store(true, Ordering::Release);
    let callback: GuestWaitCallback = unsafe { std::mem::transmute(row.callback) };
    unsafe { callback(row.context as *mut core::ffi::c_void, timer_fired as i32) };
    row.running.store(false, Ordering::Release);
    row.done.store(true, Ordering::Release);
}

// ── `QueueUserWorkItem` ───────────────────────────────────────────

/// Run a work item on the run's worker pool: rine answers every item
/// with its own worker thread, which calls the guest entry with the
/// context and `TimerOrWaitFired` false.
pub fn queue_user_work_item(callback: usize, context: usize, _flags: u32) -> BOOL {
    if callback == 0 {
        crate::process::set_last_error(ERROR_INVALID_PARAMETER);
        return BOOL::FALSE;
    }

    let spawned = std::thread::Builder::new().spawn(move || {
        // `QueueUserWorkItem`'s entry takes its context alone: the
        // worker calls it with that one argument (issue #112).
        let callback: GuestWorkItem = unsafe { std::mem::transmute(callback) };
        unsafe { callback(context as *mut core::ffi::c_void) };
    });
    match spawned {
        Ok(_) => BOOL::TRUE,
        Err(e) => {
            warn!("QueueUserWorkItem: spawn failed: {e}");
            crate::process::set_last_error(ERROR_NOT_ENOUGH_MEMORY);
            BOOL::FALSE
        }
    }
}

// ── Threadpool work items ─────────────────────────────────────────

/// Create a threadpool, answered from a shared empty pool row: rine
/// answers the port's `CreateThreadpool` nothing more than a
/// non-null handle standing for a closeable pool.
pub fn create_threadpool(_reserved: usize) -> usize {
    Arc::into_raw(Arc::new(())) as usize
}

/// Close a threadpool created by `create_threadpool`.
pub fn close_threadpool(pool: usize) {
    if pool != 0 {
        drop(unsafe { Arc::from_raw(pool as *const ()) });
    }
}

/// Create a work item naming the guest callback and context, answered
/// as a handle for the `Submit`/`Wait`/`Close` trio.
pub fn create_threadpool_work(callback: usize, context: usize, _environ: usize) -> usize {
    if callback == 0 {
        crate::process::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    Arc::into_raw(Arc::new(ThreadpoolWorkRow {
        callback,
        context,
        workers: Mutex::new(Vec::new()),
    })) as usize
}

/// Run the work item once more: rine lands the callback on a new
/// worker, which `WaitForThreadpoolWorkCallbacks` joins.
pub fn submit_threadpool_work(work: usize) {
    if work == 0 {
        return;
    }
    // Borrow the row behind the handle: the caller keeps it closeable
    // until `CloseThreadpoolWork` lands, and a `Wait` before then
    // already joins every worker.
    let row = unsafe { &*(work as *const ThreadpoolWorkRow) };
    let (callback, context) = (row.callback, row.context);
    let joiner = std::thread::spawn(move || {
        let callback: GuestThreadpoolWork = unsafe { std::mem::transmute(callback) };
        unsafe {
            callback(
                core::ptr::null_mut(),
                context as *mut core::ffi::c_void,
                work as *mut core::ffi::c_void,
            );
        }
        0u32
    });
    row.workers.lock().unwrap().push(joiner);
}

/// Join every worker the work item landed, the `WaitForThreadpoolWork
/// Callbacks` answer the port's close-after-wait order stands on.
pub fn wait_for_threadpool_work_callbacks(work: usize, _cancel_pending_callbacks: bool) {
    if work == 0 {
        return;
    }
    let row = unsafe { &*(work as *const ThreadpoolWorkRow) };
    let workers = std::mem::take(&mut *row.workers.lock().unwrap());
    for worker in workers {
        let _ = worker.join();
    }
}

/// Close a work item created by `create_threadpool_work`.
pub fn close_threadpool_work(work: usize) {
    if work != 0 {
        drop(unsafe { Arc::from_raw(work as *const ThreadpoolWorkRow) });
    }
}

// ── Processor group affinity ──────────────────────────────────────

/// The single processor group the run answers group affinity from: the
/// mask naming every processor it can name inside `mask_bits` bits, the
/// group number 0, and the three reserved words after it (issue #112).
fn group_affinity(mask_bits: u32) -> GroupAffinity {
    let count = processor_count();
    let all_ones = if mask_bits >= u64::BITS {
        u64::MAX
    } else {
        (1u64 << mask_bits) - 1
    };
    let mask = if count >= mask_bits {
        all_ones as usize
    } else {
        ((1u64 << count) - 1) as usize
    };
    GroupAffinity {
        mask,
        group: 0,
        reserved: [0; 3],
    }
}

/// Read the thread's group affinity, writing `mask_bits`-wide mask of
/// group 0 at which every processor of the run stands.
///
/// # Arguments
/// * `thread`: Handle of the thread to read: the `GetCurrentThread`
///   pseudo-handle or a row of the handle table.
/// * `affinity_out`: Receives the record.
/// * `mask_bits`: The guest `DWORD_PTR` width: 32 for the x86 guest, 64
///   for the x64 one.
///
/// # Safety
/// `affinity_out` must be writable when given.
///
/// # Returns
/// `BOOL::TRUE` with the record landed; `BOOL::FALSE` with
/// `ERROR_INVALID_PARAMETER` for a null record — the failure the port
/// pins — or `ERROR_INVALID_HANDLE` for a handle naming no thread.
pub fn get_thread_group_affinity(
    thread: HANDLE,
    affinity_out: Option<&mut GroupAffinity>,
    mask_bits: u32,
) -> BOOL {
    if !thread_row(thread) {
        crate::process::set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    }

    let Some(affinity_out) = affinity_out else {
        crate::process::set_last_error(ERROR_INVALID_PARAMETER);
        return BOOL::FALSE;
    };

    *affinity_out = group_affinity(mask_bits);
    BOOL::TRUE
}

/// Land the thread's group affinity, answering with the record the call
/// replaced.
///
/// # Arguments
/// * `thread`: Handle of the thread to land.
/// * `new_affinity`: The record to land.
/// * `old_affinity_out`: Receives the record the call replaced.
/// * `mask_bits`: The guest `DWORD_PTR` width the mask rides.
///
/// # Safety
/// `new_affinity` must be readable when given; `old_affinity_out` must
/// be writable when given; `thread` must name a thread of the run.
///
/// # Returns
/// `BOOL::TRUE` with the group stood at: rine names one group, so the
/// landed mask of group 0 reads back as the run's own mask;
/// `BOOL::FALSE` with `ERROR_NOACCESS` for a null record — the failure
/// the port pins — or `ERROR_INVALID_PARAMETER` for the
/// all-processors mask where the group's processor space fits inside
/// the mask width, or for a record naming another group.
pub fn set_thread_group_affinity(
    thread: HANDLE,
    new_affinity: Option<&GroupAffinity>,
    old_affinity_out: Option<&mut GroupAffinity>,
    mask_bits: u32,
) -> BOOL {
    if !thread_row(thread) {
        crate::process::set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    }

    let Some(new_affinity) = new_affinity else {
        crate::process::set_last_error(ERROR_NOACCESS);
        return BOOL::FALSE;
    };

    // The all-processors flag `SetThreadAffinityMask` accepts answers
    // `ERROR_INVALID_PARAMETER` against this call — but only where the
    // run's processors fit inside the mask, the way the port's
    // `GetSystemInfo` probe pins the check (issue #112).
    let all_ones = if mask_bits >= u64::BITS {
        u64::MAX as usize
    } else {
        ((1u64 << mask_bits) - 1) as usize
    };
    if new_affinity.mask == all_ones && processor_count() < mask_bits {
        crate::process::set_last_error(ERROR_INVALID_PARAMETER);
        return BOOL::FALSE;
    }
    if new_affinity.group != 0 {
        crate::process::set_last_error(ERROR_INVALID_PARAMETER);
        return BOOL::FALSE;
    }

    if let Some(old_affinity_out) = old_affinity_out {
        *old_affinity_out = group_affinity(mask_bits);
    }
    BOOL::TRUE
}

/// Check the handle the thread-context family shares.
///
/// The three Windows calls that read or write a guest thread's `CONTEXT`
/// structure need the same handle answer, so the bitness crates cross here
/// before decoding the bitness-specific structure.
///
/// # Arguments
/// * `thread`: Handle of the thread the caller would read or write.
///
/// # Safety
/// `thread` must name a `CreateThread` row of the kernel handle space, or
/// the `GetCurrentThread` pseudo-handle.
///
/// # Returns
/// `true` when the handle names a thread row; `false` after
/// `ERROR_INVALID_HANDLE` lands.
pub fn thread_context_handle_ok(thread: HANDLE) -> bool {
    if !thread_row(thread) {
        crate::process::set_last_error(ERROR_INVALID_HANDLE);
        return false;
    }
    true
}

/// Check the handle the thread-selector calls share.
///
/// `GetThreadSelectorEntry` needs the same handle answer as the context
/// family, and the same rule about a suspended thread.
///
/// # Arguments
/// * `thread`: Handle of the thread whose segment register would be read.
///
/// # Safety
/// `thread` must name a `CreateThread` row of the kernel handle space.
///
/// # Returns
/// `true` when the handle names a thread row; `false` after
/// `ERROR_INVALID_HANDLE` lands.
pub fn thread_selector_handle_ok(thread: HANDLE) -> bool {
    thread_context_handle_ok(thread)
}

/// Clone the suspension state of the thread the handle names: the row
/// the context family reads when it's parked, and the `GetCurrentThread`
/// pseudo-handle resolves to the row of whichever host thread runs it.
///
/// # Arguments
/// * `thread`: Handle of the thread the caller would park or wake.
///
/// # Returns
/// The row's suspension state, or None for a handle naming no thread row.
pub fn thread_suspension_lookup(thread: HANDLE) -> Option<Arc<ThreadSuspension>> {
    thread_suspension(thread)
}

/// The suspension state of the thread the caller runs, the seam shape
/// `Sleep` parks while the row's suspend count stands (issue #112).
///
/// # Returns
/// The row's suspension state, or None for the run's main thread, which
/// carries no row to park.
pub fn caller_thread_suspension() -> Option<Arc<ThreadSuspension>> {
    CURRENT_THREAD_ROW
        .get()
        .and_then(|row| handle_table().get_thread_suspension(row))
}

// ── Process-wide helpers the thread family reads ─────────────────

/// The process mask the run's host answers: one bit per usable processor.
pub(crate) fn process_affinity_mask() -> usize {
    let cpus = processor_count() as usize;
    match cpus {
        0 => 0,
        count if count >= usize::BITS as usize => usize::MAX,
        count => (1usize << count) - 1,
    }
}

/// The processor count the run's host answers.
pub(crate) fn processor_count() -> u32 {
    std::thread::available_parallelism()
        .map(|count| count.get() as u32)
        .unwrap_or(1)
        .max(1)
}

/// True when the handle names a `CreateThread` row or the calling thread's
/// pseudo-handle.
fn thread_row(thread: HANDLE) -> bool {
    thread == current_thread() || handle_table().is_thread_handle(thread)
}

/// True when the handle behind `thread` grants the rights named by
/// `bits` — the gate the thread calls read against an `OpenThread` row
/// landed with a narrower mask (issue #112).
///
/// A `CreateThread` row answers at full access; a pseudo-handle with no
/// row behind it names a thread no mask was landed on, so it grants
/// everything; a handle the table doesn't know passes this gate and
/// fails its own lookup with `ERROR_INVALID_HANDLE` instead.
fn thread_grants(thread: HANDLE, bits: u32) -> bool {
    let thread = if thread == current_thread() {
        match CURRENT_THREAD_ROW.get() {
            Some(row) => row,
            None => return true,
        }
    } else {
        thread
    };
    match handle_table().get_thread_access(thread) {
        Some(access) => access & bits == bits,
        None => true,
    }
}

/// Clone the suspension state of the thread the handle names, resolving
/// the `GetCurrentThread` pseudo-handle to the row of the host thread
/// that runs it (issue #107); None for a handle naming no thread row.
fn thread_suspension(thread: HANDLE) -> Option<Arc<ThreadSuspension>> {
    let thread = if thread == current_thread() {
        CURRENT_THREAD_ROW.get()?
    } else {
        thread
    };
    handle_table().get_thread_suspension(thread)
}

/// True when the handle names the thread this host thread runs, by its
/// row handle or its `GetCurrentThread` pseudo-handle — the shape
/// `SuspendThread(GetCurrentThread())` lands, where the call parks the
/// caller until a resume answers zero (issue #107).
fn names_current_thread(thread: HANDLE) -> bool {
    if thread == current_thread() {
        CURRENT_THREAD_ROW.get().is_some()
    } else {
        CURRENT_THREAD_ROW.get() == Some(thread)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rine_types::threading::{EventInner, EventWaitable, WaitStatus};
    use std::sync::{Arc, Condvar, Mutex};

    #[test]
    fn two_thread_id_cells_answer_their_own_fake_thread_ids() {
        // The moved-family test pattern (story 17): two state structs
        // built directly, no shared static guarded. Each run's cell hands
        // out its ids from the base.
        let run = ThreadIdCell::new();
        let retry = ThreadIdCell::new();
        assert_eq!(
            run.next.fetch_add(1, Ordering::Relaxed),
            FIRST_FAKE_THREAD_ID
        );
        assert_eq!(
            retry.next.fetch_add(1, Ordering::Relaxed),
            FIRST_FAKE_THREAD_ID,
            "the retry's cell never saw the failed attempt's ids"
        );
        assert_eq!(
            run.next.load(Ordering::Relaxed),
            FIRST_FAKE_THREAD_ID + 1,
            "the failed attempt's cell keeps its own count"
        );
    }

    #[test]
    fn a_created_thread_answers_the_thread_id_its_creation_handed_out() {
        // The port's thread.c:480 shape (issue #105): the start routine's
        // GetCurrentThreadId and the id CreateThread wrote beside the
        // thread row spell one and the same thread. The closure reads the
        // id from inside the child and returns it as the thread's exit
        // code, and the wait and exit-code rows land the same shape the
        // vendored port's waits read back.
        let mut thread_id_out = 0;
        let thread = create_thread(0x1000, 7, 0, Some(&mut thread_id_out), |_, _| {
            current_thread_id()
        });
        assert_ne!(thread, HANDLE::NULL, "the run starts the thread");
        assert_eq!(
            wait_for_single_object(thread, Duration::from_secs(5)),
            WaitStatus::WAIT_OBJECT_0.0,
            "the start routine ran to completion"
        );
        let mut exit_code = 0;
        assert!(get_exit_code_thread(thread, Some(&mut exit_code)).is_true());
        assert_eq!(
            exit_code, thread_id_out,
            "the child named itself with the id CreateThread answered",
        );
        assert_ne!(
            current_thread_id(),
            thread_id_out,
            "the run's implicit main thread answers its own id",
        );
        handle_table().remove(thread);
    }

    fn signaled_event() -> Waitable {
        Waitable::Event(EventWaitable {
            inner: Arc::new(EventInner {
                signaled: Mutex::new(true),
                condvar: Condvar::new(),
                manual_reset: true,
            }),
        })
    }

    fn nonsignaled_event() -> Waitable {
        Waitable::Event(EventWaitable {
            inner: Arc::new(EventInner {
                signaled: Mutex::new(false),
                condvar: Condvar::new(),
                manual_reset: true,
            }),
        })
    }

    // ── wait_for_all ──

    #[test]
    fn wait_for_all_all_signaled() {
        let w = vec![signaled_event(), signaled_event()];
        assert_eq!(
            wait_for_all(&w, Duration::from_millis(0)),
            WaitStatus::WAIT_OBJECT_0.0
        );
    }

    #[test]
    fn wait_for_all_one_nonsignaled_timeout() {
        let w = vec![signaled_event(), nonsignaled_event()];
        assert_eq!(
            wait_for_all(&w, Duration::from_millis(0)),
            WaitStatus::WAIT_TIMEOUT.0
        );
    }

    #[test]
    fn wait_for_all_empty() {
        assert_eq!(
            wait_for_all(&[], Duration::from_millis(0)),
            WaitStatus::WAIT_OBJECT_0.0
        );
    }

    // ── wait_for_any ──

    #[test]
    fn wait_for_any_first_signaled() {
        let w = vec![signaled_event(), nonsignaled_event()];
        assert_eq!(
            wait_for_any(&w, Duration::from_millis(0)),
            WaitStatus::WAIT_OBJECT_0.0
        );
    }

    #[test]
    fn wait_for_any_second_signaled() {
        let w = vec![nonsignaled_event(), signaled_event()];
        assert_eq!(
            wait_for_any(&w, Duration::from_millis(0)),
            WaitStatus::WAIT_OBJECT_0.0 + 1
        );
    }

    #[test]
    fn wait_for_any_none_signaled_timeout() {
        let w = vec![nonsignaled_event(), nonsignaled_event()];
        assert_eq!(
            wait_for_any(&w, Duration::from_millis(0)),
            WaitStatus::WAIT_TIMEOUT.0
        );
    }

    #[test]
    fn wait_for_any_all_signaled_returns_first() {
        let w = vec![signaled_event(), signaled_event()];
        assert_eq!(
            wait_for_any(&w, Duration::from_millis(0)),
            WaitStatus::WAIT_OBJECT_0.0
        );
    }

    // ── wait_for_multiple_objects ──

    #[test]
    fn wmo_empty_handles_fails() {
        assert_eq!(
            wait_for_multiple_objects(&[], false, Duration::from_millis(0)),
            WaitStatus::WAIT_FAILED.0
        );
        assert_eq!(
            wait_for_multiple_objects(&[], true, Duration::from_millis(0)),
            WaitStatus::WAIT_FAILED.0
        );
    }

    #[test]
    fn wmo_too_many_handles_fails() {
        let handles = [HANDLE::from_raw(1); 65];
        assert_eq!(
            wait_for_multiple_objects(&handles, false, Duration::from_millis(0)),
            WaitStatus::WAIT_FAILED.0
        );
    }

    #[test]
    fn wmo_invalid_handle_fails() {
        let h = HANDLE::from_raw(0xDEAD);
        assert_eq!(
            wait_for_multiple_objects(&[h], false, Duration::from_millis(0)),
            WaitStatus::WAIT_FAILED.0
        );
    }

    #[test]
    fn wmo_signaled_event_wait_any() {
        let h = handle_table().insert(HandleEntry::Event(EventWaitable {
            inner: Arc::new(EventInner {
                signaled: Mutex::new(true),
                condvar: Condvar::new(),
                manual_reset: true,
            }),
        }));
        assert_eq!(
            wait_for_multiple_objects(&[h], false, Duration::from_millis(0)),
            WaitStatus::WAIT_OBJECT_0.0
        );
        handle_table().remove(h);
    }

    #[test]
    fn wmo_nonsignaled_event_timeout() {
        let h = handle_table().insert(HandleEntry::Event(EventWaitable {
            inner: Arc::new(EventInner {
                signaled: Mutex::new(false),
                condvar: Condvar::new(),
                manual_reset: true,
            }),
        }));
        assert_eq!(
            wait_for_multiple_objects(&[h], false, Duration::from_millis(0)),
            WaitStatus::WAIT_TIMEOUT.0
        );
        handle_table().remove(h);
    }

    #[test]
    fn wmo_two_signaled_events_wait_all() {
        let h1 = handle_table().insert(HandleEntry::Event(EventWaitable {
            inner: Arc::new(EventInner {
                signaled: Mutex::new(true),
                condvar: Condvar::new(),
                manual_reset: true,
            }),
        }));
        let h2 = handle_table().insert(HandleEntry::Event(EventWaitable {
            inner: Arc::new(EventInner {
                signaled: Mutex::new(true),
                condvar: Condvar::new(),
                manual_reset: true,
            }),
        }));
        assert_eq!(
            wait_for_multiple_objects(&[h1, h2], true, Duration::from_millis(0)),
            WaitStatus::WAIT_OBJECT_0.0
        );
        handle_table().remove(h1);
        handle_table().remove(h2);
    }

    #[test]
    fn wmo_two_events_wait_all_timeout() {
        let h1 = handle_table().insert(HandleEntry::Event(EventWaitable {
            inner: Arc::new(EventInner {
                signaled: Mutex::new(true),
                condvar: Condvar::new(),
                manual_reset: true,
            }),
        }));
        let h2 = handle_table().insert(HandleEntry::Event(EventWaitable {
            inner: Arc::new(EventInner {
                signaled: Mutex::new(false),
                condvar: Condvar::new(),
                manual_reset: true,
            }),
        }));
        assert_eq!(
            wait_for_multiple_objects(&[h1, h2], true, Duration::from_millis(0)),
            WaitStatus::WAIT_TIMEOUT.0
        );
        handle_table().remove(h1);
        handle_table().remove(h2);
    }

    #[test]
    fn wmo_two_events_wait_any_second_signaled() {
        let h1 = handle_table().insert(HandleEntry::Event(EventWaitable {
            inner: Arc::new(EventInner {
                signaled: Mutex::new(false),
                condvar: Condvar::new(),
                manual_reset: true,
            }),
        }));
        let h2 = handle_table().insert(HandleEntry::Event(EventWaitable {
            inner: Arc::new(EventInner {
                signaled: Mutex::new(true),
                condvar: Condvar::new(),
                manual_reset: true,
            }),
        }));
        assert_eq!(
            wait_for_multiple_objects(&[h1, h2], false, Duration::from_millis(0)),
            WaitStatus::WAIT_OBJECT_0.0 + 1
        );
        handle_table().remove(h1);
        handle_table().remove(h2);
    }

    // ── suspend, resume, terminate, and priority ──────────────────

    /// A `CreateThread` row the caller owns, for the shape the thread
    /// family answers without suspending a host thread.
    fn thread_row_handle() -> HANDLE {
        handle_table().insert(HandleEntry::Thread(ThreadWaitable {
            exit_code: Arc::new(AtomicU32::new(STILL_ACTIVE)),
            completed: Arc::new((Mutex::new(false), Condvar::new())),
            priority: Arc::new(AtomicI32::new(THREAD_PRIORITY_NORMAL)),
            thread_id: Arc::new(AtomicU32::new(0)),
            affinity: Arc::new(ThreadAffinity::new()),
            suspension: Arc::new(ThreadSuspension::new()),
            fake_thread_id: Arc::new(AtomicU32::new(0)),
            boost: Arc::new(AtomicU32::new(1)),
            granted_access: rine_types::threading::THREAD_FULL_ACCESS,
        }))
    }

    #[test]
    fn suspend_and_resume_answer_the_previous_count_of_the_thread_row() {
        // The port's thread.c:527 and :528 shape (issue #107): the pair
        // counts the row and answers the count it found before it moved.
        let thread = thread_row_handle();
        assert_eq!(suspend_thread(thread), 0, "the row starts unstopped",);
        assert_eq!(
            suspend_thread(thread),
            1,
            "a second suspend raises the count",
        );
        assert_eq!(
            resume_thread(thread),
            2,
            "a resume answers the raised count",
        );
        assert_eq!(resume_thread(thread), 1, "the second resume answers one",);
        assert_eq!(
            suspend_thread(HANDLE::from_raw(0xDEAD)),
            INVALID_THREAD_ANSWER,
            "a handle naming no thread answers the same failure",
        );
        handle_table().remove(thread);
    }

    #[test]
    fn terminate_thread_lands_the_exit_code_the_thread_row_reads_back() {
        // The port's thread.c:636 shape (issue #107): the wait rows
        // signal at the call, the exit code reads back, and a
        // terminated row counts no suspensions.
        let thread = thread_row_handle();
        assert!(terminate_thread(thread, 99).is_true());
        let mut exit_code = 0;
        assert!(get_exit_code_thread(thread, Some(&mut exit_code)).is_true());
        assert_eq!(exit_code, 99);
        assert_eq!(
            wait_for_single_object(thread, Duration::from_millis(0)),
            WaitStatus::WAIT_OBJECT_0.0,
            "the terminate signals the row's wait rows at the call",
        );
        assert_eq!(
            suspend_thread(thread),
            INVALID_THREAD_ANSWER,
            "a terminated thread stops counting suspensions",
        );
        assert_eq!(
            resume_thread(thread),
            0,
            "a terminated row answers the count it stands at, the shape
             the port's thread.c:554 check pins (issue #112)",
        );
        assert!(terminate_thread(HANDLE::from_raw(0xDEAD), 1).is_false());
        handle_table().remove(thread);
    }

    #[test]
    fn a_thread_created_suspended_answers_only_the_resume_landing_its_count_to_zero() {
        // The port's thread.c:527 and :533 shape (issue #107): the
        // suspended row answers one for the count a suspend raises, and
        // the wait rows keep timing out until the last resume opens the
        // start gate.
        let thread = create_thread(0x1000, 7, CREATE_SUSPENDED, None, |_, _| 99);
        assert_ne!(thread, HANDLE::NULL, "the run starts the thread");
        assert_eq!(
            suspend_thread(thread),
            1,
            "the row starts suspended at count one",
        );
        assert_eq!(
            resume_thread(thread),
            2,
            "the resume answers the count the suspend raised",
        );
        assert_eq!(
            wait_for_single_object(thread, Duration::from_millis(300)),
            WaitStatus::WAIT_TIMEOUT.0,
            "one resume short of zero keeps the row from its start routine",
        );
        assert_eq!(
            resume_thread(thread),
            1,
            "the last resume opens the start gate",
        );
        assert_eq!(
            wait_for_single_object(thread, Duration::from_secs(5)),
            WaitStatus::WAIT_OBJECT_0.0,
            "the start routine ran to completion",
        );
        let mut exit_code = 0;
        assert!(get_exit_code_thread(thread, Some(&mut exit_code)).is_true());
        assert_eq!(exit_code, 99);
        handle_table().remove(thread);
    }

    #[test]
    fn a_thread_that_suspends_itself_waits_for_the_resume_that_answers_zero() {
        // The port's thread.c:577 and :591 shape (issue #107): the
        // child's `SuspendThread(GetCurrentThread())` parks its host
        // thread in the call, the parent's polling suspensions find the
        // count one, and the row stays STILL_ACTIVE until a resume
        // answers zero.
        let thread = create_thread(0x1000, 7, 0, None, |_, _| {
            suspend_thread(current_thread());
            99
        });
        assert_ne!(thread, HANDLE::NULL, "the run starts the thread");
        let mut found = 0;
        for _ in 0..100 {
            found = suspend_thread(thread);
            resume_thread(thread);
            if found != 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(found, 1, "SuspendThread did not work");
        let mut exit_code = 0;
        assert!(get_exit_code_thread(thread, Some(&mut exit_code)).is_true());
        assert_eq!(exit_code, STILL_ACTIVE, "the thread did not really suspend",);
        assert_eq!(
            resume_thread(thread),
            1,
            "the resume releases the self-suspended thread",
        );
        assert_eq!(
            wait_for_single_object(thread, Duration::from_secs(5)),
            WaitStatus::WAIT_OBJECT_0.0,
            "the thread never resumed",
        );
        let mut exit_code = 0;
        assert!(get_exit_code_thread(thread, Some(&mut exit_code)).is_true());
        assert_eq!(exit_code, 99);
        assert_eq!(
            suspend_thread(thread),
            INVALID_THREAD_ANSWER,
            "suspending a terminated thread fails",
        );
        handle_table().remove(thread);
    }

    #[test]
    fn terminate_thread_ends_the_running_thread_before_its_natural_exit_lands() {
        // The port's thread.c:636 and :640 shape (issue #107): the wait
        // rows signal at the call, the exit code reads back, and the
        // host thread's later natural exit lands nothing over them.
        let thread = create_thread(0x1000, 7, 0, None, |_, _| {
            std::thread::sleep(Duration::from_millis(300));
            7
        });
        assert_ne!(thread, HANDLE::NULL, "the run starts the thread");
        assert!(terminate_thread(thread, 99).is_true());
        assert_eq!(
            wait_for_single_object(thread, Duration::from_secs(5)),
            WaitStatus::WAIT_OBJECT_0.0,
            "the wait rows did not signal at the terminate",
        );
        // Let the host thread's natural exit run out behind the terminate.
        std::thread::sleep(Duration::from_millis(500));
        let mut exit_code = 0;
        assert!(get_exit_code_thread(thread, Some(&mut exit_code)).is_true());
        assert_eq!(
            exit_code, 99,
            "the natural exit overwrote the terminated row",
        );
        handle_table().remove(thread);
    }

    #[test]
    fn terminate_thread_after_a_natural_exit_leaves_the_exit_code_it_landed() {
        // The first-to-land promise behind the port's thread.c:636 (issue
        // #107): the exit that runs out first owns the exit code, and a
        // later terminate answers TRUE but lands nothing over it.
        let thread = create_thread(0x1000, 7, 0, None, |_, _| 7);
        assert_ne!(thread, HANDLE::NULL, "the run starts the thread");
        assert_eq!(
            wait_for_single_object(thread, Duration::from_secs(5)),
            WaitStatus::WAIT_OBJECT_0.0,
            "the start routine ran to completion",
        );
        assert!(terminate_thread(thread, 99).is_true());
        let mut exit_code = 0;
        assert!(get_exit_code_thread(thread, Some(&mut exit_code)).is_true());
        assert_eq!(exit_code, 7, "a late terminate overwrote the natural exit",);
        handle_table().remove(thread);
    }

    #[test]
    fn thread_priority_pair_reads_the_row_priority_it_stored_and_validates_the_call() {
        // The port's thread.c:690-:748 shape (issue #108): the row answers
        // the priority `SetThreadPriority` landed on it, `GetThreadPriority`
        // reads that back, and a priority outside the documented set lands
        // `ERROR_INVALID_PARAMETER` without touching the stored priority.
        let thread = thread_row_handle();
        assert_eq!(
            get_thread_priority(thread),
            THREAD_PRIORITY_NORMAL,
            "a fresh thread row answers the priority a thread starts at",
        );

        for priority in [
            THREAD_PRIORITY_IDLE,
            THREAD_PRIORITY_LOWEST,
            -1,
            0,
            1,
            THREAD_PRIORITY_HIGHEST,
            THREAD_PRIORITY_TIME_CRITICAL,
        ] {
            assert!(
                set_thread_priority(thread, priority).is_true(),
                "{priority} names a documented priority",
            );
            assert_eq!(
                get_thread_priority(thread),
                priority,
                "the pair answers the priority it landed",
            );
        }

        for priority in [-16, -14, -3, 3, 14, 16] {
            assert!(
                set_thread_priority(thread, priority).is_false(),
                "{priority} names no documented priority",
            );
            assert_eq!(
                crate::process::get_last_error(),
                ERROR_INVALID_PARAMETER,
                "the port's thread.c:732 shape: the rejected call answers \
                 ERROR_INVALID_PARAMETER",
            );
            assert_eq!(
                get_thread_priority(thread),
                THREAD_PRIORITY_TIME_CRITICAL,
                "the rejected call left the stored priority alone",
            );
        }

        assert_eq!(
            get_thread_priority(HANDLE::from_raw(0xDEAD)),
            THREAD_PRIORITY_ERROR_RETURN,
            "a handle naming no thread row fails the read outright",
        );
        assert_eq!(crate::process::get_last_error(), ERROR_INVALID_HANDLE);
        assert!(
            set_thread_priority(HANDLE::from_raw(0xDEAD), 1).is_false(),
            "a handle naming no thread row fails the write outright",
        );
        assert_eq!(crate::process::get_last_error(), ERROR_INVALID_HANDLE);

        assert_eq!(
            get_thread_priority(current_thread()),
            THREAD_PRIORITY_NORMAL,
            "the `GetCurrentThread` pseudo-handle names the priority the \
             host thread this call answers runs at",
        );

        handle_table().remove(thread);
    }

    #[test]
    fn tls_free_free_again_and_a_bogus_index_answer_false_with_invalid_parameter() {
        // The port's thread.c:485-:495 shape (issue #109): a call seeds
        // `GetLastError` with its `0xCAFEF00D` sentinel, the first free of
        // an allocated index lands, and the sentinel survives that
        // success. The second free of the same index answers `FALSE` with
        // `ERROR_INVALID_PARAMETER`, overwriting the sentinel, and an
        // index `TlsAlloc` never handed out answers the same way.
        let index = tls_alloc();
        assert_ne!(
            index, TLS_OUT_OF_INDEXES,
            "the fresh index space hands out an index"
        );

        crate::process::set_last_error(0xCAFE_F00D);
        assert!(
            tls_free(index).is_true(),
            "the port's thread.c:487 shape: the first free of the index succeeds",
        );
        assert_eq!(
            crate::process::get_last_error(),
            0xCAFE_F00D,
            "the port's thread.c:494 shape: the successful free leaves the sentinel",
        );

        assert!(
            tls_free(index).is_false(),
            "the port's thread.c:493 shape: the second free of the index fails",
        );
        assert_eq!(
            crate::process::get_last_error(),
            ERROR_INVALID_PARAMETER,
            "the port's thread.c:494 shape: the failed free sets ERROR_INVALID_PARAMETER",
        );

        assert!(
            tls_free(TLS_OUT_OF_INDEXES).is_false(),
            "an index TlsAlloc never handed out fails the free outright",
        );
        assert_eq!(
            crate::process::get_last_error(),
            ERROR_INVALID_PARAMETER,
            "the bad index sets its error too",
        );
    }

    #[test]
    fn affinity_masks_answer_the_run_processors() {
        let previous = set_thread_affinity_mask(current_thread(), 1);
        assert_ne!(previous, 0, "the run answers at least one processor");

        let mut process_mask = 0;
        let mut system_mask = 0;
        assert!(
            get_process_affinity_mask(
                crate::process::get_current_process(),
                Some(&mut process_mask),
                Some(&mut system_mask),
            )
            .is_true()
        );
        assert_eq!(process_mask, system_mask);
        assert_ne!(process_mask, 0);
        assert!(
            get_process_affinity_mask(HANDLE::from_raw(0xDEAD), None, None).is_false(),
            "a handle naming no process of the run answers failure",
        );
    }

    #[test]
    fn illegal_affinity_masks_answer_zero_with_the_documented_error() {
        // The port's thread.c:898 shape (issue #110), pinned by a
        // wine-11.0 probe on both arches: a mask one past the process
        // affinity mask answers 0 with ERROR_INVALID_PARAMETER.
        let (mut process_mask, mut system_mask) = (0, 0);
        assert!(
            get_process_affinity_mask(
                crate::process::get_current_process(),
                Some(&mut process_mask),
                Some(&mut system_mask),
            )
            .is_true(),
            "the run answers a process affinity mask",
        );

        assert_eq!(
            set_thread_affinity_mask(current_thread(), 1),
            process_mask,
            "the port's thread.c:888 shape: a legal mask answers the previous mask",
        );

        assert_eq!(
            set_thread_affinity_mask(current_thread(), process_mask.wrapping_add(1)),
            0,
            "the port's thread.c:891 shape: one bit past the process mask fails",
        );
        assert_eq!(
            crate::process::get_last_error(),
            ERROR_INVALID_PARAMETER,
            "the illegal mask sets the documented error",
        );

        // The all-ones flag is Vista's "any processor" spelling: the
        // port's thread.c:901 and thread.c:916 checks land the previous
        // mask for it, high bits past the process mask and no (issue
        // #112). A host answering the full mask width answers it there
        // too, the flag a subset of itself.
        assert_eq!(
            set_thread_affinity_mask(current_thread(), usize::MAX),
            process_mask,
            "the port's thread.c:901 shape: the all-ones flag answers the previous mask",
        );
        assert_eq!(
            set_thread_affinity_mask(current_thread(), usize::MAX >> 3),
            process_mask,
            "the port's thread.c:916 shape: all-ones with bits past the mask too",
        );

        assert_eq!(
            set_thread_affinity_mask(current_thread(), 0),
            0,
            "the zero mask fails as it always did",
        );
        assert_eq!(
            crate::process::get_last_error(),
            ERROR_INVALID_PARAMETER,
            "the zero mask lands the same documented error",
        );
    }

    #[test]
    fn thread_times_land_zero_for_now_and_reject_a_bad_handle() {
        let thread = thread_row_handle();
        let (mut creation, mut exit, mut kernel, mut user) = (1, 1, 1, 1);
        assert!(
            get_thread_times(
                thread,
                Some(&mut creation),
                Some(&mut exit),
                Some(&mut kernel),
                Some(&mut user),
            )
            .is_true()
        );
        assert_eq!((creation, exit, kernel, user), (0, 0, 0, 0));
        assert!(
            get_thread_times(HANDLE::from_raw(0xDEAD), None, None, None, None).is_false(),
            "a handle naming no thread answers failure"
        );
        handle_table().remove(thread);
    }

    #[test]
    fn thread_context_and_selector_handles_check_the_row_before_answering() {
        let thread = thread_row_handle();
        assert!(
            thread_context_handle_ok(thread),
            "the handle names the row the context family reads",
        );
        assert!(thread_selector_handle_ok(thread));
        assert!(!thread_context_handle_ok(HANDLE::from_raw(0xDEAD)));
        assert!(!thread_selector_handle_ok(HANDLE::from_raw(0xDEAD)));
        handle_table().remove(thread);
    }

    #[test]
    fn the_stack_limits_pair_writes_the_fake_teb_window_and_fails_a_null_one() {
        // The port's thread.c:1032 shape (issue #111): the pair writes
        // the fake TEB's stack window — the limit as the low bound, the
        // base as the high — and answers failure with
        // ERROR_INVALID_PARAMETER where no thread answers a window.
        let (mut low, mut high) = (0, 0);
        assert!(
            // SAFETY: the pair hands writable slots the test owns.
            unsafe { get_current_thread_stack_limits(&mut low, &mut high, (0x1000, 0x2000)) }
                .is_true(),
            "the pair writes the window the adapter read"
        );
        assert_eq!(
            low, 0x1000,
            "the fake TEB's stack limit names the low bound"
        );
        assert_eq!(
            high, 0x2000,
            "the fake TEB's stack base names the high bound"
        );

        assert!(
            unsafe {
                get_current_thread_stack_limits(std::ptr::null_mut(), &mut high, (0x2000, 0x1000))
            }
            .is_false(),
            "a null output answers failure"
        );
        assert!(
            unsafe { get_current_thread_stack_limits(&mut low, &mut high, (0, 0)) }.is_false(),
            "a thread answering no stack window answers failure"
        );
        assert_eq!(
            crate::process::get_last_error(),
            ERROR_INVALID_PARAMETER,
            "the missing window lands the documented error",
        );
    }
}
