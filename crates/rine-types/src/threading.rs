//! Thread-level state shared by rine DLL implementations.
//!
//! Provides TLS slot management and waitable-object types used by
//! kernel32 threading, synchronization, and the `Wait*` family.

use std::fmt;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use threading_runtime::{
    EventWaitRef, MutexStateLike, MutexWaitRef, ProcessWaitRef, SemaphoreWaitRef, ThreadWaitRef,
    WaitRef, WaitableLike,
};

// ── Windows constants ────────────────────────────────────────────

/// Infinite timeout value for wait functions (milliseconds).
pub const INFINITE: u32 = 0xFFFF_FFFF;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct WaitStatus(pub u32);

impl WaitStatus {
    /// The specified object is a mutex object that was not released by the
    /// thread that owned the mutex object before the owning thread terminated.
    /// Ownership of the mutex object is granted to the calling thread and the
    /// mutex state is set to nonsignaled.
    pub const WAIT_ABANDONED: Self = Self(0x0000_0080);
    /// Wait succeeded, and the object is signaled.
    pub const WAIT_OBJECT_0: Self = Self(0x0000_0000);
    /// The time-out interval elapsed, and the object's state is nonsignaled.
    pub const WAIT_TIMEOUT: Self = Self(0x0000_0102);
    /// The function has failed. To get extended error information, call
    /// `GetLastError()`.
    pub const WAIT_FAILED: Self = Self(0xFFFF_FFFF);
}

pub const STILL_ACTIVE: u32 = 259;
pub const TLS_OUT_OF_INDEXES: u32 = 0xFFFF_FFFF;
/// The answer `FlsAlloc` and `FlsFree` hand out when the FLS index space
/// is spent — the same value as `TLS_OUT_OF_INDEXES`, spelled for the
/// fiber half of the port (issue #112).
pub const FLS_OUT_OF_INDEXES: u32 = TLS_OUT_OF_INDEXES;

/// The highest processor number `SetThreadIdealProcessor` names, the
/// processor count a group holds in its affinity mask (`winnt.h`).
pub const MAXIMUM_PROCESSORS: u32 = 32;

// ── Thread access rights the rows gate (`winnt.h`) ──────────────

/// The right that lets a handle end the thread.
pub const THREAD_TERMINATE: u32 = 0x0001;
/// The right that lets a handle suspend and resume the thread.
pub const THREAD_SUSPEND_RESUME: u32 = 0x0002;
/// The right that lets a handle read the thread's information — its
/// exit code, times, priority, and priority-boost state.
pub const THREAD_QUERY_INFORMATION: u32 = 0x0040;
/// The right that lets a handle change the thread's information — its
/// priority and priority-boost state. The pair shares the same bit as
/// the read right, which is why the restricted probes reject both.
pub const THREAD_SET_INFORMATION: u32 = 0x0020;
/// The mask every `CreateThread` row grants: rine names no thread the
/// port could open with a partial mask, and an `OpenThread` row lands
/// its requested mask instead (issue #112).
pub const THREAD_FULL_ACCESS: u32 = 0xFFFF_FFFF;

// ── Thread error mode bits (`winnt.h`) ───────────────────────────

/// The `SetThreadErrorMode`/`GetThreadErrorMode` bit that names the
/// fail-critical-errors mode.
pub const SEM_FAILCRITICALERRORS: u32 = 0x0001;
/// The bit that names the no-gp-fault-error-box mode.
pub const SEM_NOGPFAULTERRORBOX: u32 = 0x0002;
/// The bit that names the no-open-file-error-box mode.
pub const SEM_NOOPENFILEERRORBOX: u32 = 0x8000;
/// Every bit `SetThreadErrorMode` accepts.
pub const SEM_VALID_BITS: u32 =
    SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX;

// ── `RegisterWaitForSingleObject` flags (`winbase.h`) ───────────

/// The flag that asks for the callback to run once, the shape every
/// vendored port registration lands (issue #112).
pub const WT_EXECUTEONLYONCE: u32 = 0x0000_0001;
/// The flag that asks for the callback to run on a wait thread. rine
/// runs every callback on a registration's own worker, and the flag
/// only rides the port's expectations (issue #112).
pub const WT_EXECUTEINWAITTHREAD: u32 = 0x0000_0008;

