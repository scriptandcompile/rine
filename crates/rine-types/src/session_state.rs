//! The per-session state bundle (issue #87, roadmap R10b): one
//! [`SessionState`] holding the kernel handle space, the TLS slot index
//! space and — since issue #88 — the region table, default heap, module
//! table and plugin image registry, — since issue #89 — the spoofed
//! Windows version a single guest run answers from, — since issue
//! #90 — the state provider's row tables the run's dev traffic folds
//! into, and — since issue #85 — the fake thread-id space the run's
//! `CreateThread` calls answer their thread rows with.
//!
//! The session owns one bundle per run and installs it as the run's own
//! (issue #93 retired the run-claim guard); every runtime image — the
//! host binary and each dlopen'd provider image — reaches the run's
//! kernel handle space and TLS slots through one host accessor,
//! `rine_session_state_acquire`, which hands out the *installed* bundle
//! rather than a process static.
//! The accessor follows the GdiState-cell precedent (issue #2): its
//! contract is a `#[no_mangle] extern "C"` symbol exported by the host
//! binaries that own sessions, and where no symbol resolves — the x86
//! helper's provider images until the helper installs a bundle, unit
//! tests, statically linked tools — an image keeps its image-private
//! bundle instead, today's process-static behavior.
//!
//! The bundle lands beside the process-wide registries the later R10
//! slices contract away (docs/singleton-inventory.md): the kernel handle
//! space and the TLS slots — their bitmap and thread-keyed values —
//! live inside it, and so do the region table, the default heap, the
//! module table, the plugin image registry and the spoofed Windows
//! version, each reaching its rows through a type-keyed cell
//! ([`SessionState::cell`], issues #88 and #89, roadmap R10b). The
//! provider's row tables joined them with issue #90 (roadmap R10c).

// The two slot-index spaces below skip index 0: ntdll reserves the first
// TLS slot the way Windows reserves slot 0 for its own loader data, and
// wine's `RtlFlsAlloc` marks FLS index 0 as forbidden when its callback
// table is built, so neither index space may hand an allocation at 0 to
// the guest (issue #112).

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::fmt;
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use crate::handles::HandleTable;

// TLS slot index space sizing, unchanged since R10a's audit named the
// bitmap: the available minimum plus the expansion ceiling.
const TLS_MIN_AVAILABLE: usize = 64;
const TLS_EXPANSION: usize = 1024;
const TLS_MAX_SLOTS: usize = TLS_MIN_AVAILABLE + TLS_EXPANSION;

/// The run's TLS slot index space: the bitmap hands out and reclaims
/// indices, and each slot's values are keyed by the thread that set them
/// — the Win32 contract `TlsGetValue` names the calling thread.
#[derive(Debug)]
struct TlsSlots {
    bitmap: [bool; TLS_MAX_SLOTS],
    values: HashMap<usize, Vec<usize>>,
}

impl TlsSlots {
    /// A TLS index space with every slot free and no thread's values yet.
    fn new() -> Self {
        Self {
            bitmap: [false; TLS_MAX_SLOTS],
            values: HashMap::new(),
        }
    }
}

/// The state bundle one session owns for one run: the kernel handle
/// space the guest's file, waitable, process, heap, registry-key, window
/// and accelerator APIs land their handles in, the TLS slot index space
/// the `TlsAlloc`/`TlsFree` pair hands indices out of, and the family
/// cells — [`SessionState::cell`] — the region table, default heap,
/// module table, plugin image registry, window manager and class
/// registry, GDI/device-context table with its paint sessions,
/// accelerator cache, registered-message table, control stores and
/// dialog last-error cell answer their rows from (issues #88, #89 and
/// #91, roadmap R10b and R10d).
///
/// Owner: the `GuestSession` (GLOSSARY: session) that owns the run, and
/// only while that session has the bundle installed. A
/// test-built bundle has its own kernel handle space and TLS index
/// space, so it cannot collide with another test's — the GdiState
/// precedent.
pub struct SessionState {
    handle_table: HandleTable,
    tls: Mutex<TlsSlots>,
    fls: Mutex<TlsSlots>,
    // The family cells: the region table, module table, default heap,
    // plugin image registry and the dev state provider's row tables
    // (issues #88 and #90) live in crates above this one and reach the
    // bundle through [`SessionState::cell`], keyed by their own type. A
    // cell's rows live in the bundle exactly like the handle space and
    // TLS slots, and stay in the map until the bundle drops.
    cells: RwLock<HashMap<TypeId, Box<dyn Any + Send + Sync>>>,
}

