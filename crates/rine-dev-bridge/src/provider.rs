//! The session-side state provider (issue #72, roadmap R8a), beside the
//! dev bridge so every runtime that owns a dev socket — the launcher and
//! the x86 helper runtime alike — answers query frames from its own rows
//! (issue #73, roadmap R8b). A run's dev alloc/free traffic folds into
//! the region table, its handle-created/closed traffic into the handle
//! table, its thread-created/thread-exited traffic into the threads
//! table, and its `CreateProcess` handle traffic — beside the child exit
//! code `reap_child` streams — into the children table; typed state
//! queries answer from those tables (issue #74, roadmap R8c; issue #75,
//! roadmap R8d). The exit-time memory snapshot writes from the region
//! table, and the region-map and handle-table queries answer live rows.
//! The tables live in the session that owns the run (issue #90, roadmap
//! R10c): one provider cell of the session's state bundle holds them,
//! the run's traffic folds into it beside the sinks, and the session's
//! typed query methods and dev-socket query frames answer the same rows.
//! Each table keeps its (host-local, key) lanes inside the store, so the
//! launcher's address space and the x86 helper's stay separate; rows
//! relayed from the helper fold into the relaying session's store. An
//! image whose session installs no bundle — unit tests, statically
//! linked tools — answers from this image's private bundle instead.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use rine_channel::{
    ChildRow, ChildrenAnswer, DevEvent, GdiObjectRow, GdiObjectsAnswer, HandleRow,
    HandleTableAnswer, RegionMapAnswer, RegionRow, TebPebAnswer, ThreadRow, ThreadsAnswer, TlsRow,
    TlsSlotsAnswer, WindowRow, WindowsAnswer,
};
use rine_types::session_state::SessionState;

use crate::{DevBridgeObserver, DevEventSink};

// Owner: the exit-time snapshot writer names its process's snapshot
// directories with it, so two writers in one process — the suite's two
// manifest tests, say — never share one directory. Stays process-wide:
// one run claims the store once and writes its snapshot at the exit seam.
static SNAPSHOT_WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

/// The run's provider tables, one family cell of the session's state
/// bundle (issue #90, roadmap R10c): the region, handle, window, GDI,
/// thread, child and TLS-slot tables, plus the fake TEB/PEB block pair.
/// Each table keeps its (host-local, key) lanes inside the store: the
/// helper reuses the launcher's small handle, HWND and slot values all
/// the time, a row relayed from the x86 helper must never overwrite or
/// drop the host row it lands on, and the launcher's and the helper's
/// address spaces stay separate (issues #74 and #79, roadmap R8c and
/// R8h).
///
/// Owner: the session that owns the run reaches it through the bundle
/// (`crates/rine-types/src/session_state.rs`); where no session bundle is
/// installed, this image's private bundle stands in for the retired
/// process statics (docs/singleton-inventory.md).
#[derive(Default)]
struct ProviderStore {
    /// Region rows folded from the run's alloc/free traffic, the record
    /// fields carrying what `VirtualQuery` answers beside the bytes
    /// (issue #78, roadmap R8g); the handle space is the region table the
    /// runtime's kernel32 image owns, and these rows mirror its answers.
    regions: Mutex<HashMap<(bool, u64), TrackedMemoryRegion>>,
    /// Kernel-handle rows, with the kind naming the handle space the
    /// object came from; the handle space is the kernel handle space,
    /// mirrored (issue #74, roadmap R8c).
    handles: Mutex<HashMap<(bool, i64), TrackedHandle>>,
    /// Window rows folded from the run's window-handle traffic; the
    /// handle space is the window handle space, mirrored, and HWND values
    /// are numbers the lanes reuse (issue #79, roadmap R8h).
    windows: Mutex<HashMap<(bool, i64), TrackedWindow>>,
    /// GDI object rows folded from the run's GDI handle traffic; the
    /// handle space is the GDI object handle space, mirrored, and the
    /// small values are the lanes' own (issue #79, roadmap R8h).
    gdi_objects: Mutex<HashMap<(bool, i64), TrackedGdiObject>>,
    /// Thread rows stamped beside the run's `GetCurrentThreadId` answers;
    /// the thread-id space exists in these rows (issue #75, roadmap R8d).
    threads: Mutex<HashMap<(bool, u32), ThreadRow>>,
    /// Child rows folded from `CreateProcess` handle traffic, carrying
    /// kernel-handle-space process-shaped handles whose values are the
    /// lanes' own (issue #75, roadmap R8d).
    children: Mutex<HashMap<(bool, i64), ChildRow>>,
    /// The TLS slot indices the run's `TlsAlloc` returned and `TlsFree`
    /// has not dropped; the slot index space, mirrored, and the indices
    /// are the lanes' own (issue #77, roadmap R8f).
    tls_slots: Mutex<HashSet<(bool, u32)>>,
    /// The fake thread block and the block it points at, recorded by the
    /// runtime that installs them: the launcher records its run's blocks
    /// in its session's store, and the x86 helper records its guest's
    /// blocks in the store its own run installed (issue #77, roadmap
    /// R8f). The cell holds an address pair, not a kernel handle space
    /// row.
    fake_blocks: Mutex<Option<FakeBlocks>>,
}

/// The session's provider cell: the store of rows that session owns. The
/// session's typed query methods and the dev-socket query frames beside
/// it answer through here, so one session's rows answer in one place
/// (issue #90, roadmap R10c).
fn store_for(session: &SessionState) -> &'static ProviderStore {
    session.cell(ProviderStore::default)
}

/// The running session's provider cell: when a session owns the run,
/// this reaches the store of the bundle that session installed; where
/// no host accessor resolves, it reaches the store of this image's
/// private bundle, and unit tests, statically linked tools, and the x86
/// helper's provider images before the helper installs a bundle keep
/// today's process-static behavior.
fn active_store() -> &'static ProviderStore {
    store_for(rine_types::session_state::session_state_or_local())
}

/// One live region of the run's address space, as the run's dev
/// alloc/free traffic recorded it. The record fields (issue #78, roadmap
/// R8g) carry the region `VirtualQuery` answers beside the bytes: the
/// protection, state and type it answers and the base it was allocated
/// at. Traffic for a region the region table never heard of — a heap
/// block, a C runtime allocation — names no record, so they stay empty.
#[derive(Debug, Clone)]
struct TrackedMemoryRegion {
    address: u64,
    size: u64,
    source: String,
    protect: Option<u32>,
    state: Option<u32>,
    region_type: Option<u32>,
    allocation_base: Option<u64>,
    /// The *field map* the alloc traffic carried beside this region (issue
    /// #100, roadmap R11a): the `{name, offset, size}` descriptors naming
    /// the region's known layout, region-relative. Empty for a region
    /// nobody laid out.
    field_map: Vec<rine_types::dev_hooks::FieldMapDescriptor>,
    /// Whether the region's bytes live in this process: rows relayed from
    /// the x86 helper runtime describe the helper's address space, so
    /// their bytes never join the exit-time snapshot.
    host_local: bool,
}

impl ProviderStore {
    /// Fold one alloc into the region table, in the lane its bytes belong
    /// to, beside the region record `VirtualQuery` answers for it (issue
    /// #78, roadmap R8g) and the field map its traffic carries for a
    /// region the run laid out (issue #100, roadmap R11a).
    // One row, seven parts: the region record and the field map are the
    // pair of things the alloc traffic carries beside the address.
    #[allow(clippy::too_many_arguments)]
    fn track(
        &self,
        address: u64,
        size: u64,
        source: &str,
        host_local: bool,
        region: Option<rine_types::dev_hooks::MemoryRegionTelemetry>,
        field_map: Vec<rine_types::dev_hooks::FieldMapDescriptor>,
    ) {
        if address == 0 || size == 0 {
            return;
        }
        self.regions.lock().unwrap().insert(
            (host_local, address),
            TrackedMemoryRegion {
                address,
                size,
                source: source.to_owned(),
                protect: region.map(|region| region.protect),
                state: region.map(|region| region.state),
                region_type: region.map(|region| region.region_type),
                allocation_base: region.map(|region| region.allocation_base),
                field_map,
                host_local,
            },
        );
    }

    /// Drop one region from its lane's half of the table as its free
    /// arrives.
    fn free(&self, address: u64, host_local: bool) {
        self.regions
            .lock()
            .unwrap()
            .remove(&(host_local, address));
    }

    /// Answer the region-map query: the live rows the run has, ordered by
    /// base address and capped at the query's declared row budget, with
    /// the cap named beside them. Guest memory bytes never ride the
    /// answer.
    fn region_map_answer(&self, max_rows: usize) -> RegionMapAnswer {
        let rows = self
            .regions
            .lock()
            .unwrap()
            .values()
            .map(|region| RegionRow {
                address: region.address,
                size: region.size,
                source: region.source.clone(),
                // The record fields answer what the alloc traffic carried
                // (issue #78, roadmap R8g), so the answer and a guest's own
                // `VirtualQuery` agree on one region.
                protect: region.protect,
                state: region.state,
                region_type: region.region_type,
                allocation_base: region.allocation_base,
            })
            .collect();
        RegionMapAnswer::capped(rows, max_rows)
    }
}

/// The global dev hook's `on_memory_allocated` seam: this process made
/// the bytes, so the exit-time snapshot may carry them. `region` names
/// the record the run's `VirtualQuery` answers for the region (issue #78,
/// roadmap R8g); traffic naming no region the region table knows — a heap
/// block, a C runtime allocation — passes `None`. `field_map` names the
/// region's layout descriptors beside the record, empty for a region
/// nobody laid out (issue #100, roadmap R11a).
pub fn track_alloc(
    address: u64,
    size: u64,
    source: &str,
    region: Option<rine_types::dev_hooks::MemoryRegionTelemetry>,
    field_map: Vec<rine_types::dev_hooks::FieldMapDescriptor>,
) {
    active_store().track(address, size, source, true, region, field_map);
}

