//! Global handle table — maps `HANDLE` → `HandleEntry`.
//!
//! The handle table maps Windows `HANDLE` values to Linux resources
//! (file descriptors, find-data iterators, etc.).  Handles are allocated
//! from a monotonically increasing counter so they never collide with
//! `NULL` (0) or `INVALID_HANDLE_VALUE` (−1).
//!
//! The three standard I/O handles (stdin/stdout/stderr) are pre-registered
//! in the table by [`HandleTable::init`].

use std::collections::HashMap;
use std::sync::Mutex;

use crate::registry::RegistryKeyState;
use crate::threading::{
    EventWaitable, MutexWaitable, ProcessWaitable, SemaphoreWaitable, ThreadAffinity,
    ThreadSuspension, ThreadWaitable, WaitRow, Waitable,
};
use crate::windows::{Accel, HWND};
use std::sync::Arc;

use super::core::HANDLE;

// ---------------------------------------------------------------------------
// Heap state (for HeapCreate handles)
// ---------------------------------------------------------------------------

/// State tracked for a heap created via `HeapCreate`.
#[derive(Debug)]
pub struct HeapState {
    pub allocations: Mutex<HashMap<usize, (usize, usize)>>,
    pub flags: u32,
}

// ---------------------------------------------------------------------------
// Handle table — resource tracking
// ---------------------------------------------------------------------------

/// What a handle points to.
#[derive(Debug)]
pub enum HandleEntry {
    /// A Linux file descriptor (from `open`, `socket`, …).
    File(i32),
    /// A `FindFirstFile` directory search iterator.
    FindData(FindDataState),
    /// A thread created by `CreateThread`.
    Thread(ThreadWaitable),
    /// A `RegisterWaitForSingleObject` registration, answerable by
    /// `UnregisterWait` (issue #112).
    ThreadWait(std::sync::Arc<WaitRow>),
    /// An event object created by `CreateEvent`.
    Event(EventWaitable),
    /// A child process created by `CreateProcess`.
    Process(ProcessWaitable),
    /// A mutex object created by `CreateMutex`.
    Mutex(MutexWaitable),
    /// A semaphore object created by `CreateSemaphore`.
    Semaphore(SemaphoreWaitable),
    /// A heap object created by `HeapCreate`.
    Heap(HeapState),
    /// A registry key opened by `RegOpenKeyEx` / `RegCreateKeyEx`.
    RegistryKey(RegistryKeyState),
    /// A window created by `CreateWindow`.
    Window(HWND),
    /// An accelerator table loaded by `LoadAccelerators`.
    AcceleratorTable(Vec<Accel>),
}

/// State kept for an active `FindFirstFile`/`FindNextFile` session.
#[derive(Debug)]
pub struct FindDataState {
    pub entries: Vec<FindEntry>,
    pub cursor: usize,
}

/// A single directory entry returned by `FindFirstFile`/`FindNextFile`.
#[derive(Debug, Clone)]
pub struct FindEntry {
    pub file_name: String,
    pub file_size: u64,
    pub attributes: u32,
}

/// Global handle table — maps `Handle` → `HandleEntry`.
#[derive(Debug)]
pub struct HandleTable {
    inner: Mutex<HandleTableInner>,
}

#[derive(Debug)]
struct HandleTableInner {
    map: HashMap<isize, HandleEntry>,
    next_id: isize,
}

impl Default for HandleTable {
    fn default() -> Self {
        Self::new()
    }
}