impl fmt::Debug for SessionState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionState")
            .field("handle_table", &self.handle_table)
            .field("tls", &self.tls)
            .field("cells", &self.cells.read().unwrap().len())
            .finish_non_exhaustive()
    }
}

impl Default for SessionState {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionState {
    /// A fresh bundle: a kernel handle space whose first value answers
    /// from the `0x1000` base today's process statics started at, and a
    /// TLS index space with every slot free.
    pub fn new() -> Self {
        Self {
            handle_table: HandleTable::new(),
            tls: Mutex::new(TlsSlots::new()),
            fls: Mutex::new(TlsSlots::new()),
            cells: RwLock::new(HashMap::new()),
        }
    }

    /// The run's kernel handle space.
    pub fn handle_table(&self) -> &HandleTable {
        &self.handle_table
    }

    /// Take the first free TLS slot index, or `None` once the space is
    /// exhausted. Index 0 stands reserved, so the first answer names
    /// slot 1 — the spelling `test_reserved_tls` probes (issue #112).
    pub fn tls_alloc(&self) -> Option<u32> {
        let mut tls = self.tls.lock().unwrap();
        let index = (1..TLS_MAX_SLOTS).find(|index| !tls.bitmap[*index])?;
        tls.bitmap[index] = true;
        Some(index as u32)
    }

    /// Take the first free FLS slot index, or `None` once the space is
    /// exhausted — the same reservation rule as the TLS space, read from
    /// its own index space and value tables (issue #112).
    pub fn fls_alloc(&self) -> Option<u32> {
        let mut fls = self.fls.lock().unwrap();
        let index = (1..TLS_MAX_SLOTS).find(|index| !fls.bitmap[*index])?;
        fls.bitmap[index] = true;
        Some(index as u32)
    }

    /// Reclaim a live FLS index, clearing the calling thread's value for
    /// it.
    pub fn fls_free(&self, index: u32) -> bool {
        let index = index as usize;
        if index >= TLS_MAX_SLOTS {
            return false;
        }
        let mut fls = self.fls.lock().unwrap();
        if !fls.bitmap[index] {
            return false;
        }
        fls.bitmap[index] = false;
        if let Some(values) = fls.values.get_mut(&thread_key())
            && let Some(slot) = values.get_mut(index)
        {
            *slot = 0;
        }

        true
    }

    /// The calling thread's value for an FLS slot, answering the way
    /// `tls_get_value` does for a TLS slot.
    pub fn fls_get_value(&self, index: u32) -> usize {
        let index = index as usize;
        if index >= TLS_MAX_SLOTS {
            return 0;
        }
        let fls = self.fls.lock().unwrap();
        fls.values
            .get(&thread_key())
            .and_then(|values| values.get(index))
            .copied()
            .unwrap_or(0)
    }

    /// Set the calling thread's value for an FLS slot.
    pub fn fls_set_value(&self, index: u32, value: usize) -> bool {
        let index = index as usize;
        if index >= TLS_MAX_SLOTS {
            return false;
        }
        let mut fls = self.fls.lock().unwrap();
        let values = fls.values.entry(thread_key()).or_default();
        values.resize(TLS_MAX_SLOTS, 0);
        values[index] = value;
        true
    }

    /// Reclaim a live index, clearing the calling thread's value for it.
    pub fn tls_free(&self, index: u32) -> bool {
        let index = index as usize;
        if index >= TLS_MAX_SLOTS {
            return false;
        }
        let mut tls = self.tls.lock().unwrap();
        if !tls.bitmap[index] {
            return false;
        }
        tls.bitmap[index] = false;
        if let Some(values) = tls.values.get_mut(&thread_key())
            && let Some(slot) = values.get_mut(index)
        {
            *slot = 0;
        }

        true
    }

    /// The calling thread's value for a slot: 0 for a slot the thread has
    /// never set, and 0 out of range answers as today's runtime does.
    pub fn tls_get_value(&self, index: u32) -> usize {
        let index = index as usize;
        if index >= TLS_MAX_SLOTS {
            return 0;
        }
        let tls = self.tls.lock().unwrap();
        tls.values
            .get(&thread_key())
            .and_then(|values| values.get(index))
            .copied()
            .unwrap_or(0)
    }

    /// Set the calling thread's value for a slot.
    pub fn tls_set_value(&self, index: u32, value: usize) -> bool {
        let index = index as usize;
        if index >= TLS_MAX_SLOTS {
            return false;
        }
        let mut tls = self.tls.lock().unwrap();
        let values = tls.values.entry(thread_key()).or_default();
        values.resize(TLS_MAX_SLOTS, 0);
        values[index] = value;
        true
    }