/// The global dev hook's `on_memory_freed` seam.
fn track_free(address: u64) {
    active_store().free(address, true);
}

/// Fold one row the session relays from the x86 helper runtime (issue
/// #72, roadmap R8a) into the relaying session's store (issue #90,
/// roadmap R10c): the helper owns the region behind a memory row and the
/// object behind a handle row, so the rows answer queries but join no
/// snapshot, and their lane keeps the helper's values separate from the
/// launcher's (issue #74, roadmap R8c).
pub fn fold_relayed_event(session: &SessionState, event: &DevEvent) {
    store_for(session).fold_relayed(event);
}

impl ProviderStore {
    /// Fold one relayed event into the relayed lane of every table, the
    /// session's store already decided by [`fold_relayed_event`]
    /// (its own issue #90 lane keying lives inside each table).
    fn fold_relayed(&self, event: &DevEvent) {
        match event {
            DevEvent::MemoryAllocated {
                address,
                size,
                source,
                region,
                field_map,
            } => self.track(
                *address,
                *size,
                source,
                false,
                *region,
                field_map.clone(),
            ),
            DevEvent::MemoryFreed { address, .. } => self.free(*address, false),
            DevEvent::HandleCreated {
                handle,
                kind,
                detail,
            } => self.track_handle(*handle, kind, detail, false),
            DevEvent::HandleClosed { handle } => self.close_handle(*handle, false),
            DevEvent::ThreadCreated {
                handle,
                thread_id,
                entry_point,
            } => self.track_thread(*handle, *thread_id, *entry_point, false),
            DevEvent::ThreadExited {
                thread_id,
                exit_code,
            } => self.note_thread_exit(*thread_id, *exit_code, false),
            DevEvent::ChildExited { pid, exit_code } => {
                self.note_child_exit(*pid, *exit_code, false)
            }
            DevEvent::TlsAllocated { index } => self.track_tls(*index, false),
            DevEvent::TlsFreed { index } => self.free_tls(*index, false),
            DevEvent::ObjectSelected { dc, object } => self.select_object(*dc, *object, false),
            _ => {}
        }
    }
}

/// Answer the region-map query from the session's own rows: the live rows
/// that session's run has, ordered by base address and capped at the
/// query's declared row budget, with the cap named beside them (issue
/// #90, roadmap R10c). Guest memory bytes never ride the answer.
pub fn region_map_answer(session: &SessionState, max_rows: usize) -> RegionMapAnswer {
    store_for(session).region_map_answer(max_rows)
}

/// One live handle of the run's kernel-object handle space, as the run's
/// handle-created/closed traffic recorded it (issue #74, roadmap R8c).
#[derive(Debug, Clone)]
struct TrackedHandle {
    handle: i64,
    kind: String,
    detail: String,
}

impl ProviderStore {
    /// Fold one handle-created into its lane's half of the table: the kind
    /// names the handle space the object came from, and the detail is the
    /// free text that traffic spelled beside it. A `CreateProcess` child
    /// names its host pid in the detail's `pid=` contract — and every
    /// other handle leaves the detail's rest as free text — so the fold
    /// also lands a child row when a `Process` handle spells one (issue
    /// #75, roadmap R8d). A `Window` handle's detail is the JSON contract
    /// user32's create site spells, so the same traffic also lands a
    /// window row (issue #79, roadmap R8h), and every `Gdi*` object kind
    /// lands a GDI object row.
    fn track_handle(&self, handle: i64, kind: &str, detail: &str, host_local: bool) {
        self.handles.lock().unwrap().insert(
            (host_local, handle),
            TrackedHandle {
                handle,
                kind: kind.to_owned(),
                detail: detail.to_owned(),
            },
        );
        if kind == "Process"
            && let Some(pid) = child_pid_from_detail(detail)
        {
            self.children.lock().unwrap().insert(
                (host_local, handle),
                ChildRow {
                    pid,
                    handle,
                    exit_code: None,
                },
            );
        }
        if kind == "Window" {
            self.track_window(handle, detail, host_local);
        }
        if is_gdi_object_kind(kind) {
            self.track_gdi_object(handle, kind, host_local);
        }
    }

    /// Drop one handle from its lane's half of the table as its close
    /// arrives; the close drops the child row it keyed, too, once the run
    /// closes the child handle it was handed. A closed window leaves its
    /// window row, and a closed GDI object leaves its object row — beside
    /// the selections a closed device context no longer holds (issue #79,
    /// roadmap R8h).
    fn close_handle(&self, handle: i64, host_local: bool) {
        self.handles.lock().unwrap().remove(&(host_local, handle));
        self.children.lock().unwrap().remove(&(host_local, handle));
        self.windows.lock().unwrap().remove(&(host_local, handle));
        self.gdi_objects
            .lock()
            .unwrap()
            .remove(&(host_local, handle));
        self.clear_selections_held_by(handle, host_local);
    }

    /// Answer the handle-table query: every live handle, ordered by handle
    /// value and capped at the query's declared row budget, with the cap
    /// named beside them (issue #74, roadmap R8c).
    fn handle_table_answer(&self, max_rows: usize) -> HandleTableAnswer {
        let rows = self
            .handles
            .lock()
            .unwrap()
            .values()
            .map(|entry| HandleRow {
                handle: entry.handle,
                kind: entry.kind.clone(),
                detail: entry.detail.clone(),
            })
            .collect();
        HandleTableAnswer::capped(rows, max_rows)
    }
}

/// The host pid a `CreateProcess` handle-created detail spells, or `None`
/// when the free text names no pid contract.
fn child_pid_from_detail(detail: &str) -> Option<u32> {
    let pid = detail.strip_prefix("pid=")?.split(',').next()?;
    pid.parse().ok()
}

/// Answer the handle-table query from the session's own rows: every live
/// handle that session's run has, ordered by handle value and capped at
/// the query's declared row budget, with the cap named beside them (issue
/// #74, roadmap R8c; issue #90, roadmap R10c).
pub fn handle_table_answer(session: &SessionState, max_rows: usize) -> HandleTableAnswer {
    store_for(session).handle_table_answer(max_rows)
}

/// One live window of the run, as the run's window-handle traffic recorded
/// it (issue #79, roadmap R8h): the class and title the create detail
/// spelled, and the parent or owner link it spelled beside them.
#[derive(Debug, Clone)]
struct TrackedWindow {
    hwnd: i64,
    class_name: String,
    title: String,
    parent: Option<i64>,
}

impl ProviderStore {
    /// Fold one `Window` handle-created into its lane's half of the table,
    /// reading the class, title and parent link out of the JSON contract
    /// user32's create site spells. Traffic that names no contract — a
    /// handle whose detail the runtime spelled some other way — folds no
    /// row: the windows answer only lists windows the run really created.
    fn track_window(&self, handle: i64, detail: &str, host_local: bool) {
        let Ok(parsed) = serde_json::from_str::<serde_json::Value>(detail) else {
            return;
        };
        let Some(class_name) = parsed.get("class_name").and_then(|value| value.as_str()) else {
            return;
        };
        let title = parsed
            .get("title")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        let parent = match parsed.get("parent").and_then(|value| value.as_i64()) {
            Some(0) | None => None,
            Some(parent) => Some(parent),
        };
        self.windows.lock().unwrap().insert(
            (host_local, handle),
            TrackedWindow {
                hwnd: handle,
                class_name: class_name.to_owned(),
                title: title.to_owned(),
                parent,
            },
        );
    }

    /// Answer the windows query: every live window the run created, with
    /// its class, title and parent link, ordered by HWND value and capped
    /// at the query's declared row budget, with the cap named beside them
    /// (issue #79, roadmap R8h).
    fn windows_answer(&self, max_rows: usize) -> WindowsAnswer {
        let rows = self
            .windows
            .lock()
            .unwrap()
            .values()
            .map(|window| WindowRow {
                hwnd: window.hwnd,
                class_name: window.class_name.clone(),
                title: window.title.clone(),
                parent: window.parent,
            })
            .collect();
        WindowsAnswer::capped(rows, max_rows)
    }
}

/// The GDI object kinds the run's gdi32 image reports: a device context is
/// a selector, not an object, so its `GdiDc`/`WindowDc` traffic names no
/// object row (issue #79, roadmap R8h).
fn is_gdi_object_kind(kind: &str) -> bool {
    matches!(
        kind,
        "GdiBitmap" | "GdiBrush" | "GdiPen" | "GdiFont" | "GdiStockObject"
    )
}

/// One live GDI object of the run, as the run's GDI handle traffic recorded
/// it, beside the device context that selects it (issue #79, roadmap R8h).
#[derive(Debug, Clone)]
struct TrackedGdiObject {
    handle: i64,
    kind: String,
    selected_by: Option<i64>,
}

impl ProviderStore {
    /// Fold one GDI object handle-created into its lane's half of the
    /// table, unselected until a device context selects it.
    fn track_gdi_object(&self, handle: i64, kind: &str, host_local: bool) {
        self.gdi_objects.lock().unwrap().insert(
            (host_local, handle),
            TrackedGdiObject {
                handle,
                kind: kind.to_owned(),
                selected_by: None,
            },
        );
    }