// ── Thread state the pair answers per thread ────────────────────

thread_local! {
    // The error mode the `SetThreadErrorMode`/`GetThreadErrorMode` pair
    // lands per thread, and `RtlGetThreadErrorMode` reads back as the
    // RTL spelling (issue #112).
    static THREAD_ERROR_MODE: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Read the calling thread's error mode, as `GetThreadErrorMode` does.
pub fn get_thread_error_mode() -> u32 {
    THREAD_ERROR_MODE.with(|cell| cell.get())
}

/// Land the calling thread's error mode, as `SetThreadErrorMode` does;
/// the caller has already gated the bits.
pub fn set_thread_error_mode(mode: u32) {
    THREAD_ERROR_MODE.with(|cell| cell.set(mode));
}

/// The host-environment key naming the calling thread's error mode,
/// keyed by the host thread id. Each provider links its own copy of the
/// engine's thread state, so the kernel32 `SetThreadErrorMode` and the
/// ntdll `RtlGetThreadErrorMode` meet through the host environment
/// beside the host thread id (issue #112).
fn thread_error_mode_env_key(host_tid: u32) -> String {
    format!("RINE_THREAD_ERROR_MODE_{host_tid}")
}

/// Land the thread's error mode on the host environment beside the key.
///
/// # Safety
/// The libc call writes only host environment memory; the key and value
/// name live bytes.
pub fn set_error_mode_env(host_tid: u32, mode: u32) {
    let Ok(key) = std::ffi::CString::new(thread_error_mode_env_key(host_tid)) else {
        return;
    };
    let Ok(value) = std::ffi::CString::new(mode.to_string()) else {
        return;
    };
    unsafe {
        libc::setenv(key.as_ptr(), value.as_ptr(), 1);
    }
}

/// Read the thread's error mode from the host environment beside the
/// key; `None` when no provider landed a mode for this thread.
///
/// # Safety
/// The libc call reads only host environment memory behind a live key;
/// the returned pointer is read before any other thread can touch the
/// environment.
pub fn error_mode_env(host_tid: u32) -> Option<u32> {
    let key = std::ffi::CString::new(thread_error_mode_env_key(host_tid)).ok()?;
    let raw = unsafe { libc::getenv(key.as_ptr()) };
    if raw.is_null() {
        return None;
    }
    let text = unsafe { std::ffi::CStr::from_ptr(raw) }.to_str().ok()?;
    text.parse().ok()
}

/// The processor-group affinity record `GetThreadGroupAffinity` and
/// `SetThreadGroupAffinity` read and write: the mask inside the group,
/// the group number, and the reserved tail (`winbase.h`).
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub struct GroupAffinity {
    /// The mask of processors inside the group, the `DWORD_PTR` width
    /// the Win32 contract answers with.
    pub mask: usize,
    /// The processor group the mask names.
    pub group: u16,
    /// The three reserved words after the group.
    pub reserved: [u16; 3],
}

/// The wait registration `RegisterWaitForSingleObject` names its answer
/// handle, and `UnregisterWait` cancels: the callback and context the
/// registration worker calls, and the flags `UnregisterWait` reads to
/// answer `ERROR_IO_PENDING` while the callback runs (issue #112).
#[derive(Debug)]
pub struct WaitRow {
    /// The callback entry the registration worker calls with the
    /// context and the timer-or-fired answer.
    pub callback: usize,
    /// The context handed to that entry.
    pub context: usize,
    /// The event handle the registration waits on, so the row answers
    /// the port's own waits nothing else reads.
    pub event: crate::handles::HANDLE,
    /// Whether the callback is running right now — the state
    /// `UnregisterWait` answers `ERROR_IO_PENDING` from.
    pub running: std::sync::atomic::AtomicBool,
    /// Set by `UnregisterWait`, read by the registration worker between
    /// its wait slices.
    pub cancel: std::sync::atomic::AtomicBool,
    /// The registration's worker, handed to `UnregisterWait` to join
    /// once the callback stands done.
    pub worker: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
    /// The registration's place in the run's registration order: the
    /// wait-thread pair the port registers lands its callbacks newest
    /// first, the shape wine answers (issue #112).
    pub epoch: usize,
    /// Set once the worker's callback stands done, which older waiting
    /// registrations read before their own callbacks run.
    pub done: std::sync::atomic::AtomicBool,
}

/// The work item `CreateThreadpoolWork` names its handle, and
/// `SubmitThreadpoolWork` runs (issue #112).
#[derive(Debug)]
pub struct ThreadpoolWorkRow {
    /// The callback entry every `SubmitThreadpoolWork` call runs.
    pub callback: usize,
    /// The context handed to that entry.
    pub context: usize,
    /// The workers the submits spawned and
    /// `WaitForThreadpoolWorkCallbacks` joins.
    pub workers: std::sync::Mutex<Vec<std::thread::JoinHandle<u32>>>,
}

// ── Waitable object types ───────────────────────────────────────

/// Shared state backing a thread handle.
#[derive(Clone)]
pub struct ThreadWaitable {
    /// Exit code.  [`STILL_ACTIVE`] while the thread is running.
    pub exit_code: Arc<AtomicU32>,
    /// (`done` flag, condvar) — signalled when the thread exits.
    pub completed: Arc<(Mutex<bool>, Condvar)>,
    /// The priority the `SetThreadPriority`/`GetThreadPriority` pair
    /// lands on the row and answers from, `THREAD_PRIORITY_NORMAL` (0)
    /// where the pair has landed none yet (issue #108).
    pub priority: Arc<AtomicI32>,
    /// The host OS thread id this row's guest thread runs as. The row
    /// answers 0 until the spawned host thread stamps it, which it does
    /// before running the guest start routine (issue #111). The
    /// `NtQueryInformationThread` row matches handles against
    /// `GetCurrentThreadId` answers with it, which answers a host thread
    /// id for a host thread no `CreateThread` row started (issue #105).
    pub thread_id: Arc<AtomicU32>,
    /// The row's processor-affinity record, answered by
    /// `GetProcessAffinityMask`, gated by `SetThreadAffinityMask`, and
    /// gated again by the ntdll thread-information rows (issue #111).
    pub affinity: Arc<ThreadAffinity>,
    /// The row's suspend-count state, counted by the
    /// `SuspendThread`/`ResumeThread` pair (issue #107).
    pub suspension: Arc<ThreadSuspension>,
    /// The fake thread id `CreateThread` handed out for the row, which
    /// `OpenThread` matches its `threadId` argument against (issue #112).
    /// Stays 0 for a row `OpenThread` cloned, and for the row rine
    /// stands in for the run's main thread.
    pub fake_thread_id: Arc<AtomicU32>,
    /// The boost state the `SetThreadPriorityBoost`/
    /// `GetThreadPriorityBoost` pair lands on the row: 1 while boost
    /// stands enabled, the answer the pair reads as `disabled=0`
    /// (issue #112).
    pub boost: Arc<AtomicU32>,
    /// The access mask the row's handle grants. A `CreateThread` row
    /// answers [`THREAD_FULL_ACCESS`], and an `OpenThread` row lands the
    /// mask the call named, which is what the thread calls gate against
    /// (issue #112).
    pub granted_access: u32,
}

impl ThreadWaitable {
    /// True when the row's granted access mask names `bits`, the way the
    /// thread calls check before answering `ERROR_ACCESS_DENIED` for a
    /// mask the handle never granted (issue #112).
    pub fn grants(&self, bits: u32) -> bool {
        self.granted_access & bits != 0
    }

    /// The row `OpenThread` lands for a handle of its own: the same
    /// thread state behind the row the `threadId` matched, with the
    /// requested access mask in place of the granted one (issue #112).
    pub fn with_access(&self, granted_access: u32) -> Self {
        Self {
            exit_code: Arc::clone(&self.exit_code),
            completed: Arc::clone(&self.completed),
            priority: Arc::clone(&self.priority),
            thread_id: Arc::clone(&self.thread_id),
            affinity: Arc::clone(&self.affinity),
            suspension: Arc::clone(&self.suspension),
            fake_thread_id: Arc::clone(&self.fake_thread_id),
            boost: Arc::clone(&self.boost),
            granted_access,
        }
    }
}

/// The processor-affinity record one thread row keeps: the process
/// mask, which `GetProcessAffinityMask` answers as its own and
/// `SetThreadAffinityMask` gates a thread mask against, and the thread
/// mask the row last answered. Every mask rides inside
/// `PROCESS_AFFINITY_MASK`, the process affinity of the run: Windows
/// answers a thread mask naming no processor inside the process mask
/// `ERROR_INVALID_PARAMETER`. The all-ones "all processors" flag and
/// every mask covering the whole process mask answer the previous mask
/// instead, the Vista behaviour the Wine thread port pins (issue
/// #112). The ntdll thread-information rows re-check that gate at 32
/// bits, where a larger mask hides the bits that make it illegal (issue
/// #111).
#[derive(Debug)]
pub struct ThreadAffinity {
    process_mask: AtomicU32,
    thread_mask: AtomicU32,
}

impl Default for ThreadAffinity {
    /// The fresh record every row starts at: the run's whole process
    /// mask, and every thread mask inside it — the same answer
    /// [`ThreadAffinity::new`] gives (issue #111).
    fn default() -> Self {
        Self::new()
    }
}

/// The process affinity mask of the run: every logical processor a
/// single-process job spans.
const PROCESS_AFFINITY_MASK: u32 = u32::MAX;

impl ThreadAffinity {
    /// A fresh record: `GetProcessAffinityMask` answers the run's whole
    /// process mask, and every thread mask inside it.
    pub fn new() -> Self {
        Self {
            process_mask: AtomicU32::new(PROCESS_AFFINITY_MASK),
            thread_mask: AtomicU32::new(PROCESS_AFFINITY_MASK),
        }
    }

    /// A record whose process mask is the run's: every thread mask the
    /// gate passes rides inside it.
    pub fn with_process_mask(process_mask: u32) -> Self {
        Self {
            process_mask: AtomicU32::new(process_mask),
            thread_mask: AtomicU32::new(process_mask),
        }
    }

    /// The mask `GetProcessAffinityMask` answers for the process.
    pub fn process_mask(&self) -> u32 {
        self.process_mask.load(Ordering::Acquire)
    }

    /// The mask `SetThreadAffinityMask` last answered for the row.
    pub fn thread_mask(&self) -> u32 {
        self.thread_mask.load(Ordering::Acquire)
    }

    /// True when `mask` names at least one processor, all of them
    /// inside the process mask: the gate `SetThreadAffinityMask` and the
    /// ntdll thread-information rows check before landing a mask. A
    /// zero mask names none, and where the process mask answers all-ones
    /// — the run's answer today, wine's answer (issue #110) — the gate
    /// passes every other mask.
    pub fn within_process_mask(&self, mask: u32) -> bool {
        mask != 0 && mask & !self.process_mask.load(Ordering::Acquire) == 0
    }

    /// Land a thread mask the gate already passed, answering the mask
    /// the row held before.
    pub fn land_thread_mask(&self, mask: u32) -> u32 {
        self.thread_mask.swap(mask, Ordering::AcqRel)
    }
}

impl fmt::Debug for ThreadWaitable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ThreadWaitable")
            .field("exit_code", &self.exit_code.load(Ordering::Relaxed))
            .finish()
    }
}