impl HandleTable {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(HandleTableInner {
                map: HashMap::new(),
                next_id: 0x1000,
            }),
        }
    }

    pub fn init(&self) {
        let mut inner = self.inner.lock().unwrap();
        for fd in 0..3 {
            let id = inner.next_id;
            inner.next_id += 1;
            inner.map.insert(id, HandleEntry::File(fd));
        }
    }

    pub fn insert(&self, entry: HandleEntry) -> HANDLE {
        let mut inner = self.inner.lock().unwrap();
        let id = inner.next_id;
        inner.next_id += 1;
        inner.map.insert(id, entry);
        HANDLE::from_raw(id)
    }

    pub fn remove(&self, h: HANDLE) -> Option<HandleEntry> {
        let mut inner = self.inner.lock().unwrap();
        inner.map.remove(&h.as_raw())
    }

    pub fn get_fd(&self, h: HANDLE) -> Option<i32> {
        let inner = self.inner.lock().unwrap();
        match inner.map.get(&h.as_raw()) {
            Some(HandleEntry::File(fd)) => Some(*fd),
            _ => None,
        }
    }

    pub fn with_find_data<F, R>(&self, h: HANDLE, f: F) -> Option<R>
    where
        F: FnOnce(&mut FindDataState) -> R,
    {
        let mut inner = self.inner.lock().unwrap();
        match inner.map.get_mut(&h.as_raw()) {
            Some(HandleEntry::FindData(state)) => Some(f(state)),
            _ => None,
        }
    }

    pub fn with_heap<F, R>(&self, h: HANDLE, f: F) -> Option<R>
    where
        F: FnOnce(&HeapState) -> R,
    {
        let inner = self.inner.lock().unwrap();
        match inner.map.get(&h.as_raw()) {
            Some(HandleEntry::Heap(state)) => Some(f(state)),
            _ => None,
        }
    }

    pub fn with_registry_key<F, R>(&self, h: HANDLE, f: F) -> Option<R>
    where
        F: FnOnce(&RegistryKeyState) -> R,
    {
        let inner = self.inner.lock().unwrap();
        match inner.map.get(&h.as_raw()) {
            Some(HandleEntry::RegistryKey(state)) => Some(f(state)),
            _ => None,
        }
    }

    pub fn get_hwnd(&self, h: HANDLE) -> Option<HWND> {
        let inner = self.inner.lock().unwrap();
        match inner.map.get(&h.as_raw()) {
            Some(HandleEntry::Window(hwnd)) => Some(*hwnd),
            _ => None,
        }
    }

    pub fn get_waitable(&self, h: HANDLE) -> Option<Waitable> {
        let inner = self.inner.lock().unwrap();
        match inner.map.get(&h.as_raw()) {
            Some(HandleEntry::Thread(t)) => Some(Waitable::Thread(t.clone())),
            Some(HandleEntry::Event(e)) => Some(Waitable::Event(e.clone())),
            Some(HandleEntry::Process(p)) => Some(Waitable::Process(p.clone())),
            Some(HandleEntry::Mutex(m)) => Some(Waitable::Mutex(m.clone())),
            Some(HandleEntry::Semaphore(s)) => Some(Waitable::Semaphore(s.clone())),
            _ => None,
        }
    }

    pub fn with_accelerator_table<F, R>(&self, h: HANDLE, f: F) -> Option<R>
    where
        F: FnOnce(&[Accel]) -> R,
    {
        let inner = self.inner.lock().unwrap();
        match inner.map.get(&h.as_raw()) {
            Some(HandleEntry::AcceleratorTable(entries)) => Some(f(entries)),
            _ => None,
        }
    }

    pub fn get_thread_exit_code(&self, h: HANDLE) -> Option<u32> {
        let inner = self.inner.lock().unwrap();
        match inner.map.get(&h.as_raw()) {
            Some(HandleEntry::Thread(t)) => {
                Some(t.exit_code.load(std::sync::atomic::Ordering::Acquire))
            }
            _ => None,
        }
    }

    /// True when the handle names a `CreateThread` row of this table.
    pub fn is_thread_handle(&self, h: HANDLE) -> bool {
        let inner = self.inner.lock().unwrap();
        matches!(inner.map.get(&h.as_raw()), Some(HandleEntry::Thread(_)))
    }

    /// Store a thread row's exit code, as `TerminateThread` does.
    ///
    /// False when the handle names no thread row of this table.
    pub fn set_thread_exit_code(&self, h: HANDLE, code: u32) -> bool {
        let inner = self.inner.lock().unwrap();
        match inner.map.get(&h.as_raw()) {
            Some(HandleEntry::Thread(t)) => {
                t.exit_code
                    .store(code, std::sync::atomic::Ordering::Release);
                true
            }
            _ => false,
        }
    }

    /// Clone a thread row's suspension state, which the
    /// `SuspendThread`, `ResumeThread`, and `TerminateThread` exports
    /// count without holding the table lock.
    ///
    /// None for a handle naming no thread row of this table.
    pub fn get_thread_suspension(&self, h: HANDLE) -> Option<Arc<ThreadSuspension>> {
        let inner = self.inner.lock().unwrap();
        match inner.map.get(&h.as_raw()) {
            Some(HandleEntry::Thread(t)) => Some(t.suspension.clone()),
            _ => None,
        }
    }

    /// Read a thread row's priority, which the `GetThreadPriority` and
    /// `SetThreadPriority` exports answer on and land without holding the
    /// table lock (issue #108).
    ///
    /// None for a handle naming no thread row of this table.
    pub fn get_thread_priority(&self, h: HANDLE) -> Option<i32> {
        let inner = self.inner.lock().unwrap();
        match inner.map.get(&h.as_raw()) {
            Some(HandleEntry::Thread(t)) => {
                Some(t.priority.load(std::sync::atomic::Ordering::Acquire))
            }
            _ => None,
        }
    }

    /// Land a thread row's priority, as `SetThreadPriority` does.
    ///
    /// False when the handle names no thread row of this table.
    pub fn set_thread_priority(&self, h: HANDLE, priority: i32) -> bool {
        let inner = self.inner.lock().unwrap();
        match inner.map.get(&h.as_raw()) {
            Some(HandleEntry::Thread(t)) => {
                t.priority
                    .store(priority, std::sync::atomic::Ordering::Release);
                true
            }
            _ => false,
        }
    }

    /// Stamp the host OS thread number the row's guest thread runs as,
    /// as the spawned host thread does before it runs the guest start
    /// routine (issue #111).
    ///
    /// False when the handle names no thread row of this table.
    pub fn set_thread_id(&self, h: HANDLE, thread_id: u32) -> bool {
        let inner = self.inner.lock().unwrap();
        match inner.map.get(&h.as_raw()) {
            Some(HandleEntry::Thread(t)) => {
                t.thread_id
                    .store(thread_id, std::sync::atomic::Ordering::Release);
                true
            }
            _ => false,
        }
    }

    /// Read a thread row's host OS thread number, which answers 0 for a
    /// row whose host thread never spawned far enough to stamp it.
    ///
    /// None for a handle naming no thread row of this table.
    pub fn get_thread_id(&self, h: HANDLE) -> Option<u32> {
        let inner = self.inner.lock().unwrap();
        match inner.map.get(&h.as_raw()) {
            Some(HandleEntry::Thread(t)) => {
                Some(t.thread_id.load(std::sync::atomic::Ordering::Acquire))
            }
            _ => None,
        }
    }

    /// Clone a thread row's processor-affinity record, which the
    /// `GetProcessAffinityMask` and `SetThreadAffinityMask` exports and
    /// the ntdll thread-information rows answer and gate without
    /// holding the table lock (issue #111).
    ///
    /// None for a handle naming no thread row of this table.
    pub fn get_thread_affinity(&self, h: HANDLE) -> Option<Arc<ThreadAffinity>> {
        let inner = self.inner.lock().unwrap();
        match inner.map.get(&h.as_raw()) {
            Some(HandleEntry::Thread(t)) => Some(t.affinity.clone()),
            _ => None,
        }
    }

    /// Clone the processor-affinity record of the thread row whose host
    /// thread answers the given OS thread number, which is what the
    /// `GetCurrentThread` pseudo-handle names for an ntdll thread row to
    /// resolve (issue #111).
    ///
    /// None when no row answers that number — including the rows whose
    /// host threads never stamped it.
    pub fn get_thread_affinity_by_os_thread_id(
        &self,
        os_thread_id: u32,
    ) -> Option<Arc<ThreadAffinity>> {
        if os_thread_id == 0 {
            return None;
        }
        let inner = self.inner.lock().unwrap();
        inner.map.values().find_map(|entry| match entry {
            HandleEntry::Thread(t)
                if t.thread_id.load(std::sync::atomic::Ordering::Acquire) == os_thread_id =>
            {
                Some(t.affinity.clone())
            }
            _ => None,
        })
    }

    /// The access mask a thread row's handle grants: full for a
    /// `CreateThread` row, the mask the call named for an `OpenThread`
    /// row, which the thread calls gate their rights against
    /// (issue #112).
    ///
    /// None for a handle naming no thread row of this table.
    pub fn get_thread_access(&self, h: HANDLE) -> Option<u32> {
        let inner = self.inner.lock().unwrap();
        match inner.map.get(&h.as_raw()) {
            Some(HandleEntry::Thread(t)) => Some(t.granted_access),
            _ => None,
        }
    }

    /// Clone a thread row's boost state, which the
    /// `SetThreadPriorityBoost`/`GetThreadPriorityBoost` pair lands and
    /// answers without holding the table lock (issue #112).
    ///
    /// None for a handle naming no thread row of this table.
    pub fn get_thread_boost(&self, h: HANDLE) -> Option<Arc<std::sync::atomic::AtomicU32>> {
        let inner = self.inner.lock().unwrap();
        match inner.map.get(&h.as_raw()) {
            Some(HandleEntry::Thread(t)) => Some(Arc::clone(&t.boost)),
            _ => None,
        }
    }

    /// Clone the thread row behind a handle, as `OpenThread` does when
    /// it lands a second handle onto the same thread with a different
    /// granted access mask (issue #112).
    ///
    /// None for a handle naming no thread row of this table.
    pub fn clone_thread_row(&self, h: HANDLE) -> Option<ThreadWaitable> {
        let inner = self.inner.lock().unwrap();
        match inner.map.get(&h.as_raw()) {
            Some(HandleEntry::Thread(t)) => Some(t.clone()),
            _ => None,
        }
    }

    /// The handle of the thread row whose `CreateThread` fake thread id
    /// matches `thread_id`, which is what `OpenThread` names its answer
    /// handle by; 0 answers name no row (issue #112).
    pub fn find_thread_by_fake_id(&self, thread_id: u32) -> Option<HANDLE> {
        let inner = self.inner.lock().unwrap();
        inner.map.iter().find_map(|(handle, entry)| {
            let HandleEntry::Thread(thread) = entry else {
                return None;
            };
            (thread_id != 0
                && thread
                    .fake_thread_id
                    .load(std::sync::atomic::Ordering::Acquire)
                    == thread_id)
                .then(|| HANDLE::from_raw(*handle))
        })
    }

    /// Clone a wait registration row, which `UnregisterWait` cancels and
    /// joins without holding the table lock (issue #112).
    ///
    /// None for a handle naming no registration of this table.
    pub fn get_thread_wait(&self, h: HANDLE) -> Option<Arc<WaitRow>> {
        let inner = self.inner.lock().unwrap();
        match inner.map.get(&h.as_raw()) {
            Some(HandleEntry::ThreadWait(row)) => Some(Arc::clone(row)),
            _ => None,
        }
    }

    /// Signal a thread row's wait rows, as `TerminateThread` does when
    /// the row terminates before its host thread ever exits.
    ///
    /// False when the handle names no thread row of this table.
    pub fn force_thread_completed(&self, h: HANDLE) -> bool {
        let inner = self.inner.lock().unwrap();
        match inner.map.get(&h.as_raw()) {
            Some(HandleEntry::Thread(t)) => {
                let (lock, cvar) = &*t.completed;
                *lock.lock().unwrap() = true;
                cvar.notify_all();
                true
            }
            _ => false,
        }
    }
}