    /// The bundle's cell of family state `T`: its rows live inside the
    /// bundle, built by `make` at the first consult and kept until the
    /// bundle drops.
    ///
    /// Families whose rows live in crates above `rine_types` — the
    /// region table, default heap, module table and plugin image
    /// registry — and the version family inside this crate (issues #88
    /// and #89, roadmap R10b) reach the run's rows through here: each
    /// family names its rows with its own cell type, and the bundle
    /// answers each type once.
    pub fn cell<T>(&self, make: impl FnOnce() -> T) -> &'static T
    where
        T: Any + Send + Sync,
    {
        let id = TypeId::of::<T>();
        let once: &'static OnceLock<T> = {
            let mut cells = self.cells.write().unwrap();
            let boxed = cells
                .entry(id)
                .or_insert_with(|| Box::new(OnceLock::<T>::new()));
            // A cell is keyed by the type id it was boxed with, so the
            // downcast never misses.
            let found = boxed
                .downcast_ref::<OnceLock<T>>()
                .expect("a cell keyed by its own type id answers its own type");
            // SAFETY: the map never removes or replaces a boxed cell
            // once installed — a rehash moves the box's pointer, not
            // the heap allocation it owns — and the bundle keeps the map
            // alive while it itself lives: the same lifetime contract
            // the bundle's handle space and TLS slots hand out.
            unsafe { &*(found as *const OnceLock<T>) }
        };
        // `make` runs outside the map's lock: a family's first consult —
        // the plugin registry's builder dlopens provider images — must
        // not deadlock the map or itself through it.
        once.get_or_init(make)
    }
}

/// The active session's cell of family state `T` (issue #88, roadmap
/// R10b): the installed bundle's rows while a session owns the run, and
/// this image's private bundle's rows where no bundle is handed out —
/// unit tests, statically linked tools, and the x86 helper's provider
/// images keep today's process-static behavior.
pub fn state_cell<T>(make: impl FnOnce() -> T) -> &'static T
where
    T: Any + Send + Sync,
{
    session_state_or_local().cell(make)
}

/// The calling thread's key into the TLS values. The C library names the
/// thread identically across every image in the process, so a provider
/// image's `TlsSetValue` lands on the same entry a guest's
/// `TlsGetValue` reads from the host's installed bundle.
fn thread_key() -> usize {
    // A process-unique number handed out once per thread: `pthread_self`
    // handles get reused by the C library, and a reused handle would
    // inherit a dead thread's TLS rows.
    THREAD_KEY.with(|key| *key)
}

thread_local! {
    /// This thread's cell in the TLS value map, numbered from a counter
    /// that never reuses a number.
    static THREAD_KEY: usize = {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    };
}

// ---------------------------------------------------------------------------
// The runtime's handle-table and TLS entry points, answered from the active
// session's bundle
// ---------------------------------------------------------------------------

/// The active session's kernel handle space: every `HANDLE` row the guest's
/// file, waitable, process, heap, registry-key, window and accelerator APIs
/// open or create, and the handle values it hands out.
pub fn handle_table() -> &'static HandleTable {
    session_state_or_local().handle_table()
}

/// Allocate a TLS slot index in the active session's bundle.
pub fn tls_alloc() -> Option<u32> {
    session_state_or_local().tls_alloc()
}

/// Reclaim a TLS slot index in the active session's bundle.
pub fn tls_free(index: u32) -> bool {
    session_state_or_local().tls_free(index)
}

/// Read the calling thread's TLS slot value from the active session's
/// bundle.
pub fn tls_get_value(index: u32) -> usize {
    session_state_or_local().tls_get_value(index)
}

/// Set the calling thread's TLS slot value in the active session's
/// bundle.
pub fn tls_set_value(index: u32, value: usize) -> bool {
    session_state_or_local().tls_set_value(index, value)
}

/// Allocate an FLS slot index in the active session's bundle.
pub fn fls_alloc() -> Option<u32> {
    session_state_or_local().fls_alloc()
}

/// Reclaim an FLS slot index in the active session's bundle.
pub fn fls_free(index: u32) -> bool {
    session_state_or_local().fls_free(index)
}

/// Read the calling thread's FLS slot value from the active session's
/// bundle.
pub fn fls_get_value(index: u32) -> usize {
    session_state_or_local().fls_get_value(index)
}