/// The suspend-count state one thread row keeps for its thread.
///
/// Windows parks every suspended thread, stopped where it was, until a
/// `ResumeThread` drops its suspend count to zero. rine parks a guest
/// thread in the thread seams — the body gate `CreateThread(CREATE_
/// SUSPENDED)` holds, and `SuspendThread` for the caller's own thread —
/// and answers the pair from the row's count without stopping the rest
/// of the guest code a host thread is running (issue #107). A terminated
/// thread stops being counted, which is where `SuspendThread` answers
/// `(DWORD)-1`.
#[derive(Debug)]
pub struct ThreadSuspension {
    state: Mutex<SuspensionState>,
    wake: Condvar,
}

/// The context `SetThreadContext` lands for a parked row, which the row's
/// next thread seam turns into a call of the named guest entry (issue #112).
///
/// Windows stops the suspended thread and starts it again at the caller's
/// `EIP` with the caller's `ESP`; rine names the entry from the row's own
/// scratch, where the caller wrote the frame the entry reads.
#[derive(Clone, Copy, Debug)]
pub struct ThreadContextRedirect {
    /// The guest entry the thread starts running at.
    pub eip: u32,
    /// The stack frame the entry reads its arguments from.
    pub esp: usize,
}

/// The row's mutable suspension bookkeeping.
#[derive(Debug)]
struct SuspensionState {
    /// The body gate: false while the thread body still waits before its
    /// start routine, as `CreateThread(CREATE_SUSPENDED)` leaves it.
    gate_open: bool,
    /// The suspend count the pair answers: the previous count, as
    /// `SuspendThread` raises it and `ResumeThread` lowers it.
    count: u32,
    /// Set once the thread terminated: ended by `TerminateThread` or by
    /// running its start routine out.
    terminated: bool,
    /// The redirect `SetThreadContext` parked for the row, if any.
    redirect: Option<ThreadContextRedirect>,
    /// The frame the row's `GetThreadContext` answers `ESP` from: the
    /// suspended thread's caller writes the redirect frame at the top of
    /// the region, with `ESP` itself one slot in from the top, and the
    /// entry the seam calls builds its own frame under that — so the
    /// region carries the room a routine's locals answer, and the seam's
    /// call never lands past the allocation.
    scratch: Box<[u32; CONTEXT_SCRATCH_SLOTS]>,
}