    /// Fold one `SelectObject` into its lane's half of the table: the
    /// object row answers with the device context that now selects it, and
    /// the object the same device context selected in that slot before
    /// gives up its row (issue #79, roadmap R8h). Traffic naming an object
    /// the lane never created folds nothing: the object row is what a
    /// selection attaches to.
    fn select_object(&self, dc: i64, object: i64, host_local: bool) {
        let mut table = self.gdi_objects.lock().unwrap();
        let kind = match table.get(&(host_local, object)) {
            Some(row) => row.kind.clone(),
            None => return,
        };
        let stale: Vec<i64> = table
            .iter()
            .filter(|((lane, _handle), row)| {
                *lane == host_local && row.kind == kind && row.selected_by == Some(dc)
            })
            .map(|((_, handle), _)| *handle)
            .collect();
        for handle in stale {
            if let Some(row) = table.get_mut(&(host_local, handle)) {
                row.selected_by = None;
            }
        }
        if let Some(row) = table.get_mut(&(host_local, object)) {
            row.selected_by = Some(dc);
        }
    }

    /// A closed device context stops selecting whatever it held (issue #79,
    /// roadmap R8h). A closed object reaches here too, and its row is
    /// already gone, so nothing it named answers.
    fn clear_selections_held_by(&self, dc: i64, host_local: bool) {
        for (_, row) in self
            .gdi_objects
            .lock()
            .unwrap()
            .iter_mut()
            .filter(|((lane, _), row)| *lane == host_local && row.selected_by == Some(dc))
        {
            row.selected_by = None;
        }
    }

    /// Answer the GDI objects query: every live GDI object the run
    /// created, by kind, beside the device context that selects it,
    /// ordered by handle value and capped at the query's declared row
    /// budget, with the cap named beside them (issue #79, roadmap R8h).
    fn gdi_objects_answer(&self, max_rows: usize) -> GdiObjectsAnswer {
        let rows = self
            .gdi_objects
            .lock()
            .unwrap()
            .values()
            .map(|object| GdiObjectRow {
                handle: object.handle,
                kind: object.kind.clone(),
                selected_by: object.selected_by,
            })
            .collect();
        GdiObjectsAnswer::capped(rows, max_rows)
    }
}

/// Answer the windows query from the session's own rows: every live
/// window that session's run created, with its class, title and parent
/// link, ordered by HWND value and capped at the query's declared row
/// budget, with the cap named beside them (issue #79, roadmap R8h; issue
/// #90, roadmap R10c).
pub fn windows_answer(session: &SessionState, max_rows: usize) -> WindowsAnswer {
    store_for(session).windows_answer(max_rows)
}

/// Answer the GDI objects query from the session's own rows: every live
/// GDI object that session's run created, by kind, beside the device
/// context that selects it, ordered by handle value and capped at the
/// query's declared row budget, with the cap named beside them (issue
/// #79, roadmap R8h; issue #90, roadmap R10c).
pub fn gdi_objects_answer(session: &SessionState, max_rows: usize) -> GdiObjectsAnswer {
    store_for(session).gdi_objects_answer(max_rows)
}

impl ProviderStore {
    /// Fold one thread-created into its lane's half of the table. The main
    /// thread arrives with the `CreateThread` seam's no handle (-2): the
    /// row still enumerates, naming no handle a consumer could ask the
    /// handle table about.
    fn track_thread(&self, handle: i64, thread_id: u32, entry_point: u64, host_local: bool) {
        self.threads.lock().unwrap().insert(
            (host_local, thread_id),
            ThreadRow {
                thread_id,
                handle,
                entry_point,
                exit_code: None,
            },
        );
    }

    /// Stamp the exit code the thread-exited traffic names onto its lane's
    /// row. Traffic naming a thread the run never created stamps no row:
    /// the thread-created row is what joins threads answers to `ApiCall`
    /// rows.
    fn note_thread_exit(&self, thread_id: u32, exit_code: u32, host_local: bool) {
        if let Some(row) = self
            .threads
            .lock()
            .unwrap()
            .get_mut(&(host_local, thread_id))
        {
            row.exit_code = Some(exit_code);
        }
    }

    /// Answer the threads query: every thread the run made, its exit code
    /// once it has one, ordered by thread id and capped at the query's
    /// declared row budget, with the cap named beside them (issue #75,
    /// roadmap R8d).
    fn threads_answer(&self, max_rows: usize) -> ThreadsAnswer {
        let rows = self.threads.lock().unwrap().values().cloned().collect();
        ThreadsAnswer::capped(rows, max_rows)
    }

    /// Stamp the exit code the child-exited traffic names onto its lane's
    /// rows: `reap_child` names one pid, and both child handles answer
    /// with it. A host pid a lane recycles while an older child's handles
    /// still answer would stamp both children's rows: the contract names
    /// the pid, not the handle, and a lane reaps only its own children.
    fn note_child_exit(&self, pid: u32, exit_code: u32, host_local: bool) {
        for (_, child) in self
            .children
            .lock()
            .unwrap()
            .iter_mut()
            .filter(|((lane, _), row)| *lane == host_local && row.pid == pid)
        {
            child.exit_code = Some(exit_code);
        }
    }

    /// Answer the children query: every live child handle the run was
    /// handed, its exit code once the child has one, ordered by handle
    /// value and capped at the query's declared row budget, with the cap
    /// named beside them (issue #75, roadmap R8d).
    fn children_answer(&self, max_rows: usize) -> ChildrenAnswer {
        let rows = self.children.lock().unwrap().values().cloned().collect();
        ChildrenAnswer::capped(rows, max_rows)
    }
}

/// Answer the threads query from the session's own rows: every thread
/// that session's run made, its exit code once it has one, ordered by
/// thread id and capped at the query's declared row budget, with the cap
/// named beside them (issue #75, roadmap R8d; issue #90, roadmap R10c).
/// The threads table, keyed by (host-local, thread id), holds the run's
/// thread rows as the run's thread-created/thread-exited traffic records
/// them: the ids are the OS numbers the thread answers `GetCurrentThreadId`
/// with and the `ApiCall` rows stamp beside their rows. A thread never
/// closes its own row: the exit code lands on the row the moment the
/// thread-exited traffic names it, and the row answers on.
pub fn threads_answer(session: &SessionState, max_rows: usize) -> ThreadsAnswer {
    store_for(session).threads_answer(max_rows)
}

/// Answer the children query from the session's own rows: every live child
/// handle that session's run was handed, its exit code once the child has
/// one, ordered by handle value and capped at the query's declared row
/// budget, with the cap named beside them (issue #75, roadmap R8d; issue
/// #90, roadmap R10c). The children table, keyed by (host-local, handle),
/// holds the run's child rows as the run's `CreateProcess` handle-created
/// traffic records them: the host pid the handle detail spelled, and the
/// exit code once `reap_child` streamed one. `CreateProcess` hands out two
/// process-shaped handles per child, and a handle value is a small number
/// both lanes and processes reuse. So the fold keeps the lanes separate
/// (issue #74, roadmap R8c), and closes drop one child handle without
/// hiding a sibling.
pub fn children_answer(session: &SessionState, max_rows: usize) -> ChildrenAnswer {
    store_for(session).children_answer(max_rows)
}

impl ProviderStore {
    /// Fold one `TlsAlloc` into its lane's half of the table: the index is
    /// the number `TlsAlloc` returned, and the traffic it lands on
    /// allocates no other state. The traffic's own `on_tls_allocated`
    /// seam names the lane that made the call, so the row needs no detail
    /// beside the index.
    fn track_tls(&self, index: u32, host_local: bool) {
        self.tls_slots.lock().unwrap().insert((host_local, index));
    }

    /// Drop one slot from its lane's half of the table as its free
    /// arrives. A free traffic names for a slot the lane never allocated
    /// drops nothing.
    fn free_tls(&self, index: u32, host_local: bool) {
        self.tls_slots.lock().unwrap().remove(&(host_local, index));
    }

    /// Answer the TLS slots query: every live slot index the run allocated
    /// and has not freed, ordered by index and capped at the query's
    /// declared row budget, with the cap named beside them (issue #77,
    /// roadmap R8f). A slot live in both lanes answers once — the row
    /// names no lane.
    fn tls_slots_answer(&self, max_rows: usize) -> TlsSlotsAnswer {
        let mut rows: Vec<TlsRow> = self
            .tls_slots
            .lock()
            .unwrap()
            .iter()
            .map(|&(_, index)| TlsRow { index })
            .collect();
        rows.sort_unstable_by_key(|row| row.index);
        rows.dedup_by_key(|row| row.index);
        TlsSlotsAnswer::capped(rows, max_rows)
    }

    /// Record the fake blocks the threading layer just installed, beside
    /// each other, at the install site that wrote the block's self-pointer
    /// and its block pointer (issue #77, roadmap R8f). A runtime installs
    /// one pair per run; the record keeps the pair a consumer can read
    /// whole.
    fn record_fake_blocks(&self, teb: u64, peb: u64) {
        *self.fake_blocks.lock().unwrap() = Some(FakeBlocks { teb, peb });
    }

    /// Answer the fake TEB/PEB query: the two block scalars this runtime
    /// installed, or nothing when the threading layer never installed its
    /// blocks (issue #77, roadmap R8f). Guest memory bytes never ride the
    /// answer — the answer names the two bases, and a consumer who wants
    /// the block's shape already knows how to read one.
    fn teb_peb_answer(&self) -> TebPebAnswer {
        let blocks = *self.fake_blocks.lock().unwrap();
        TebPebAnswer {
            format: TebPebAnswer::FORMAT.to_owned(),
            teb: blocks.map(|blocks| blocks.teb),
            peb: blocks.map(|blocks| blocks.peb),
        }
    }
}