/// Set the calling thread's FLS slot value in the active session's
/// bundle.
pub fn fls_set_value(index: u32, value: usize) -> bool {
    session_state_or_local().fls_set_value(index, value)
}

// ---------------------------------------------------------------------------
// The install slot and the host accessor over it
// ---------------------------------------------------------------------------

// Owner: the install slot over the session's bundle: the one process
// static the family keeps, holding the installed bundle's address so the
// host accessor can hand it out. Already threaded (disposition): it
// addresses no handle space itself; it points at the bundle the session
// owns (docs/singleton-inventory.md).
static ACTIVE_SESSION_STATE: AtomicPtr<SessionState> = AtomicPtr::new(ptr::null_mut());

/// Install the bundle of the session that owns the run, replacing the
/// bundle an earlier attempt left installed.
///
/// An installed bundle stays handed out until the session that owns it
/// drops, which uninstalls it; a run diverges into the guest and ends at
/// the exit seam, so an installed bundle is only ever replaced by its
/// owner's uninstall or by the install of the next attempt the process
/// takes.
pub fn install_session_state(bundle: &Arc<SessionState>) {
    let installed = Arc::into_raw(Arc::clone(bundle)) as *mut SessionState;
    let previous = ACTIVE_SESSION_STATE.swap(installed, Ordering::AcqRel);
    if !previous.is_null() {
        // SAFETY: the swap handed the previous bundle's slot ownership
        // here, and only this slot ever takes it back out. The session
        // that installed that bundle holds its own `Arc` until the
        // session retires, so the retired bundle outlives its removal
        // from the slot, and images that consulted it stay answered.
        drop(unsafe { Arc::from_raw(previous) });
    }
}

/// Uninstall `bundle` if it is the installed one: a session dropping
/// clears the slot so no image resolves a freed bundle behind it.
pub fn uninstall_session_state_if(bundle: &Arc<SessionState>) {
    let expected = Arc::as_ptr(bundle) as *mut SessionState;
    if ACTIVE_SESSION_STATE
        .compare_exchange(
            expected,
            ptr::null_mut(),
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_ok()
    {
        // SAFETY: the exchange won the race to retire this bundle's
        // install, which took the `Arc`'s ownership.
        drop(unsafe { Arc::from_raw(expected) });
    }
}

/// The host accessor's answer: the installed bundle's address, or null
/// when no session has one installed. Every runtime image resolves
/// `rine_session_state_acquire` to reach this.
pub fn acquired_session_state() -> *const SessionState {
    ACTIVE_SESSION_STATE.load(Ordering::Acquire)
}

/// Whether `bundle` is the one the install slot hands out today.
pub fn session_state_is_installed(bundle: &Arc<SessionState>) -> bool {
    std::ptr::eq(
        ACTIVE_SESSION_STATE.load(Ordering::Acquire),
        Arc::as_ptr(bundle),
    )
}

/// The active session's bundle: the one this image owns when a session
/// installed it here, or the host binary's installed bundle reached through
/// the accessor.
fn active_session_state() -> Option<&'static SessionState> {
    // The host image that owns the session reads its own install slot
    // outright; a provider image's copy of this static never answers, so it
    // falls through to the accessor the host exports.
    let bundle = if !ACTIVE_SESSION_STATE.load(Ordering::Acquire).is_null() {
        acquired_session_state()
    } else {
        host_session_state_accessor()?()
    };
    // SAFETY: the accessor hands out the address of a bundle its owner
    // keeps alive while installed; the owner uninstalls before the
    // bundle frees, and a bundle a later install replaces — only ever
    // possible after an attempt failed before entry, since an entered
    // guest ends the process at the exit seam — stays alive until the
    // session that owns it retires.
    (!bundle.is_null()).then(|| unsafe { &*bundle })
}

/// The bundle this run answers from: the session's installed bundle, or
/// this image's private bundle where no host accessor resolves — unit
/// tests, statically linked tools, and the x86 helper's provider images
/// before the helper installs a bundle keep today's process-static
/// behavior. Public since issue #90: the state provider's fold seams
/// reach the running session's rows through here.
pub fn session_state_or_local() -> &'static SessionState {
    active_session_state().unwrap_or_else(local_session_state)
}