/// The slots wide the scratch region that answers a parked row's `ESP`
/// stands: wide enough for the redirect frame the caller writes and the
/// frame the called entry builds under it, and room for the seam's call
/// to grow down into.
const CONTEXT_SCRATCH_SLOTS: usize = 4 * 1024;

impl Default for ThreadSuspension {
    fn default() -> Self {
        Self::new()
    }
}

impl ThreadSuspension {
    /// A fresh state, with the gate open for a thread that starts now.
    pub fn new() -> Self {
        Self {
            state: Mutex::new(SuspensionState {
                gate_open: true,
                count: 0,
                terminated: false,
                redirect: None,
                scratch: Box::new([0; CONTEXT_SCRATCH_SLOTS]),
            }),
            wake: Condvar::new(),
        }
    }

    /// Close the gate for a thread `CreateThread` built with
    /// `CREATE_SUSPENDED`; the body waits in [`Self::wait_to_start`]
    /// until a resume drops the count to zero.
    pub fn start_suspended(&self) {
        let mut state = self.state.lock().unwrap();
        state.gate_open = false;
        state.count = state.count.saturating_add(1);
    }

    /// Raise the suspend count, answering the previous count as
    /// `SuspendThread` does; `None` names a terminated thread.
    pub fn suspend(&self) -> Option<u32> {
        let mut state = self.state.lock().unwrap();
        if state.terminated {
            return None;
        }
        let previous = state.count;
        state.count = state.count.saturating_add(1);
        Some(previous)
    }