/// The TLS table holds the indices that session's run allocated and has
/// not freed (issue #77, roadmap R8f), keyed by (host-local, index): the
/// launcher and the x86 helper each own a slot table whose low indices are
/// the same small numbers, and a free in one lane must never drop the
/// other lane's slot it lands on.
pub fn tls_slots_answer(session: &SessionState, max_rows: usize) -> TlsSlotsAnswer {
    store_for(session).tls_slots_answer(max_rows)
}

/// Answer the fake TEB/PEB query from the session's own record: the two
/// block scalars that session's runtime installed, or nothing when the
/// threading layer never installed its blocks (issue #77, roadmap R8f;
/// issue #90, roadmap R10c).
pub fn teb_peb_answer(session: &SessionState) -> TebPebAnswer {
    store_for(session).teb_peb_answer()
}

/// The run's fake thread block and the block it points at, as the
/// threading layer's install sites left them (issue #77, roadmap R8f): the
/// bases a guest's segment-based reads land on. The blocks are plain
/// allocations that never fire the dev hook's alloc/free seams — the
/// threading layer allocates them for its own bookkeeping, so no region
/// row answers them and no traffic folds them. The install site records
/// the pair into the store the running session owns: the launcher records
/// its run's blocks in its session's store, and the x86 helper records its
/// guest's blocks in the store its own run installed, where that runtime's
/// bridge answers them.
pub fn track_fake_blocks(teb: u64, peb: u64) {
    active_store().record_fake_blocks(teb, peb);
}

/// The scalars of the fake thread block and of the block it points at.
#[derive(Debug, Clone, Copy)]
struct FakeBlocks {
    teb: u64,
    peb: u64,
}

#[derive(Debug, serde::Serialize)]
struct SnapshotRegion {
    address: u64,
    size: u64,
    source: String,
    /// The region record the alloc traffic carried beside the bytes
    /// (issue #78, roadmap R8g): the same fields the region-map answer's
    /// rows grew, and `null` for a region the region table never heard
    /// of.
    protect: Option<u32>,
    state: Option<u32>,
    region_type: Option<u32>,
    allocation_base: Option<u64>,
    /// The region's *field map* rows (issue #100, roadmap R11a): the
    /// `{name, offset, size}` descriptors naming the region's known
    /// layout, offsets region-relative, so the dashboard's hex viewer
    /// names them beside the grid. The field is additive and default-
    /// empty — a manifest an older build wrote still parses, and the
    /// format string stays `rine-memory-snapshot-v1`. A region nobody
    /// laid out names an empty list, and no guest byte rides a row.
    field_map: Vec<rine_types::dev_hooks::FieldMapDescriptor>,
    file_offset: u64,
}

#[derive(Debug, serde::Serialize)]
struct SnapshotManifest {
    format: String,
    pid: u32,
    created_unix_ms: u128,
    region_count: usize,
    total_bytes: u64,
    regions: Vec<SnapshotRegion>,
}

impl ProviderStore {
    /// Write the exit-time memory snapshot from the session's store. The
    /// manifest keeps its fields; only regions this process's bytes back
    /// leave through the snapshot binary.
    fn write_snapshot_files(&self) -> Option<(String, String, usize, u64)> {
        let regions: Vec<TrackedMemoryRegion> = {
            let guard = self.regions.lock().ok()?;
            let mut items = guard
                .values()
                .filter(|region| region.host_local)
                .cloned()
                .collect::<Vec<_>>();
            items.sort_by_key(|r| r.address);
            items
        };

        if regions.is_empty() {
            return None;
        }

        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_millis();
        let pid = std::process::id();
        // One sequence per write in a process: a timestamp to the
        // millisecond can repeat if two writers race, and the writer
        // behind a snapshot test is the same process as every other.
        let seq = SNAPSHOT_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
        let out_dir =
            std::env::temp_dir().join(format!("rine-memory-snapshot-{pid}-{ts}-{seq}"));
        std::fs::create_dir_all(&out_dir).ok()?;

        let bin_path = out_dir.join("snapshot.bin");
        let json_path = out_dir.join("snapshot.json");

        let mut bin_file = std::fs::File::create(&bin_path).ok()?;
        let mut manifest_regions = Vec::with_capacity(regions.len());
        let mut offset = 0u64;

        for region in regions {
            if region.size == 0 {
                continue;
            }

            let size = region.size as usize;
            // SAFETY: The store keys only successful allocations, and a
            // free removes a region the moment its bytes go
            // away, so every live row here names bytes this process mapped
            // and has not released: the pointer is valid for `size` bytes.
            // Rows relayed from the x86 helper keep their bytes in that
            // child process and never reach this lane, its `host_local`
            // flag false.
            let bytes = unsafe { std::slice::from_raw_parts(region.address as *const u8, size) };
            if bin_file.write_all(bytes).is_err() {
                continue;
            }

            manifest_regions.push(SnapshotRegion {
                address: region.address,
                size: region.size,
                source: region.source,
                protect: region.protect,
                state: region.state,
                region_type: region.region_type,
                allocation_base: region.allocation_base,
                field_map: region.field_map,
                file_offset: offset,
            });
            offset = offset.saturating_add(region.size);
        }

        if manifest_regions.is_empty() {
            return None;
        }

        let manifest = SnapshotManifest {
            format: "rine-memory-snapshot-v1".to_owned(),
            pid,
            created_unix_ms: ts,
            region_count: manifest_regions.len(),
            total_bytes: offset,
            regions: manifest_regions,
        };

        let json = serde_json::to_vec_pretty(&manifest).ok()?;
        std::fs::write(&json_path, json).ok()?;

        Some((
            json_path.to_string_lossy().into_owned(),
            bin_path.to_string_lossy().into_owned(),
            manifest.region_count,
            manifest.total_bytes,
        ))
    }
}

/// Land the `MemorySnapshotReady` row the exit seam streams, writing the
/// snapshot files from the running session's store first.
fn emit_memory_snapshot_ready(sink: &dyn DevEventSink) {
    if let Some((json_path, bin_path, region_count, total_bytes)) =
        active_store().write_snapshot_files()
    {
        sink.send_event(DevEvent::MemorySnapshotReady {
            json_path,
            bin_path,
            region_count,
            total_bytes,
        });
    }
}

/// The observer the dev channel installs beside the sinks: it folds the
/// global dev hook's alloc/free traffic into the running session's
/// provider store, and the exit seam writes the snapshot from that store
/// (issue #90, roadmap R10c).
pub struct SnapshotObserver;

impl DevBridgeObserver for SnapshotObserver {
    fn on_handle_created(&self, _sink: &dyn DevEventSink, handle: i64, kind: &str, detail: &str) {
        active_store().track_handle(handle, kind, detail, true);
    }

    fn on_handle_closed(&self, _sink: &dyn DevEventSink, handle: i64) {
        active_store().close_handle(handle, true);
    }

    fn on_thread_created(
        &self,
        _sink: &dyn DevEventSink,
        handle: i64,
        thread_id: u32,
        entry_point: u64,
    ) {
        active_store().track_thread(handle, thread_id, entry_point, true);
    }

    fn on_thread_exited(&self, _sink: &dyn DevEventSink, thread_id: u32, exit_code: u32) {
        active_store().note_thread_exit(thread_id, exit_code, true);
    }

    fn on_child_exited(&self, _sink: &dyn DevEventSink, pid: u32, exit_code: u32) {
        active_store().note_child_exit(pid, exit_code, true);
    }

    fn on_tls_allocated(&self, _sink: &dyn DevEventSink, index: u32) {
        active_store().track_tls(index, true);
    }

    fn on_tls_freed(&self, _sink: &dyn DevEventSink, index: u32) {
        active_store().free_tls(index, true);
    }

    fn on_object_selected(&self, _sink: &dyn DevEventSink, dc: i64, object: i64) {
        active_store().select_object(dc, object, true);
    }

    fn on_memory_allocated(
        &self,
        _sink: &dyn DevEventSink,
        address: u64,
        size: u64,
        source: &str,
        region: Option<rine_types::dev_hooks::MemoryRegionTelemetry>,
    ) {
        track_alloc(address, size, source, region, Vec::new());
    }

    fn on_memory_freed(
        &self,
        _sink: &dyn DevEventSink,
        address: u64,
        _size: u64,
        _source: &str,
        _region: Option<rine_types::dev_hooks::MemoryRegionTelemetry>,
    ) {
        track_free(address);
    }

    fn on_process_exiting(&self, sink: &dyn DevEventSink, _exit_code: i32) {
        emit_memory_snapshot_ready(sink);
    }
}