/// Access the active session's kernel handle space (issue #87, roadmap R10b).
///
/// The run's [`crate::session_state`] bundle owns the table; where no session
/// bundle answers the process — unit tests, statically linked tools, and
/// provider images the host never installs a run for — the call lands on this
/// image's private bundle, which is today's process-static behavior.
pub fn handle_table() -> &'static HandleTable {
    crate::session_state::handle_table()
}

// ---------------------------------------------------------------------------
// Standard-handle helpers
// ---------------------------------------------------------------------------

/// Well-known pseudo-handle returned by `GetStdHandle`.
pub const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6;
pub const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
pub const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4;

/// Map a Windows standard-handle constant to a Linux file descriptor.
pub fn std_handle_to_fd(nstd_handle: u32) -> Option<i32> {
    match nstd_handle {
        STD_INPUT_HANDLE => Some(0),
        STD_OUTPUT_HANDLE => Some(1),
        STD_ERROR_HANDLE => Some(2),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// File descriptor handle adapters
// ---------------------------------------------------------------------------

pub const HANDLE_FD_BASE: isize = 0x1000;

/// Encode a Linux file descriptor as a Windows HANDLE.
pub fn fd_to_handle(fd: i32) -> HANDLE {
    HANDLE::from_raw(fd as isize + HANDLE_FD_BASE)
}

/// Decode a HANDLE back to a Linux fd.
pub fn handle_to_fd(h: HANDLE) -> Option<i32> {
    if let Some(fd) = handle_table().get_fd(h) {
        return Some(fd);
    }
    let raw = h.as_raw();
    if raw >= HANDLE_FD_BASE {
        Some((raw - HANDLE_FD_BASE) as i32)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use crate::handles::FILE_ATTRIBUTE_ARCHIVE;
    use crate::threading::Waitable;
    use crate::threading::{
        EventInner, EventWaitable, STILL_ACTIVE, ThreadSuspension, ThreadWaitable,
    };

    use super::*;

    #[test]
    fn std_handle_mapping() {
        assert_eq!(std_handle_to_fd(STD_INPUT_HANDLE), Some(0));
        assert_eq!(std_handle_to_fd(STD_OUTPUT_HANDLE), Some(1));
        assert_eq!(std_handle_to_fd(STD_ERROR_HANDLE), Some(2));
        assert_eq!(std_handle_to_fd(0), None);
    }

    #[test]
    fn fd_handle_roundtrip() {
        for fd in 0..10 {
            let h = fd_to_handle(fd);
            assert_eq!(handle_to_fd(h), Some(fd));
        }
    }

    #[test]
    fn handle_table_insert_and_get_fd() {
        let table = HandleTable::new();
        let h = table.insert(HandleEntry::File(42));
        assert_eq!(table.get_fd(h), Some(42));
    }

    #[test]
    fn handle_table_remove() {
        let table = HandleTable::new();
        let h = table.insert(HandleEntry::File(7));
        assert!(table.get_fd(h).is_some());
        let removed = table.remove(h);
        assert!(matches!(removed, Some(HandleEntry::File(7))));
        assert!(table.get_fd(h).is_none());
    }

    #[test]
    fn handle_table_find_data() {
        let table = HandleTable::new();
        let h = table.insert(HandleEntry::FindData(FindDataState {
            entries: vec![FindEntry {
                file_name: "test.txt".into(),
                file_size: 100,
                attributes: FILE_ATTRIBUTE_ARCHIVE,
            }],
            cursor: 0,
        }));
        assert!(table.get_fd(h).is_none());
        let name = table.with_find_data(h, |state| state.entries[state.cursor].file_name.clone());
        assert_eq!(name, Some("test.txt".into()));
    }

    #[test]
    fn handle_table_thread_entry() {
        use std::sync::atomic::{AtomicI32, AtomicU32};
        use std::sync::{Arc, Condvar, Mutex};

        let table = HandleTable::new();
        let tw = ThreadWaitable {
            exit_code: Arc::new(AtomicU32::new(STILL_ACTIVE)),
            completed: Arc::new((Mutex::new(false), Condvar::new())),
            priority: Arc::new(AtomicI32::default()),
            thread_id: Arc::new(AtomicU32::default()),
            affinity: Arc::new(ThreadAffinity::default()),
            suspension: Arc::new(ThreadSuspension::new()),
            fake_thread_id: Arc::new(AtomicU32::new(0)),
            boost: Arc::new(AtomicU32::new(1)),
            granted_access: crate::threading::THREAD_FULL_ACCESS,
        };
        let h = table.insert(HandleEntry::Thread(tw));

        assert!(table.get_fd(h).is_none());
        assert_eq!(table.get_thread_exit_code(h), Some(STILL_ACTIVE));
        assert!(matches!(table.get_waitable(h), Some(Waitable::Thread(_))));
        assert!(table.get_thread_suspension(h).is_some());
        assert_eq!(table.get_thread_priority(h), Some(0));
        assert!(table.set_thread_priority(h, 15));
        assert_eq!(table.get_thread_priority(h), Some(15));

        assert_eq!(table.get_thread_id(h), Some(0));
        assert!(table.set_thread_id(h, 4242));
        assert_eq!(table.get_thread_id(h), Some(4242));

        // The affinity row answers the run's process mask with every
        // thread mask inside it (issue #111).
        let affinity = table.get_thread_affinity(h).expect("thread row");
        assert_eq!(affinity.process_mask(), u32::MAX);
        assert_eq!(affinity.thread_mask(), affinity.process_mask());
        assert!(affinity.within_process_mask(0x3));
        assert!(!affinity.within_process_mask(0)); // the all-ones failure of wine (issue #110)
        assert_eq!(affinity.land_thread_mask(0x3), affinity.process_mask());
        assert_eq!(affinity.thread_mask(), 0x3);
        assert_eq!(affinity.land_thread_mask(u32::MAX), 0x3);
    }

    #[test]
    fn handle_table_event_entry() {
        use std::sync::{Arc, Condvar, Mutex};

        let table = HandleTable::new();
        let e = EventWaitable {
            inner: Arc::new(EventInner {
                signaled: Mutex::new(false),
                condvar: Condvar::new(),
                manual_reset: true,
            }),
        };
        let h = table.insert(HandleEntry::Event(e));

        assert!(table.get_fd(h).is_none());
        assert!(table.get_thread_exit_code(h).is_none());
        assert!(matches!(table.get_waitable(h), Some(Waitable::Event(_))));
    }

    #[test]
    fn handle_table_get_waitable_returns_none_for_file() {
        let table = HandleTable::new();
        let h = table.insert(HandleEntry::File(99));
        assert!(table.get_waitable(h).is_none());
    }

    #[test]
    fn handle_table_remove_thread() {
        use std::sync::atomic::{AtomicI32, AtomicU32};
        use std::sync::{Arc, Condvar, Mutex};

        let table = HandleTable::new();
        let tw = ThreadWaitable {
            exit_code: Arc::new(AtomicU32::new(STILL_ACTIVE)),
            completed: Arc::new((Mutex::new(false), Condvar::new())),
            priority: Arc::new(AtomicI32::default()),
            thread_id: Arc::new(AtomicU32::default()),
            affinity: Arc::new(ThreadAffinity::default()),
            suspension: Arc::new(ThreadSuspension::new()),
            fake_thread_id: Arc::new(AtomicU32::new(0)),
            boost: Arc::new(AtomicU32::new(1)),
            granted_access: crate::threading::THREAD_FULL_ACCESS,
        };
        let h = table.insert(HandleEntry::Thread(tw));
        assert!(matches!(table.remove(h), Some(HandleEntry::Thread(_))));
        assert!(table.get_waitable(h).is_none());
    }
}