    /// Lower the suspend count, answering the previous count as
    /// `ResumeThread` does; `None` names a terminated thread. Reaching
    /// zero opens the body gate and releases every parked thread.
    pub fn resume(&self) -> Option<u32> {
        let mut state = self.state.lock().unwrap();
        if state.terminated {
            return None;
        }
        let previous = state.count;
        state.count = state.count.saturating_sub(1);
        if state.count == 0 {
            state.gate_open = true;
        }
        self.wake.notify_all();
        Some(previous)
    }

    /// The thread body waits out the body gate, answering false when the
    /// row terminated before the start routine ever ran. The park holds
    /// no lock over the state: `Condvar::wait` releases it, so a
    /// parent's `SuspendThread`/`ResumeThread` on the row reaches the
    /// gate and releases the park.
    pub fn wait_to_start(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        while !state.gate_open && !state.terminated {
            state = self.wake.wait(state).unwrap();
        }
        !state.terminated
    }

    /// Wait until the row's suspend count answers zero — the shape
    /// `ResumeThread` lands, or the row terminates. The park releases
    /// the state lock to [`Self::suspend`] and [`Self::resume`], as for
    /// [`Self::wait_to_start`].
    pub fn wait_until_running(&self) {
        let mut state = self.state.lock().unwrap();
        while !state.terminated && state.count > 0 {
            state = self.wake.wait(state).unwrap();
        }
    }