/// This image's private bundle, standing in for the process statics of
/// today's behavior wherever no session bundle is handed out.
///
/// Owner: the image itself, serving every stateless seam: the kernel
/// handle space and TLS index space this copy of the runtime keeps when
/// no host accessor resolves an installed bundle. Disposition: the
/// fallback of the R10b statics it replaces (docs/singleton-inventory.md).
fn local_session_state() -> &'static SessionState {
    static LOCAL_SESSION_STATE: OnceLock<SessionState> = OnceLock::new();
    LOCAL_SESSION_STATE.get_or_init(SessionState::new)
}

/// This image's resolved pointer to the host's session accessor — an
/// accessor seam over the installed bundle, not a state row; already
/// threaded. The bundle address itself is *not* cached: the accessor is
/// called on each use, so the answer follows the installed session.
fn host_session_state_accessor() -> Option<extern "C" fn() -> *const SessionState> {
    static LOCATED: OnceLock<Option<extern "C" fn() -> *const SessionState>> = OnceLock::new();
    *LOCATED.get_or_init(locate_host_session_state)
}

/// Looks up the host binary's `rine_session_state_acquire` accessor.
///
/// The accessor must point at a [`SessionState`] built by the same build
/// of this crate. The workspace always builds the host and every
/// provider together, so their layouts agree — the same guarantee the
/// dynamic-provider descriptor ABI and the GdiState cell rely on.
#[cfg(unix)]
fn locate_host_session_state() -> Option<extern "C" fn() -> *const SessionState> {
    let symbol = std::ffi::CString::new("rine_session_state_acquire").ok()?;
    // SAFETY: `symbol` is a valid NUL-terminated C string; a null return
    // is the ordinary "no host accessor here" answer.
    let found = unsafe { libc::dlsym(libc::RTLD_DEFAULT, symbol.as_ptr()) };
    if found.is_null() {
        tracing::warn!(
            "no host `rine_session_state_acquire` accessor in global symbol scope; \
             this image keeps a private session state bundle (expected only in unit \
             tests, statically linked tools, and images the host never installs a run for)"
        );
        return None;
    }
    // SAFETY: the host-export contract above pins the accessor's signature.
    let acquire: extern "C" fn() -> *const SessionState = unsafe { std::mem::transmute(found) };
    Some(acquire)
}

