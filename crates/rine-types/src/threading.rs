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
}

/// The processor-affinity record one thread row keeps: the process
/// mask, which `GetProcessAffinityMask` answers as its own and
/// `SetThreadAffinityMask` gates a thread mask against, and the thread
/// mask the row last answered. Every mask rides inside
/// `PROCESS_AFFINITY_MASK`, the process affinity of the run: Windows
/// answers a thread mask naming no processor inside the process mask
/// `ERROR_INVALID_PARAMETER`, and wine-11.0 fails even the all-ones
/// "all processors" flag that way (issue #110). The ntdll
/// thread-information rows re-check that gate at 32 bits, where a
/// larger mask hides the bits that make it illegal (issue #111).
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
}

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