    /// True while the row's suspend count stands above zero: Windows reads
    /// and writes the `CONTEXT` of a suspended thread only, so the context
    /// family answers from the parked state (issue #112).
    pub fn suspended(&self) -> bool {
        let state = self.state.lock().unwrap();
        !state.terminated && state.count > 0
    }

    /// True once the row ended, which is where the context family answers
    /// `ERROR_GEN_FAILURE` for the thread `GetThreadContext` and
    /// `SetThreadContext` no longer reach.
    pub fn terminated(&self) -> bool {
        self.state.lock().unwrap().terminated
    }

    /// The frame slot the row's `GetThreadContext` answers `ESP` from: the
    /// top of the scratch, where the caller's `stack[-1]` and `stack[-2]`
    /// writes land the redirect frame (issue #112).
    ///
    /// The answer stands a fixed distance from the 16-byte boundary: the
    /// caller moves `ESP` down two slots and the entry starts there, and
    /// from that frame the entry's own calls lean on the 16-byte stack
    /// alignment the seam's Rust frames spill their SSE slots into — an
    /// entry landing elsewhere faults on its first aligned spill.
    pub fn context_scratch_esp(&self) -> usize {
        let state = self.state.lock().unwrap();
        // The caller enters at ESP two slots down, so ESP - 8 stands at
        // the 12-mod-16 offset a call leaves its callee at.
        const ESP_MOD_16: usize = 4;
        let base = state.scratch.as_ptr() as usize;
        let abs_top = base + (state.scratch.len() - 1) * std::mem::size_of::<u32>();
        abs_top - (abs_top - ESP_MOD_16) % 16
    }

    /// Park the calling guest thread while the row's suspend count stands,
    /// answering the redirect a `SetThreadContext` parked once a resume
    /// opened the seam, if one stands; None opens the seam without parking
    /// (issue #112).
    pub fn park_for_suspension(&self) -> Option<ThreadContextRedirect> {
        let mut state = self.state.lock().unwrap();
        if state.terminated || state.count == 0 {
            return None;
        }
        while !state.terminated && state.count > 0 {
            state = self.wake.wait(state).unwrap();
        }
        // The resume that opens the seam hands back the redirect; the
        // termination that ends the wait leaves it to rot: no seam calls
        // an entry for a thread that no longer runs.
        if state.terminated {
            return None;
        }
        state.redirect.take()
    }

    /// Steal a redirect the row holds without parking: a
    /// `SetThreadContext` that landed beside a `ResumeThread` before the
    /// row reached a seam leaves it pending, and the row's next thread
    /// seam answers it there instead of at the suspension (issue #112).
    pub fn take_redirect(&self) -> Option<ThreadContextRedirect> {
        let mut state = self.state.lock().unwrap();
        state.redirect.take()
    }

    /// Land the redirect `SetThreadContext` writes for the parked row,
    /// answering false when the row stands no suspended to land it on.
    pub fn set_context_redirect(&self, redirect: ThreadContextRedirect) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.terminated || state.count == 0 {
            return false;
        }
        state.redirect = Some(redirect);
        true
    }

    /// The entry `GetThreadContext` answers `EIP` from, beside the scratch
    /// slot `context_scratch_esp` names: the caller stores it beside the
    /// frame it builds, and rine never jumps to it (issue #112).
    pub fn context_scratch_eip(&self) -> u32 {
        let state = self.state.lock().unwrap();
        state.scratch.as_ptr() as u32
    }

    /// Land the row's termination, answering false when someone landed
    /// it first; the second answer names the thread whose exit code and
    /// wait rows already stand.
    pub fn terminate(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.terminated {
            return false;
        }
        state.terminated = true;
        self.wake.notify_all();
        true
    }
}

/// Shared state backing a process handle.
#[derive(Clone)]
pub struct ProcessWaitable {
    /// Exit code.  [`STILL_ACTIVE`] while the process is running.
    pub exit_code: Arc<AtomicU32>,
    /// (`done` flag, condvar) — signalled when the process exits.
    pub completed: Arc<(Mutex<bool>, Condvar)>,
    /// Linux PID of the child process.
    pub pid: u32,
}