/// The fallback exit lane: the run reaches this when the guest's entry
/// point returned instead of calling `ExitProcess` through the dev hook.
pub fn emit_snapshot_at_exit(sink: &dyn DevEventSink) {
    emit_memory_snapshot_ready(sink);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DevBridgeObserver, SnapshotObserver};
    use std::sync::Arc;

    /// A sink the observer seams land on: these tests watch the fold, not
    /// the streaming.
    struct QuietSink;

    impl DevEventSink for QuietSink {
        fn send_event(&self, _event: DevEvent) {}
    }

    #[test]
    fn two_session_bundles_answer_their_own_provider_rows() {
        // Issue #90 (roadmap R10c): the rows key to the session that owns
        // the run, and the provider cell lives in the bundle — two states
        // constructed directly, no shared statics, the GdiState precedent.
        let first = SessionState::new();
        let second = SessionState::new();

        store_for(&first).track_handle(0x7400_00FE, "Event", "manual-reset", true);
        let live = store_for(&first).handle_table_answer(usize::MAX);
        assert_eq!(
            live.rows.len(),
            1,
            "the first bundle answers the row its run folded"
        );
        let other = store_for(&second).handle_table_answer(usize::MAX);
        assert!(
            other.rows.is_empty(),
            "the bundle next to it answers none of the run's rows"
        );
    }

    #[test]
    fn the_snapshot_observer_folds_the_rows_into_the_installed_session() {
        // Issue #90 (roadmap R10c): the dev-hook observer's host-lane
        // folds land in the bundle the run installed, where that session's
        // typed queries answer them.
        let bundle = Arc::new(SessionState::new());
        rine_types::session_state::install_session_state(&bundle);
        SnapshotObserver.on_handle_created(&QuietSink, 0x7400_00FF, "Event", "manual-reset");
        let live = store_for(&bundle).handle_table_answer(usize::MAX);
        rine_types::session_state::uninstall_session_state_if(&bundle);
        assert_eq!(
            live.rows.len(),
            1,
            "the observer folded the traffic into the installed session"
        );
        assert_eq!(live.rows[0].handle, 0x7400_00FF);
    }

    #[test]
    fn the_handle_fold_keeps_an_open_handle_as_a_state_and_drops_a_closed_one() {
        let store = ProviderStore::default();
        store.track_handle(0x7400_0001, "Event", "manual-reset", true);
        let live = store.handle_table_answer(usize::MAX);
        assert!(
            live.rows.iter().any(|row| row.handle == 0x7400_0001
                && row.kind == "Event"
                && row.detail == "manual-reset"),
            "the open handle answers as a live row naming its kind and detail"
        );

        store.close_handle(0x7400_0001, true);
        let live = store.handle_table_answer(usize::MAX);
        assert!(
            !live.rows.iter().any(|row| row.handle == 0x7400_0001),
            "the fold drops the handle the moment its close arrives"
        );
    }

    #[test]
    fn a_relayed_close_drops_only_the_relayed_lane_of_a_shared_handle_value() {
        let store = ProviderStore::default();
        store.track_handle(0x7400_0002, "Event", "manual-reset", true);
        store.fold_relayed(&DevEvent::HandleCreated {
            handle: 0x7400_0002,
            kind: "Mutex".to_owned(),
            detail: "(unnamed)".to_owned(),
        });
        store.fold_relayed(&DevEvent::HandleClosed {
            handle: 0x7400_0002,
        });

        let live = store.handle_table_answer(usize::MAX);
        let rows: Vec<&HandleRow> = live
            .rows
            .iter()
            .filter(|row| row.handle == 0x7400_0002)
            .collect();
        assert_eq!(rows.len(), 1, "the relayed close kept the host lane's row");
        assert_eq!(rows[0].kind, "Event", "and the surviving row is the host's");
    }

    #[test]
    fn relayed_handle_rows_answer_the_query_beside_the_host_rows() {
        let store = ProviderStore::default();
        store.fold_relayed(&DevEvent::HandleCreated {
            handle: 0x7400_0003,
            kind: "Thread".to_owned(),
            detail: "tid=7".to_owned(),
        });
        let live = store.handle_table_answer(usize::MAX);
        assert!(
            live.rows.iter().any(|row| row.handle == 0x7400_0003
                && row.kind == "Thread"
                && row.detail == "tid=7"),
            "a relayed handle answers as a live row too"
        );

        store.fold_relayed(&DevEvent::HandleClosed {
            handle: 0x7400_0003,
        });
        let live = store.handle_table_answer(usize::MAX);
        assert!(
            !live.rows.iter().any(|row| row.handle == 0x7400_0003),
            "the relayed close drops only the relayed row"
        );
    }

    #[test]
    fn the_threads_fold_keeps_rows_and_stamps_exit_codes_as_threads_exit() {
        let store = ProviderStore::default();
        store.track_thread(0x7400_0010, 1234, 0x1400, true);
        let live = store.threads_answer(usize::MAX);
        assert!(
            live.rows.iter().any(|row| row.thread_id == 1234
                && row.handle == 0x7400_0010
                && row.entry_point == 0x1400
                && row.exit_code.is_none()),
            "a live thread answers with its id, handle and entry point"
        );

        store.note_thread_exit(1234, 7, true);
        let live = store.threads_answer(usize::MAX);
        assert!(
            live.rows
                .iter()
                .any(|row| row.thread_id == 1234 && row.exit_code == Some(7)),
            "the fold stamps the exit code the moment the thread exits"
        );
    }

    #[test]
    fn thread_exit_traffic_for_an_unknown_thread_answers_no_row() {
        let store = ProviderStore::default();
        let before = store.threads_answer(usize::MAX);
        store.note_thread_exit(9_999, 0, true);
        let after = store.threads_answer(usize::MAX);
        assert_eq!(
            after.total_rows, before.total_rows,
            "a thread nobody created answers as no row"
        );
    }

    #[test]
    fn create_process_handle_traffic_folds_children_and_their_exit_codes_land() {
        let store = ProviderStore::default();
        store.track_handle(0x7400_0020, "Process", "pid=1234, exe=guest.exe", true);
        store.track_handle(
            0x7400_0021,
            "Process",
            "pid=1234, primary thread handle",
            true,
        );
        let live = store.children_answer(usize::MAX);
        assert_eq!(
            live.rows
                .iter()
                .filter(|row| row.pid == 1234 && row.exit_code.is_none())
                .count(),
            2,
            "both handles the child was handed answer with the pid the detail spelled"
        );

        store.note_child_exit(1234, 42, true);
        let live = store.children_answer(usize::MAX);
        assert!(
            live.rows
                .iter()
                .filter(|row| row.pid == 1234)
                .all(|row| row.exit_code == Some(42)),
            "the reaped child's exit code lands on every child handle's row"
        );

        store.close_handle(0x7400_0020, true);
        let live = store.children_answer(usize::MAX);
        assert!(
            live.rows
                .iter()
                .any(|row| row.handle == 0x7400_0021 && row.exit_code == Some(42)),
            "closing one child handle drops only that handle's row"
        );
        assert!(
            !live.rows.iter().any(|row| row.handle == 0x7400_0020),
            "and the closed child handle is gone"
        );
    }

    #[test]
    fn a_child_handle_without_a_pid_contract_answers_no_child() {
        let store = ProviderStore::default();
        store.track_handle(0x7400_0022, "Process", "current process", true);
        store.track_handle(0x7400_0023, "Thread", "tid=7", true);
        let live = store.children_answer(usize::MAX);
        assert!(
            !live
                .rows
                .iter()
                .any(|row| row.handle == 0x7400_0022 || row.handle == 0x7400_0023),
            "handle traffic that names no pid contract folds no child row"
        );
    }

    #[test]
    fn a_relayed_child_exit_stamps_only_the_relayed_lane_of_a_shared_pid() {
        let store = ProviderStore::default();
        store.track_handle(0x7400_0024, "Process", "pid=4321, exe=g.exe", true);
        store.fold_relayed(&DevEvent::HandleCreated {
            handle: 0x7400_0024,
            kind: "Process".to_owned(),
            detail: "pid=4321, exe=g.exe".to_owned(),
        });
        store.fold_relayed(&DevEvent::ChildExited {
            pid: 4321,
            exit_code: 42,
        });

        let live = store.children_answer(usize::MAX);
        let rows: Vec<&rine_channel::ChildRow> = live
            .rows
            .iter()
            .filter(|row| row.handle == 0x7400_0024)
            .collect();
        assert_eq!(rows.len(), 2, "both lanes answer the shared handle value");
        assert!(
            rows.iter().any(|row| row.exit_code == Some(42))
                && rows.iter().any(|row| row.exit_code.is_none()),
            "the relayed exit stamps the relayed lane beside the host's own child"
        );
    }

    #[test]
    fn the_tls_slots_fold_keeps_an_allocated_slot_and_drops_a_freed_one() {
        let store = ProviderStore::default();
        store.track_tls(0x4100_0001, true);
        let live = store.tls_slots_answer(usize::MAX);
        assert!(
            live.rows.iter().any(|row| row.index == 0x4100_0001),
            "the allocated slot shows up as a live row with its index"
        );

        store.free_tls(0x4100_0001, true);
        let live = store.tls_slots_answer(usize::MAX);
        assert!(
            !live.rows.iter().any(|row| row.index == 0x4100_0001),
            "the free drops the slot from the answer"
        );
    }

    #[test]
    fn a_relayed_tls_free_drops_only_the_relayed_lane_of_a_shared_index() {
        let store = ProviderStore::default();
        store.track_tls(0x4100_0002, true);
        store.fold_relayed(&DevEvent::TlsAllocated { index: 0x4100_0002 });
        store.fold_relayed(&DevEvent::TlsFreed { index: 0x4100_0002 });

        let live = store.tls_slots_answer(usize::MAX);
        let rows: Vec<&TlsRow> = live
            .rows
            .iter()
            .filter(|row| row.index == 0x4100_0002)
            .collect();
        assert_eq!(
            rows.len(),
            1,
            "the host slot survives the relayed free and is listed once"
        );
    }

    #[test]
    fn relayed_tls_rows_answer_the_query_beside_the_host_rows() {
        let store = ProviderStore::default();
        store.fold_relayed(&DevEvent::TlsAllocated { index: 0x4100_0003 });
        let live = store.tls_slots_answer(usize::MAX);
        assert!(
            live.rows.iter().any(|row| row.index == 0x4100_0003),
            "the relayed slot shows up as a live row too"
        );

        store.fold_relayed(&DevEvent::TlsFreed { index: 0x4100_0003 });
        let live = store.tls_slots_answer(usize::MAX);
        assert!(
            !live.rows.iter().any(|row| row.index == 0x4100_0003),
            "the relayed free drops the relayed slot"
        );
    }

    #[test]
    fn a_tls_free_for_an_unallocated_index_drops_nothing() {
        let store = ProviderStore::default();
        store.free_tls(0x4100_0009, true);
        let live = store.tls_slots_answer(usize::MAX);
        assert!(
            !live.rows.iter().any(|row| row.index == 0x4100_0009),
            "a free of a slot nobody allocated changes nothing"
        );
    }

    #[test]
    fn the_tls_answer_orders_its_rows_by_index() {
        let store = ProviderStore::default();
        store.track_tls(0x4100_0005, true);
        store.track_tls(0x4100_0004, true);
        let live = store.tls_slots_answer(usize::MAX);
        let ours: Vec<u32> = live
            .rows
            .iter()
            .filter(|row| row.index == 0x4100_0004 || row.index == 0x4100_0005)
            .map(|row| row.index)
            .collect();
        assert_eq!(
            ours,
            vec![0x4100_0004, 0x4100_0005],
            "the rows sort by index whatever order the traffic arrived in"
        );
    }

    #[test]
    fn the_tls_answer_caps_at_the_query_budget_and_names_the_cap() {
        let store = ProviderStore::default();
        store.track_tls(0x4100_0006, true);
        let zero_budget = store.tls_slots_answer(0);
        assert!(
            zero_budget.rows.is_empty() && zero_budget.total_rows >= 1,
            "a zero budget returns no rows but still counts the total: {zero_budget:?}"
        );
    }

    #[test]
    fn the_region_fold_carries_the_record_the_alloc_traffic_named() {
        // Issue #78 (roadmap R8g): kernel32's VirtualAlloc traffic carries
        // the region record, and the answer row grows it so the answer and
        // a guest's own `VirtualQuery` agree on one record.
        let store = ProviderStore::default();
        // Real bytes, so the exit-time snapshot may read them too.
        let bytes = Box::into_raw(Box::new([0u8; 64]));
        let address = bytes as u64;
        let region = rine_types::dev_hooks::MemoryRegionTelemetry {
            protect: 0x40,
            state: 0x30_00,
            region_type: 0x2_0000,
            allocation_base: address,
        };
        store.track(address, 64, "VirtualAlloc", true, Some(region), Vec::new());
        let live = store.region_map_answer(usize::MAX);
        let row = live
            .rows
            .iter()
            .find(|row| row.source == "VirtualAlloc" && row.address == address)
            .expect("the virtual region answers as a live row");
        assert_eq!(row.protect, Some(0x40));
        assert_eq!(row.state, Some(0x30_00));
        assert_eq!(row.region_type, Some(0x2_0000));
        assert_eq!(row.allocation_base, Some(address));
        store.free(address, true);
        let _ = unsafe { Box::from_raw(bytes) };
    }

    #[test]
    fn traffic_for_a_region_the_region_table_never_had_answers_the_row_without_a_record() {
        // A heap block is not a region `VirtualQuery` answers: its row
        // keeps the record fields empty.
        let store = ProviderStore::default();
        let bytes = Box::into_raw(Box::new([0u8; 32]));
        let address = bytes as u64;
        store.track(address, 32, "HeapAlloc", true, None, Vec::new());
        let live = store.region_map_answer(usize::MAX);
        let row = live
            .rows
            .iter()
            .find(|row| row.address == address)
            .expect("the heap region answers as a live row");
        assert_eq!(
            (row.protect, row.state, row.region_type, row.allocation_base),
            (None, None, None, None)
        );
        store.free(address, true);
        let _ = unsafe { Box::from_raw(bytes) };
    }

    #[test]
    fn a_relayed_alloc_row_keeps_its_record_beside_the_host_lane_it_lands_next_to() {
        // The x86 helper's traffic carries records too: the relayed row
        // answers with them without disturbing the host row it shares an
        // address with.
        let store = ProviderStore::default();
        let bytes = Box::into_raw(Box::new([0u8; 16]));
        let address = bytes as u64;
        let host_region = rine_types::dev_hooks::MemoryRegionTelemetry {
            protect: 0x4,
            state: 0x30_00,
            region_type: 0x2_0000,
            allocation_base: address,
        };
        let relayed_region = rine_types::dev_hooks::MemoryRegionTelemetry {
            protect: 0x2,
            state: 0x30_00,
            region_type: 0x1_000000,
            allocation_base: address,
        };
        store.track(address, 16, "VirtualAlloc", true, Some(host_region), Vec::new());
        store.fold_relayed(&DevEvent::MemoryAllocated {
            address,
            size: 16,
            source: "VirtualAlloc".to_owned(),
            region: Some(relayed_region),
            field_map: Vec::new(),
        });

        let live = store.region_map_answer(usize::MAX);
        let rows: Vec<&rine_channel::RegionRow> = live
            .rows
            .iter()
            .filter(|row| row.address == address)
            .collect();
        assert!(
            rows.iter()
                .any(|row| row.protect == Some(0x2) && row.region_type == Some(0x1_000000))
                && rows
                    .iter()
                    .any(|row| row.protect == Some(0x4) && row.region_type == Some(0x2_0000)),
            "both lanes answer the shared address with their own record: {rows:?}"
        );

        store.fold_relayed(&DevEvent::MemoryFreed {
            address,
            size: 16,
            source: "VirtualFree".to_owned(),
            region: Some(relayed_region),
        });
        let live = store.region_map_answer(usize::MAX);
        let rows: Vec<&rine_channel::RegionRow> = live
            .rows
            .iter()
            .filter(|row| row.address == address)
            .collect();
        assert_eq!(rows.len(), 1, "the relayed free dropped only its lane");
        assert_eq!(rows[0].protect, Some(0x4));

        store.free(address, true);
        let _ = unsafe { Box::from_raw(bytes) };
    }

    #[test]
    fn the_exit_time_manifest_rows_carry_the_record_fields_the_store_holds() {
        // Issue #78 (roadmap R8g): the exit-time snapshot writes from the
        // provider's store, and its manifest rows grow the same fields.
        let store = ProviderStore::default();
        let with_record = Box::into_raw(Box::new([0u8; 4096])) as u64;
        let region = rine_types::dev_hooks::MemoryRegionTelemetry {
            protect: 0x4,
            state: 0x30_00,
            region_type: 0x2_0000,
            allocation_base: with_record,
        };
        store.track(with_record, 4096, "VirtualAlloc", true, Some(region), Vec::new());
        let without_record = Box::into_raw(Box::new([0u8; 8])) as u64;
        store.track(without_record, 8, "HeapAlloc", true, None, Vec::new());

        let (json_path, _bin_path, region_count, _total) = store
            .write_snapshot_files()
            .expect("the snapshot files were written");
        let manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&json_path).expect("the manifest JSON"))
                .expect("the manifest parses");
        let _ = std::fs::remove_dir_all(std::path::Path::new(&json_path).parent().unwrap());

        assert_eq!(region_count, 2);
        let rows = manifest["regions"]
            .as_array()
            .expect("manifest region rows");
        let row = rows
            .iter()
            .find(|row| row["address"] == with_record)
            .expect("the virtual region's manifest row");
        assert_eq!(row["protect"], 0x4);
        assert_eq!(row["state"], 0x30_00);
        assert_eq!(row["region_type"], 0x2_0000);
        assert_eq!(row["allocation_base"], with_record);
        let plain = rows
            .iter()
            .find(|row| row["address"] == without_record)
            .expect("the heap region's manifest row");
        assert_eq!(plain["protect"], serde_json::Value::Null);
        assert_eq!(plain["allocation_base"], serde_json::Value::Null);

        store.free(with_record, true);
        store.free(without_record, true);
        let _ = unsafe { Box::from_raw(with_record as *mut u8) };
        let _ = unsafe { Box::from_raw(without_record as *mut u8) };
    }

    #[test]
    fn the_exit_time_manifest_rows_carry_a_regions_field_map() {
        // Issue #100 (roadmap R11a): the exit-time manifest writer writes
        // the field map into each region row, and the field is additive
        // and default-empty: a region nobody laid out names an empty list.
        let store = ProviderStore::default();
        let with_map = Box::into_raw(Box::new([0u8; 64])) as u64;
        store.track(
            with_map,
            64,
            "PE Image",
            true,
            None,
            vec![
                rine_types::dev_hooks::FieldMapDescriptor {
                    name: "DOS header".to_owned(),
                    offset: 0,
                    size: 0x40,
                },
                rine_types::dev_hooks::FieldMapDescriptor {
                    name: ".text".to_owned(),
                    offset: 0x58 + 224,
                    size: 40,
                },
            ],
        );
        let without_map = Box::into_raw(Box::new([0u8; 8])) as u64;
        store.track(without_map, 8, "HeapAlloc", true, None, Vec::new());

        let (json_path, _bin_path, _region_count, _total) = store
            .write_snapshot_files()
            .expect("the snapshot files were written");
        let manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&json_path).expect("the manifest JSON"))
                .expect("the manifest parses");
        let _ = std::fs::remove_dir_all(std::path::Path::new(&json_path).parent().unwrap());

        let rows = manifest["regions"]
            .as_array()
            .expect("manifest region rows");
        let row = rows
            .iter()
            .find(|row| row["address"] == with_map)
            .expect("the laid-out region's manifest row");
        let field_map = row["field_map"]
            .as_array()
            .expect("the row writes its field map");
        assert_eq!(field_map.len(), 2);
        assert_eq!(field_map[0]["name"], "DOS header");
        assert_eq!(field_map[0]["offset"], 0);
        assert_eq!(field_map[0]["size"], 0x40);
        assert_eq!(field_map[1]["name"], ".text");
        let plain = rows
            .iter()
            .find(|row| row["address"] == without_map)
            .expect("the heap region's manifest row");
        let plain_map = plain["field_map"]
            .as_array()
            .expect("a default-empty field");
        assert!(
            plain_map.is_empty(),
            "a region nobody laid out names an empty field map"
        );

        store.free(with_map, true);
        store.free(without_map, true);
        let _ = unsafe { Box::from_raw(with_map as *mut u8) };
        let _ = unsafe { Box::from_raw(without_map as *mut u8) };
    }

    #[test]
    fn the_fake_block_region_rows_answer_the_live_region_map_beside_the_record() {
        // Issue #102 (roadmap R11c): the threading layer's install site
        // grows `Fake TEB` and `Fake PEB` region rows beside its
        // fake-block record, so the run's live region-map answer names
        // both blocks.
        let store = ProviderStore::default();
        store.record_fake_blocks(0x5000_0000, 0x5000_1000);
        store.track(
            0x5000_0000,
            0x1000,
            "Fake TEB",
            true,
            None,
            vec![rine_types::dev_hooks::FieldMapDescriptor {
                name: "StackBase".to_owned(),
                offset: 0x08,
                size: 8,
            }],
        );
        store.track(0x5000_1000, 0x1000, "Fake PEB", true, None, Vec::new());

        let live = store.region_map_answer(usize::MAX);
        let teb = live
            .rows
            .iter()
            .find(|row| row.source == "Fake TEB")
            .expect("the fake thread block answers as a live region row");
        assert_eq!((teb.address, teb.size), (0x5000_0000, 0x1000));
        let peb = live
            .rows
            .iter()
            .find(|row| row.source == "Fake PEB")
            .expect("the fake process block answers as a live region row");
        assert_eq!((peb.address, peb.size), (0x5000_1000, 0x1000));
    }

    #[test]
    fn the_exit_time_manifest_rows_name_the_fake_block_regions_and_their_field_maps() {
        // Issue #102 (roadmap R11c): the exit-time manifest writer names
        // the fake-block regions and their `field_map` rows — the written
        // fields ride the `Fake TEB` row, and the `Fake PEB` row keeps an
        // empty map, the threading layer writing no field there.
        let store = ProviderStore::default();
        // Real zeroed pages, so the snapshot reads the block bytes too.
        let fake_teb = Box::into_raw(Box::new([0u8; 0x1000])) as u64;
        let fake_peb = Box::into_raw(Box::new([0u8; 0x1000])) as u64;
        store.record_fake_blocks(fake_teb, fake_peb);
        store.track(
            fake_teb,
            0x1000,
            "Fake TEB",
            true,
            None,
            vec![
                rine_types::dev_hooks::FieldMapDescriptor {
                    name: "StackBase".to_owned(),
                    offset: 0x08,
                    size: 8,
                },
                rine_types::dev_hooks::FieldMapDescriptor {
                    name: "StackLimit".to_owned(),
                    offset: 0x10,
                    size: 8,
                },
                rine_types::dev_hooks::FieldMapDescriptor {
                    name: "SelfPointer".to_owned(),
                    offset: 0x30,
                    size: 8,
                },
                rine_types::dev_hooks::FieldMapDescriptor {
                    name: "PebPointer".to_owned(),
                    offset: 0x60,
                    size: 8,
                },
            ],
        );
        store.track(fake_peb, 0x1000, "Fake PEB", true, None, Vec::new());

        let (json_path, _bin_path, _region_count, _total) = store
            .write_snapshot_files()
            .expect("the snapshot files were written");
        let manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&json_path).expect("the manifest JSON"))
                .expect("the manifest parses");
        let _ = std::fs::remove_dir_all(std::path::Path::new(&json_path).parent().unwrap());

        let rows = manifest["regions"]
            .as_array()
            .expect("manifest region rows");
        let teb = rows
            .iter()
            .find(|row| row["source"] == "Fake TEB")
            .expect("the fake thread block's manifest row");
        let field_map = teb["field_map"]
            .as_array()
            .expect("the TEB row names its field map");
        assert_eq!(
            field_map
                .iter()
                .map(|field| (
                    field["name"].as_str().expect("a named field"),
                    field["offset"].as_u64().expect("field offset"),
                    field["size"].as_u64().expect("field size"),
                ))
                .collect::<Vec<_>>(),
            vec![
                ("StackBase", 0x08u64, 8u64),
                ("StackLimit", 0x10u64, 8u64),
                ("SelfPointer", 0x30u64, 8u64),
                ("PebPointer", 0x60u64, 8u64),
            ],
            "the four written fields ride the TEB row in layout order"
        );
        let peb = rows
            .iter()
            .find(|row| row["source"] == "Fake PEB")
            .expect("the zeroed process block keeps its manifest row");
        let peb_map = peb["field_map"]
            .as_array()
            .expect("the PEB row names its field map");
        assert!(
            peb_map.is_empty(),
            "the threading layer writes no field in the process block"
        );

        store.free(fake_teb, true);
        store.free(fake_peb, true);
        let _ = unsafe { Box::from_raw(fake_teb as *mut u8) };
        let _ = unsafe { Box::from_raw(fake_peb as *mut u8) };
    }

    #[test]
    fn a_relayed_alloc_row_keeps_its_layout_on_its_own_lane() {
        // Issue #100 (roadmap R11a): a relayed `MemoryAllocated` folds the
        // row onto the lane its bytes belong to: the relayed row carries
        // its field map with it, while the host row sharing the address
        // names no map of its own.
        let store = ProviderStore::default();
        let bytes = Box::into_raw(Box::new([0u8; 16]));
        let address = bytes as u64;
        store.track(address, 16, "VirtualAlloc", true, None, Vec::new());
        store.fold_relayed(&DevEvent::MemoryAllocated {
            address,
            size: 16,
            source: "PE Image".to_owned(),
            region: None,
            field_map: vec![rine_types::dev_hooks::FieldMapDescriptor {
                name: "DOS header".to_owned(),
                offset: 0,
                size: 0x40,
            }],
        });

        let rows = store.regions.lock().unwrap();
        let relayed = rows
            .get(&(false, address))
            .expect("the relayed row keeps its region row");
        assert_eq!(relayed.field_map.len(), 1, "the layout rides its own lane");
        assert_eq!(relayed.field_map[0].name, "DOS header");
        let host = rows
            .get(&(true, address))
            .expect("the host row beside it");
        assert!(
            host.field_map.is_empty(),
            "the host row beside it names no layout"
        );
        drop(rows);

        store.free(address, true);
        let _ = unsafe { Box::from_raw(bytes) };
    }

    #[test]
    fn relayed_fake_block_rows_answer_the_live_region_map_beside_the_launchers_own() {
        // Issue #103 (roadmap R11d): the x86 helper's install site streams
        // its fake-block rows with their x86-spelled maps, and the relay
        // keeps each layout on the lane the relayed bytes belong to: the
        // launcher's live region-map answer shows both arches' fake blocks,
        // and each row's store copy carries its own arch's map.
        let store = ProviderStore::default();
        let launcher_teb = 0x7_0000_0000;
        store.track(
            launcher_teb,
            0x1000,
            "Fake TEB",
            true,
            None,
            vec![rine_types::dev_hooks::FieldMapDescriptor {
                name: "StackBase".to_owned(),
                offset: 0x08,
                size: 8,
            }],
        );
        let helper_teb = 0x5000_0000;
        store.fold_relayed(&DevEvent::MemoryAllocated {
            address: helper_teb,
            size: 0x1000,
            source: "Fake TEB".to_owned(),
            region: None,
            field_map: vec![rine_types::dev_hooks::FieldMapDescriptor {
                name: "StackBase".to_owned(),
                offset: 0x04,
                size: 4,
            }],
        });
        store.fold_relayed(&DevEvent::MemoryAllocated {
            address: 0x5000_1000,
            size: 0x1000,
            source: "Fake PEB".to_owned(),
            region: None,
            field_map: Vec::new(),
        });

        let live = store.region_map_answer(usize::MAX);
        let tebs = live
            .rows
            .iter()
            .filter(|row| row.source == "Fake TEB")
            .collect::<Vec<_>>();
        let pebs = live
            .rows
            .iter()
            .filter(|row| row.source == "Fake PEB")
            .count();
        assert_eq!(
            tebs.len(),
            2,
            "the helper's row answers beside the launcher's own"
        );
        assert_eq!(
            pebs, 1,
            "the helper's zeroed process block rides the traffic too"
        );

        let rows = store.regions.lock().unwrap();
        let relayed = rows
            .get(&(false, helper_teb))
            .expect("the relayed fake-thread row keeps its own lane");
        assert_eq!(
            (relayed.field_map[0].offset, relayed.field_map[0].size),
            (0x04, 4),
            "the relayed row keeps the x86 layout it carried",
        );
        let host = rows
            .get(&(true, launcher_teb))
            .expect("the launcher keeps its x64 row on the host lane");
        assert_eq!(
            (host.field_map[0].offset, host.field_map[0].size),
            (0x08, 8),
            "the host row keeps the x64 layout beside the relayed one",
        );
    }

    #[test]
    fn the_window_fold_keeps_a_created_window_and_drops_a_destroyed_one() {
        // Issue #79 (roadmap R8h): user32's window traffic already carries
        // the class, title and parent link, so the fold parses that
        // contract into a window row rather than reaching into the plugin.
        let store = ProviderStore::default();
        store.track_handle(
            0x20_0100,
            "Window",
            r#"{"hwnd":2097408,"title":"Test Window","class_name":"TestWindowClass","parent":0}"#,
            true,
        );
        let live = store.windows_answer(usize::MAX);
        let row = live
            .rows
            .iter()
            .find(|row| row.hwnd == 0x20_0100)
            .expect("the created window answers as a live row");
        assert_eq!(row.class_name, "TestWindowClass");
        assert_eq!(row.title, "Test Window");
        assert_eq!(
            row.parent, None,
            "a top-level window answers no parent link"
        );

        store.close_handle(0x20_0100, true);
        let live = store.windows_answer(usize::MAX);
        assert!(
            !live.rows.iter().any(|row| row.hwnd == 0x20_0100),
            "the fold drops the window the moment its destroy arrives"
        );
    }

    #[test]
    fn a_child_window_row_carries_its_parent_link() {
        let store = ProviderStore::default();
        store.track_handle(
            0x20_0200,
            "Window",
            r#"{"hwnd":2097664,"title":"Test Window","class_name":"TestWindowClass","parent":0}"#,
            true,
        );
        store.track_handle(
            0x20_0201,
            "Window",
            r#"{"hwnd":2097665,"title":"OK","class_name":"Button","parent":2097664}"#,
            true,
        );
        let live = store.windows_answer(usize::MAX);
        let child = live
            .rows
            .iter()
            .find(|row| row.hwnd == 0x20_0201)
            .expect("the child window answers as a live row");
        assert_eq!(
            child.parent,
            Some(0x20_0200),
            "the child row names the window it was created under"
        );
        assert_eq!(child.class_name, "Button");
    }

    #[test]
    fn a_relayed_window_row_folds_into_the_relayed_lane_of_a_shared_hwnd() {
        let store = ProviderStore::default();
        store.track_handle(
            0x20_0300,
            "Window",
            r#"{"hwnd":2097920,"title":"host window","class_name":"HostClass","parent":0}"#,
            true,
        );
        store.fold_relayed(&DevEvent::HandleCreated {
            handle: 0x20_0300,
            kind: "Window".to_owned(),
            detail:
                r#"{"hwnd":2097920,"title":"helper window","class_name":"HelperClass","parent":0}"#
                    .to_owned(),
        });
        store.fold_relayed(&DevEvent::HandleClosed { handle: 0x20_0300 });

        let live = store.windows_answer(usize::MAX);
        let rows: Vec<&rine_channel::WindowRow> = live
            .rows
            .iter()
            .filter(|row| row.hwnd == 0x20_0300)
            .collect();
        assert_eq!(
            rows.len(),
            1,
            "the relayed close kept the host lane's window"
        );
        assert_eq!(rows[0].class_name, "HostClass");
    }

    #[test]
    fn window_traffic_that_names_no_class_contract_folds_no_row() {
        let store = ProviderStore::default();
        store.track_handle(0x20_0400, "Thread", "tid=7", true);
        store.track_handle(0x20_0401, "Window", "not-json", true);
        let live = store.windows_answer(usize::MAX);
        assert!(
            !live
                .rows
                .iter()
                .any(|row| row.hwnd == 0x20_0400 || row.hwnd == 0x20_0401),
            "handle traffic that is not window traffic folds no window row"
        );
    }

    #[test]
    fn the_gdi_object_fold_keeps_objects_by_kind_and_moves_a_selection() {
        // Issue #79 (roadmap R8h): gdi32's GDI handle traffic already names
        // the object kind, and the selection traffic moves the object onto
        // the device context that selects it.
        let store = ProviderStore::default();
        store.track_handle(0x2_0000, "GdiDc", r#"{"hdc":131072}"#, true);
        store.track_handle(
            0x1_0000,
            "GdiBitmap",
            r#"{"handle":65536,"width":64,"height":32,"bytes":8192}"#,
            true,
        );
        store.track_handle(0x1_0001, "GdiBrush", r#"{"rgb":16711680}"#, true);
        store.select_object(0x2_0000, 0x1_0000, true);

        let live = store.gdi_objects_answer(usize::MAX);
        let bitmap = live
            .rows
            .iter()
            .find(|row| row.handle == 0x1_0000)
            .expect("the selected bitmap answers as a live row");
        assert_eq!(bitmap.kind, "GdiBitmap");
        assert_eq!(
            bitmap.selected_by,
            Some(0x2_0000),
            "the row names the device context that selects it"
        );
        let brush = live
            .rows
            .iter()
            .find(|row| row.handle == 0x1_0001)
            .expect("the brush answers as a live row");
        assert_eq!(brush.kind, "GdiBrush");
        assert_eq!(
            brush.selected_by, None,
            "an object no device context selects answers no selecting DC"
        );

        store.select_object(0x2_0000, 0x1_0001, true);
        let live = store.gdi_objects_answer(usize::MAX);
        let bitmap = live
            .rows
            .iter()
            .find(|row| row.handle == 0x1_0000)
            .expect("the bitmap row survives");
        assert_eq!(
            bitmap.selected_by,
            Some(0x2_0000),
            "a brush selection leaves the bitmap slot of the DC alone"
        );
        let brush = live
            .rows
            .iter()
            .find(|row| row.handle == 0x1_0001)
            .expect("the brush answers as a live row");
        assert_eq!(brush.selected_by, Some(0x2_0000));

        store.select_object(0x2_0000, 0x1_0000, true);
        let live = store.gdi_objects_answer(usize::MAX);
        let bitmap = live
            .rows
            .iter()
            .find(|row| row.handle == 0x1_0000)
            .expect("the bitmap answers again");
        assert_eq!(bitmap.selected_by, Some(0x2_0000));
        let brush = live
            .rows
            .iter()
            .find(|row| row.handle == 0x1_0001)
            .expect("the brush row survives the bitmap selection");
        assert_eq!(
            brush.selected_by,
            Some(0x2_0000),
            "a bitmap answers its own slot of the DC, not the brush's"
        );

        // A second brush into the same DC's brush slot drops the first
        // brush's selection: one object per kind per device context.
        store.track_handle(0x1_0004, "GdiBrush", r#"{"rgb":255}"#, true);
        store.select_object(0x2_0000, 0x1_0004, true);
        let live = store.gdi_objects_answer(usize::MAX);
        let first_brush = live
            .rows
            .iter()
            .find(|row| row.handle == 0x1_0001)
            .expect("the first brush row survives");
        assert_eq!(
            first_brush.selected_by, None,
            "the second brush took the DC's brush slot"
        );
        let second_brush = live
            .rows
            .iter()
            .find(|row| row.handle == 0x1_0004)
            .expect("the second brush answers as a live row");
        assert_eq!(second_brush.selected_by, Some(0x2_0000));
    }

    #[test]
    fn a_dc_close_clears_the_selections_it_held() {
        let store = ProviderStore::default();
        store.track_handle(0x2_0001, "GdiDc", r#"{"hdc":131073}"#, true);
        store.track_handle(0x1_0002, "GdiPen", r#"{"rgb":16711680}"#, true);
        store.select_object(0x2_0001, 0x1_0002, true);
        store.close_handle(0x2_0001, true);

        let live = store.gdi_objects_answer(usize::MAX);
        let pen = live
            .rows
            .iter()
            .find(|row| row.handle == 0x1_0002)
            .expect("the pen object outlives the DC that selected it");
        assert_eq!(
            pen.selected_by, None,
            "the closed device context stops selecting the object it held"
        );
    }

    #[test]
    fn device_context_traffic_folds_no_object_row() {
        let store = ProviderStore::default();
        store.track_handle(0x2_0002, "GdiDc", r#"{"hdc":131074}"#, true);
        store.track_handle(
            0x2_0003,
            "WindowDc",
            r#"{"hdc":131075,"hwnd":2097408}"#,
            true,
        );
        let live = store.gdi_objects_answer(usize::MAX);
        assert!(
            !live
                .rows
                .iter()
                .any(|row| row.handle == 0x2_0002 || row.handle == 0x2_0003),
            "a device context is a selector, not a GDI object row"
        );
    }

    #[test]
    fn a_relayed_selection_folds_onto_the_relayed_lane_only() {
        let store = ProviderStore::default();
        store.track_handle(0x1_0003, "GdiBrush", r#"{"rgb":0}"#, true);
        store.fold_relayed(&DevEvent::HandleCreated {
            handle: 0x1_0003,
            kind: "GdiBrush".to_owned(),
            detail: r#"{"rgb":16711680}"#.to_owned(),
        });
        store.fold_relayed(&DevEvent::ObjectSelected {
            dc: 0x2_0004,
            object: 0x1_0003,
        });

        let live = store.gdi_objects_answer(usize::MAX);
        let rows: Vec<&rine_channel::GdiObjectRow> = live
            .rows
            .iter()
            .filter(|row| row.handle == 0x1_0003)
            .collect();
        assert!(
            rows.iter().any(|row| row.selected_by == Some(0x2_0004))
                && rows.iter().any(|row| row.selected_by.is_none()),
            "the relayed selection folds onto the relayed lane beside the host row"
        );
    }

    #[test]
    fn a_selection_for_an_object_nobody_created_folds_no_row() {
        let store = ProviderStore::default();
        store.select_object(0x2_0005, 0x1_0009, true);
        let live = store.gdi_objects_answer(usize::MAX);
        assert!(
            !live.rows.iter().any(|row| row.handle == 0x1_0009),
            "a selection of an object nobody created answers as no row"
        );
    }

    #[test]
    fn the_fake_teb_peb_store_answers_the_pair_the_install_sites_record() {
        let store = ProviderStore::default();
        // The launcher's threading layer records its install beside its
        // session's store; the answer names the thread block and the block
        // its self-pointer points at.
        store.record_fake_blocks(0x5000_0000, 0x5000_1000);
        let answer = store.teb_peb_answer();
        assert_eq!(
            answer.teb,
            Some(0x5000_0000),
            "the answer carries the fake thread block the runtime installed"
        );
        assert_eq!(
            answer.peb,
            Some(0x5000_1000),
            "the answer carries the block the thread block points at"
        );
    }
}