#[cfg(not(unix))]
fn locate_host_session_state() -> Option<extern "C" fn() -> *const SessionState> {
    None
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::HandleEntry;

    // The install slot is one process-wide static: the tests that hand a
    // bundle to it take this lock, so they never race each other's
    // install through the slot.
    static INSTALL_SLOT_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn a_bundle_answers_each_family_cell_type_from_its_own_rows() {
        // The R10b family cells (issue #88): each family type lives once
        // inside its bundle, built at the first consult.
        #[derive(Default)]
        struct RegionRows(Mutex<u32>);
        let first = SessionState::new();
        let second = SessionState::new();

        *first.cell(|| RegionRows(Mutex::new(7))).0.lock().unwrap() = 9;
        assert_eq!(
            *first.cell(|| RegionRows(Mutex::new(0))).0.lock().unwrap(),
            9,
            "the first consult built the cell, and the next consult answers its row"
        );
        assert_eq!(
            *second.cell(|| RegionRows(Mutex::new(0))).0.lock().unwrap(),
            0,
            "the bundle next to it keeps its own rows"
        );
    }

    #[test]
    fn state_cells_answer_the_installed_bundle_and_the_image_private_bundle_apart() {
        #[derive(Default)]
        struct HeapRows(Mutex<u32>);

        let _slot = INSTALL_SLOT_LOCK.lock().unwrap();
        let bundle = Arc::new(SessionState::new());
        install_session_state(&bundle);

        // The installed bundle owns the rows the run writes.
        *state_cell(|| HeapRows(Mutex::new(1))).0.lock().unwrap() = 5;
        assert_eq!(
            *state_cell(|| HeapRows(Mutex::new(0))).0.lock().unwrap(),
            5,
            "the run's rows live in the installed bundle"
        );

        uninstall_session_state_if(&bundle);
        // With the bundle retired, the image-private bundle answers its
        // own cell: no row of the run, the same behavior the process
        // statics kept for unit tests and provider images.
        assert_eq!(
            *state_cell(|| HeapRows(Mutex::new(0))).0.lock().unwrap(),
            0,
            "the image-private bundle starts its own cell fresh"
        );
        *state_cell(|| HeapRows(Mutex::new(0))).0.lock().unwrap() = 4;
        assert_eq!(
            *state_cell(|| HeapRows(Mutex::new(0))).0.lock().unwrap(),
            4,
            "and the private cell answers the next consult too"
        );
    }

    #[test]
    fn two_test_built_bundles_answer_their_own_spaces() {
        // The GdiState precedent: each constructed bundle carries its own
        // kernel handle space and TLS index space, so no test needs a
        // shared-static guard for the moved registries.
        let first = SessionState::new();
        let second = SessionState::new();

        let first_handle = first.handle_table().insert(HandleEntry::File(1));
        let second_handle = second.handle_table().insert(HandleEntry::File(2));
        // Both spaces hand out their first value, and the values name
        // the same fresh id because neither space inherited the other's.
        assert_eq!(first_handle, second_handle);
        // Each space answers the entry it inserted there, and a bundle
        // never sees another bundle's rows.
        assert_eq!(first.handle_table().get_fd(first_handle), Some(1));
        assert_eq!(second.handle_table().get_fd(second_handle), Some(2));
        // The ids collide by design; the maps do not. Dropping a bundle's
        // row leaves the other bundle's row under the same id alone.
        assert!(second.handle_table().remove(second_handle).is_some());
        assert_eq!(first.handle_table().get_fd(first_handle), Some(1));

        assert_eq!(first.tls_alloc(), Some(1), "the reserved slot 0 is skipped");
        assert_eq!(second.tls_alloc(), Some(1));

        first.tls_set_value(1, 7);
        assert_eq!(first.tls_get_value(1), 7);
        assert_eq!(second.tls_get_value(1), 0, "values are the bundle's own");
    }

    #[test]
    fn tls_slots_answer_alloc_free_and_values() {
        let state = SessionState::new();
        let index = state.tls_alloc().expect("a fresh index");
        assert_eq!(state.tls_get_value(index), 0);
        assert!(state.tls_set_value(index, 42));
        assert_eq!(state.tls_get_value(index), 42);
        assert!(state.tls_free(index));
        assert_eq!(state.tls_get_value(index), 0);
        assert!(!state.tls_free(index), "a double free answers false");
        let reused = state.tls_alloc().expect("the freed index answers fresh");
        assert_eq!(reused, index);
    }

    #[test]
    fn tls_values_answer_the_calling_thread_alone() {
        // The Win32 contract survives the bundle owning the values: a
        // value one thread sets is 0 in the next.
        let state = Arc::new(SessionState::new());
        state.tls_alloc().expect("the slot the value names");
        state.tls_set_value(0, 7);
        let shared = Arc::clone(&state);
        let seen = std::thread::spawn(move || {
            let first = shared.tls_get_value(0);
            shared.tls_set_value(0, 9);
            (first, shared.tls_get_value(0))
        });
        let seen = seen.join().unwrap();
        assert_eq!(seen, (0, 9), "the spawned thread saw its own values only");
        assert_eq!(
            state.tls_get_value(0),
            7,
            "the setting thread kept its value"
        );
    }

    #[test]
    fn a_fresh_bundle_hands_each_index_out_once() {
        let state = SessionState::new();
        let first = state.tls_alloc().expect("the first index");
        let second = state.tls_alloc().expect("the second index");
        assert_ne!(first, second);
        // The freed index answers fresh, as the old runtime's reuse lane
        // showed.
        assert!(state.tls_free(first));
        assert_eq!(state.tls_alloc(), Some(first));
        assert!(state.tls_free(second));
    }

    #[test]
    fn a_free_of_an_unallocated_index_answers_false() {
        let state = SessionState::new();
        assert!(!state.tls_free(123));
    }

    #[test]
    fn out_of_range_tls_indices_answer_like_todays_runtime() {
        let state = SessionState::new();
        assert_eq!(state.tls_get_value(u32::MAX), 0);
        assert!(!state.tls_set_value(u32::MAX, 99));
        assert!(!state.tls_free(u32::MAX));
    }

    #[test]
    fn the_install_slot_hands_out_the_installed_bundle() {
        let _slot = INSTALL_SLOT_LOCK.lock().unwrap();
        let first = Arc::new(SessionState::new());
        let second = Arc::new(SessionState::new());

        install_session_state(&first);
        assert_eq!(acquired_session_state(), Arc::as_ptr(&first));

        // A second install replaces the answer, retiring the old bundle.
        install_session_state(&second);
        assert_eq!(acquired_session_state(), Arc::as_ptr(&second));

        // The first bundle's owner dropping clears nothing: only the
        // installed bundle's owner uninstalls it.
        uninstall_session_state_if(&first);
        assert_eq!(acquired_session_state(), Arc::as_ptr(&second));

        uninstall_session_state_if(&second);
        assert!(acquired_session_state().is_null());
    }
}