impl fmt::Debug for ProcessWaitable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProcessWaitable")
            .field("pid", &self.pid)
            .field("exit_code", &self.exit_code.load(Ordering::Relaxed))
            .finish()
    }
}

/// Shared state backing an event handle.
#[derive(Clone)]
pub struct EventWaitable {
    pub inner: Arc<EventInner>,
}

impl fmt::Debug for EventWaitable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventWaitable")
            .field("manual_reset", &self.inner.manual_reset)
            .finish()
    }
}

/// Interior of an event object.
pub struct EventInner {
    pub signaled: Mutex<bool>,
    pub condvar: Condvar,
    pub manual_reset: bool,
}

/// Shared state backing a mutex handle (`CreateMutex`).
#[derive(Clone)]
pub struct MutexWaitable {
    pub inner: Arc<MutexInner>,
}

impl fmt::Debug for MutexWaitable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MutexWaitable").finish_non_exhaustive()
    }
}

/// Interior of a Windows mutex object.
pub struct MutexInner {
    /// `None` = unlocked, `Some(tid)` = locked by that thread.
    pub state: Mutex<MutexState>,
    pub condvar: Condvar,
}

/// Run-time state of a Windows mutex.
pub struct MutexState {
    pub owner: Option<thread::ThreadId>,
    pub count: u32,
}

/// Shared state backing a semaphore handle (`CreateSemaphore`).
#[derive(Clone)]
pub struct SemaphoreWaitable {
    pub inner: Arc<SemaphoreInner>,
}

impl fmt::Debug for SemaphoreWaitable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SemaphoreWaitable")
            .field("max_count", &self.inner.max_count)
            .finish_non_exhaustive()
    }
}

/// Interior of a Windows semaphore object.
pub struct SemaphoreInner {
    pub count: Mutex<i32>,
    pub max_count: i32,
    pub condvar: Condvar,
}

/// A waitable object extracted from the handle table (Arc-cloned so the
/// table lock is not held during the wait).
#[derive(Clone)]
pub enum Waitable {
    Thread(ThreadWaitable),
    Event(EventWaitable),
    Process(ProcessWaitable),
    Mutex(MutexWaitable),
    Semaphore(SemaphoreWaitable),
}

impl MutexStateLike for MutexState {
    fn owner(&self) -> Option<thread::ThreadId> {
        self.owner
    }

    fn set_owner(&mut self, owner: Option<thread::ThreadId>) {
        self.owner = owner;
    }

    fn count(&self) -> u32 {
        self.count
    }

    fn set_count(&mut self, count: u32) {
        self.count = count;
    }
}

impl WaitableLike for Waitable {
    type MutexState = MutexState;

    fn as_wait_ref(&self) -> WaitRef<'_, Self::MutexState> {
        match self {
            Waitable::Thread(thread) => WaitRef::Thread(ThreadWaitRef {
                completed: &thread.completed,
            }),
            Waitable::Process(process) => WaitRef::Process(ProcessWaitRef {
                completed: &process.completed,
            }),
            Waitable::Event(event) => WaitRef::Event(EventWaitRef {
                signaled: &event.inner.signaled,
                condvar: &event.inner.condvar,
                manual_reset: event.inner.manual_reset,
            }),
            Waitable::Mutex(mutex) => WaitRef::Mutex(MutexWaitRef {
                state: &mutex.inner.state,
                condvar: &mutex.inner.condvar,
            }),
            Waitable::Semaphore(semaphore) => WaitRef::Semaphore(SemaphoreWaitRef {
                count: &semaphore.inner.count,
                condvar: &semaphore.inner.condvar,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── Constants ────────────────────────────────────────────────

    #[test]
    fn windows_constants_are_correct() {
        assert_eq!(INFINITE, 0xFFFF_FFFF);

        assert_eq!(WaitStatus::WAIT_OBJECT_0.0, 0);
        assert_eq!(WaitStatus::WAIT_TIMEOUT.0, 0x102);
        assert_eq!(WaitStatus::WAIT_FAILED.0, 0xFFFF_FFFF);

        assert_eq!(STILL_ACTIVE, 259);
        assert_eq!(TLS_OUT_OF_INDEXES, 0xFFFF_FFFF);
    }
}
