//! The session-side state provider (issue #72, roadmap R8a), beside the
//! dev bridge so every runtime that owns a dev socket — the launcher and
//! the x86 helper runtime alike — answers query frames from its own rows
//! (issue #73, roadmap R8b). A run's dev alloc/free traffic folds into
//! the region table, its handle-created/closed traffic into the handle
//! table, its thread-created/thread-exited traffic into the threads
//! table, and its `CreateProcess` handle traffic — beside the child
//! exit code `reap_child` streams — into the children table; typed state
//! queries answer from those tables (issue #74, roadmap R8c; issue #75,
//! roadmap R8d). The exit-time memory snapshot writes from the
//! region table, and the region-map and handle-table queries answer live
//! rows. The store is reachable from any thread while the run is in
//! flight. It stays process-wide until roadmap R10 moves the registries
//! inside the session.

use std::collections::HashMap;
use std::io::Write;
use std::sync::{LazyLock, Mutex};

use rine_channel::{
    ChildRow, ChildrenAnswer, DevEvent, HandleRow, HandleTableAnswer, RegionMapAnswer, RegionRow,
    TebPebAnswer, ThreadRow, ThreadsAnswer, TlsRow, TlsSlotsAnswer,
};

use crate::{DevBridgeObserver, DevEventSink};

/// One live region of the run's address space, as the run's dev
/// alloc/free traffic recorded it.
#[derive(Debug, Clone)]
struct TrackedMemoryRegion {
    address: u64,
    size: u64,
    source: String,
    /// Whether the region's bytes live in this process: rows relayed from
    /// the x86 helper runtime describe the helper's address space, so
    /// their bytes never join the exit-time snapshot.
    host_local: bool,
}

/// The region table, keyed by (host-local, address). The lanes keep the
/// launcher's address space and the x86 helper's separate: the helper
/// reuses the launcher's base addresses all the time, and a helper row
/// must never overwrite or drop the host row it lands on.
static MEMORY_REGIONS: LazyLock<Mutex<HashMap<(bool, u64), TrackedMemoryRegion>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Fold one alloc into the region table, in the lane its bytes belong to.
fn track(address: u64, size: u64, source: &str, host_local: bool) {
    if address == 0 || size == 0 {
        return;
    }
    MEMORY_REGIONS.lock().unwrap().insert(
        (host_local, address),
        TrackedMemoryRegion {
            address,
            size,
            source: source.to_owned(),
            host_local,
        },
    );
}

/// Drop one region from its lane's half of the table as its free arrives.
fn free(address: u64, host_local: bool) {
    MEMORY_REGIONS
        .lock()
        .unwrap()
        .remove(&(host_local, address));
}

/// The global dev hook's `on_memory_allocated` seam: this process made
/// the bytes, so the exit-time snapshot may carry them.
pub fn track_alloc(address: u64, size: u64, source: &str) {
    track(address, size, source, true);
}

/// The global dev hook's `on_memory_freed` seam.
fn track_free(address: u64) {
    free(address, true);
}

/// Fold one row the session relays from the x86 helper runtime (issue
/// #72, roadmap R8a) into the provider's tables: the helper owns the
/// region behind a memory row and the object behind a handle row, so the
/// rows answer queries but join no snapshot, and their lane keeps the
/// helper's values separate from the launcher's (issue #74, roadmap R8c).
pub fn fold_relayed_event(event: &DevEvent) {
    match event {
        DevEvent::MemoryAllocated {
            address,
            size,
            source,
        } => track(*address, *size, source, false),
        DevEvent::MemoryFreed { address, .. } => free(*address, false),
        DevEvent::HandleCreated {
            handle,
            kind,
            detail,
        } => track_handle(*handle, kind, detail, false),
        DevEvent::HandleClosed { handle } => close_handle(*handle, false),
        DevEvent::ThreadCreated {
            handle,
            thread_id,
            entry_point,
        } => track_thread(*handle, *thread_id, *entry_point, false),
        DevEvent::ThreadExited {
            thread_id,
            exit_code,
        } => note_thread_exit(*thread_id, *exit_code, false),
        DevEvent::ChildExited { pid, exit_code } => note_child_exit(*pid, *exit_code, false),
        DevEvent::TlsAllocated { index } => track_tls(*index, false),
        DevEvent::TlsFreed { index } => free_tls(*index, false),
        _ => {}
    }
}

/// Answer the region-map query: the live rows the run has, ordered by
/// base address and capped at the query's declared row budget, with the
/// cap named beside them. Guest memory bytes never ride the answer.
pub fn region_map_answer(max_rows: usize) -> RegionMapAnswer {
    let rows = MEMORY_REGIONS
        .lock()
        .unwrap()
        .values()
        .map(|region| RegionRow {
            address: region.address,
            size: region.size,
            source: region.source.clone(),
        })
        .collect();
    RegionMapAnswer::capped(rows, max_rows)
}

/// One live handle of the run's kernel-object handle space, as the run's
/// handle-created/closed traffic recorded it (issue #74, roadmap R8c).
#[derive(Debug, Clone)]
struct TrackedHandle {
    handle: i64,
    kind: String,
    detail: String,
}

/// The handle table, keyed by (host-local, handle). The lanes keep the
/// launcher's objects and the x86 helper's objects separate: a handle
/// value is a small number both processes reuse for different objects, so
/// a helper close must never drop the host handle it lands on (issue #74,
/// roadmap R8c).
static HANDLE_TABLE: LazyLock<Mutex<HashMap<(bool, i64), TrackedHandle>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Fold one handle-created into its lane's half of the table: the kind
/// names the handle space the object came from, and the detail is the
/// free text that traffic spelled beside it. A `CreateProcess` child names
/// its host pid in the detail's `pid=` contract — and every other handle
/// leaves the detail's rest as free text — so the fold also lands a child
/// row when a `Process` handle spells one (issue #75, roadmap R8d).
fn track_handle(handle: i64, kind: &str, detail: &str, host_local: bool) {
    HANDLE_TABLE.lock().unwrap().insert(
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
        CHILD_TABLE.lock().unwrap().insert(
            (host_local, handle),
            ChildRow {
                pid,
                handle,
                exit_code: None,
            },
        );
    }
}

/// Drop one handle from its lane's half of the table as its close arrives;
/// the close drops the child row it keyed, too, once the run closes the
/// child handle it was handed.
fn close_handle(handle: i64, host_local: bool) {
    HANDLE_TABLE.lock().unwrap().remove(&(host_local, handle));
    CHILD_TABLE.lock().unwrap().remove(&(host_local, handle));
}

/// The host pid a `CreateProcess` handle-created detail spells, or `None`
/// when the free text names no pid contract.
fn child_pid_from_detail(detail: &str) -> Option<u32> {
    let pid = detail.strip_prefix("pid=")?.split(',').next()?;
    pid.parse().ok()
}

/// Answer the handle-table query: every live handle, ordered by handle
/// value and capped at the query's declared row budget, with the cap
/// named beside them (issue #74, roadmap R8c).
pub fn handle_table_answer(max_rows: usize) -> HandleTableAnswer {
    let rows = HANDLE_TABLE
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

/// The threads table, keyed by (host-local, thread id), holding the run's
/// thread rows as the run's thread-created/thread-exited traffic records
/// them (issue #75, roadmap R8d). The ids are the OS numbers the thread
/// answers `GetCurrentThreadId` with and the `ApiCall` rows stamp beside
/// their rows. A thread never closes its own row: the exit code lands on
/// the row the moment the thread-exited traffic names it, and the row
/// answers on.
static THREAD_TABLE: LazyLock<Mutex<HashMap<(bool, u32), ThreadRow>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Fold one thread-created into its lane's half of the table. The main
/// thread arrives with the `CreateThread` seam's no handle (-2): the row
/// still enumerates, naming no handle a consumer could ask the handle
/// table about.
fn track_thread(handle: i64, thread_id: u32, entry_point: u64, host_local: bool) {
    THREAD_TABLE.lock().unwrap().insert(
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
/// row. Traffic naming a thread the run never created stamps no row: the
/// thread-created row is what joins threads answers to `ApiCall` rows.
fn note_thread_exit(thread_id: u32, exit_code: u32, host_local: bool) {
    if let Some(row) = THREAD_TABLE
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
pub fn threads_answer(max_rows: usize) -> ThreadsAnswer {
    let rows = THREAD_TABLE.lock().unwrap().values().cloned().collect();
    ThreadsAnswer::capped(rows, max_rows)
}

/// The children table, keyed by (host-local, handle), holding the run's
/// child rows as the run's `CreateProcess` handle-created traffic records
/// them (issue #75, roadmap R8d): the host pid the handle detail spelled,
/// and the exit code once `reap_child` streamed one. `CreateProcess` hands
/// out two process-shaped handles per child, and a handle value is a small
/// number both lanes and processes reuse. So the fold keeps the lanes
/// separate (issue #74, roadmap R8c), and closes drop one child handle
/// without hiding a sibling.
static CHILD_TABLE: LazyLock<Mutex<HashMap<(bool, i64), ChildRow>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Stamp the exit code the child-exited traffic names onto its lane's
/// rows: `reap_child` names one pid, and both child handles answer with
/// it. A host pid a lane recycles while an older child's handles still
/// answer would stamp both children's rows: the contract names the pid,
/// not the handle, and a lane reaps only its own children.
fn note_child_exit(pid: u32, exit_code: u32, host_local: bool) {
    for (_, child) in CHILD_TABLE
        .lock()
        .unwrap()
        .iter_mut()
        .filter(|((lane, _), row)| *lane == host_local && row.pid == pid)
    {
        child.exit_code = Some(exit_code);
    }
}

/// Answer the children query: every live child handle the run was handed,
/// its exit code once the child has one, ordered by handle value and
/// capped at the query's declared row budget, with the cap named beside
/// them (issue #75, roadmap R8d).
pub fn children_answer(max_rows: usize) -> ChildrenAnswer {
    let rows = CHILD_TABLE.lock().unwrap().values().cloned().collect();
    ChildrenAnswer::capped(rows, max_rows)
}

/// The TLS table, holding the indices the run's TLS alloc/free traffic
/// allocated and has not freed (issue #77, roadmap R8f). The table is keyed
/// by (host-local, index): the launcher and the x86 helper each own a slot
/// table whose low indices are the same small numbers, and a free in one
/// lane must never drop the other lane's slot it lands on.
static TLS_TABLE: LazyLock<Mutex<std::collections::HashSet<(bool, u32)>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

/// Fold one `TlsAlloc` into its lane's half of the table: the index is the
/// number `TlsAlloc` returned, and the traffic it lands on allocates no
/// other state. The traffic's own `on_tls_allocated` seam names the lane
/// that made the call, so the row needs no detail beside the index.
fn track_tls(index: u32, host_local: bool) {
    TLS_TABLE.lock().unwrap().insert((host_local, index));
}

/// Drop one slot from its lane's half of the table as its free arrives. A
/// free traffic names for a slot the lane never allocated drops nothing.
fn free_tls(index: u32, host_local: bool) {
    TLS_TABLE.lock().unwrap().remove(&(host_local, index));
}

/// Answer the TLS slots query: every live slot index the run allocated and
/// has not freed, ordered by index and capped at the query's declared row
/// budget, with the cap named beside them (issue #77, roadmap R8f). A slot
/// live in both lanes answers once — the row names no lane.
pub fn tls_slots_answer(max_rows: usize) -> TlsSlotsAnswer {
    let mut rows: Vec<TlsRow> = TLS_TABLE
        .lock()
        .unwrap()
        .iter()
        .map(|&(_, index)| TlsRow { index })
        .collect();
    rows.sort_unstable_by_key(|row| row.index);
    rows.dedup_by_key(|row| row.index);
    TlsSlotsAnswer::capped(rows, max_rows)
}

/// The run's fake thread block and the block it points at, as the
/// threading layer's install sites left them (issue #77, roadmap R8f): the
/// bases a guest's segment-based reads land on. The blocks are plain
/// allocations that never fire the dev hook's alloc/free seams — the
/// threading layer allocates them for its own bookkeeping, so no region row
/// answers them and no traffic folds them. The install site records the
/// pair into the store its runtime owns: the launcher records its run's
/// blocks in its own store, and the x86 helper records its guest's blocks
/// in the helper's store, where that runtime's bridge answers them.
static FAKE_BLOCKS: LazyLock<Mutex<Option<FakeBlocks>>> = LazyLock::new(|| Mutex::new(None));

/// The scalars of the fake thread block and of the block it points at.
#[derive(Debug, Clone, Copy)]
struct FakeBlocks {
    teb: u64,
    peb: u64,
}

/// Record the fake blocks the threading layer just installed, beside each
/// other, at the install site that wrote the block's self-pointer and its
/// block pointer (issue #77, roadmap R8f). A runtime installs one pair per
/// run; the record keeps the pair a consumer can read whole.
pub fn track_fake_blocks(teb: u64, peb: u64) {
    *FAKE_BLOCKS.lock().unwrap() = Some(FakeBlocks { teb, peb });
}

/// Answer the fake TEB/PEB query: the two block scalars this runtime
/// installed, or nothing when the threading layer never installed its
/// blocks (issue #77, roadmap R8f). Guest memory bytes never ride the
/// answer — the answer names the two bases, and a consumer who wants the
/// block's shape already knows how to read one.
pub fn teb_peb_answer() -> TebPebAnswer {
    let blocks = *FAKE_BLOCKS.lock().unwrap();
    TebPebAnswer {
        format: TebPebAnswer::FORMAT.to_owned(),
        teb: blocks.map(|blocks| blocks.teb),
        peb: blocks.map(|blocks| blocks.peb),
    }
}

#[derive(Debug, serde::Serialize)]
struct SnapshotRegion {
    address: u64,
    size: u64,
    source: String,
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

/// Write the exit-time memory snapshot from the provider's store. The
/// manifest keeps its fields; only regions this process's bytes back leave
/// through the snapshot binary.
fn write_memory_snapshot_files() -> Option<(String, String, usize, u64)> {
    let regions: Vec<TrackedMemoryRegion> = {
        let guard = MEMORY_REGIONS.lock().ok()?;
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
    let out_dir = std::env::temp_dir().join(format!("rine-memory-snapshot-{pid}-{ts}"));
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
        // SAFETY: The store keys only successful allocations, and a free
        // removes a region the moment its bytes go away, so every live row
        // here names bytes this process mapped and has not released: the
        // pointer is valid for `size` bytes. Rows relayed from the x86
        // helper keep their bytes in that child process and never reach
        // this lane, its `host_local` flag false.
        let bytes = unsafe { std::slice::from_raw_parts(region.address as *const u8, size) };
        if bin_file.write_all(bytes).is_err() {
            continue;
        }

        manifest_regions.push(SnapshotRegion {
            address: region.address,
            size: region.size,
            source: region.source,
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

/// Land the `MemorySnapshotReady` row the exit seam streams, writing the
/// snapshot files from the provider's store first.
fn emit_memory_snapshot_ready(sink: &dyn DevEventSink) {
    if let Some((json_path, bin_path, region_count, total_bytes)) = write_memory_snapshot_files() {
        sink.send_event(DevEvent::MemorySnapshotReady {
            json_path,
            bin_path,
            region_count,
            total_bytes,
        });
    }
}

/// The observer the dev channel installs beside the sinks: it folds the
/// global dev hook's alloc/free traffic into the provider's region table,
/// and the exit seam writes the snapshot from that table.
pub struct SnapshotObserver;

impl DevBridgeObserver for SnapshotObserver {
    fn on_handle_created(&self, _sink: &dyn DevEventSink, handle: i64, kind: &str, detail: &str) {
        track_handle(handle, kind, detail, true);
    }

    fn on_handle_closed(&self, _sink: &dyn DevEventSink, handle: i64) {
        close_handle(handle, true);
    }

    fn on_thread_created(
        &self,
        _sink: &dyn DevEventSink,
        handle: i64,
        thread_id: u32,
        entry_point: u64,
    ) {
        track_thread(handle, thread_id, entry_point, true);
    }

    fn on_thread_exited(&self, _sink: &dyn DevEventSink, thread_id: u32, exit_code: u32) {
        note_thread_exit(thread_id, exit_code, true);
    }

    fn on_child_exited(&self, _sink: &dyn DevEventSink, pid: u32, exit_code: u32) {
        note_child_exit(pid, exit_code, true);
    }

    fn on_tls_allocated(&self, _sink: &dyn DevEventSink, index: u32) {
        track_tls(index, true);
    }

    fn on_tls_freed(&self, _sink: &dyn DevEventSink, index: u32) {
        free_tls(index, true);
    }

    fn on_memory_allocated(&self, _sink: &dyn DevEventSink, address: u64, size: u64, source: &str) {
        track_alloc(address, size, source);
    }

    fn on_memory_freed(&self, _sink: &dyn DevEventSink, address: u64, _size: u64, _source: &str) {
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

    /// The tests in this module all touch the process-wide handle table,
    /// so they serialize behind this lock (docs/standards.md, global
    /// state rule).
    static TEST_MUTEX: LazyLock<std::sync::Mutex<()>> = LazyLock::new(|| std::sync::Mutex::new(()));

    /// A sink the observer seams land on: these tests watch the fold, not
    /// the streaming.
    struct QuietSink;

    impl DevEventSink for QuietSink {
        fn send_event(&self, _event: DevEvent) {}
    }

    #[test]
    fn the_handle_fold_keeps_an_open_handle_as_a_state_and_drops_a_closed_one() {
        let _guard = TEST_MUTEX.lock().unwrap();
        let sink = QuietSink;
        SnapshotObserver.on_handle_created(&sink, 0x7400_0001, "Event", "manual-reset");
        let live = handle_table_answer(usize::MAX);
        assert!(
            live.rows.iter().any(|row| row.handle == 0x7400_0001
                && row.kind == "Event"
                && row.detail == "manual-reset"),
            "the open handle answers as a live row naming its kind and detail"
        );

        SnapshotObserver.on_handle_closed(&sink, 0x7400_0001);
        let live = handle_table_answer(usize::MAX);
        assert!(
            !live.rows.iter().any(|row| row.handle == 0x7400_0001),
            "the fold drops the handle the moment its close arrives"
        );
    }

    #[test]
    fn a_relayed_close_drops_only_the_relayed_lane_of_a_shared_handle_value() {
        let _guard = TEST_MUTEX.lock().unwrap();
        let sink = QuietSink;
        SnapshotObserver.on_handle_created(&sink, 0x7400_0002, "Event", "manual-reset");
        fold_relayed_event(&DevEvent::HandleCreated {
            handle: 0x7400_0002,
            kind: "Mutex".to_owned(),
            detail: "(unnamed)".to_owned(),
        });
        fold_relayed_event(&DevEvent::HandleClosed {
            handle: 0x7400_0002,
        });

        let live = handle_table_answer(usize::MAX);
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
        let _guard = TEST_MUTEX.lock().unwrap();
        fold_relayed_event(&DevEvent::HandleCreated {
            handle: 0x7400_0003,
            kind: "Thread".to_owned(),
            detail: "tid=7".to_owned(),
        });
        let live = handle_table_answer(usize::MAX);
        assert!(
            live.rows.iter().any(|row| row.handle == 0x7400_0003
                && row.kind == "Thread"
                && row.detail == "tid=7"),
            "a relayed handle answers as a live row too"
        );

        fold_relayed_event(&DevEvent::HandleClosed {
            handle: 0x7400_0003,
        });
        let live = handle_table_answer(usize::MAX);
        assert!(
            !live.rows.iter().any(|row| row.handle == 0x7400_0003),
            "the relayed close drops only the relayed row"
        );
    }

    #[test]
    fn the_threads_fold_keeps_rows_and_stamps_exit_codes_as_threads_exit() {
        let _guard = TEST_MUTEX.lock().unwrap();
        let sink = QuietSink;
        SnapshotObserver.on_thread_created(&sink, 0x7400_0010, 1234, 0x1400);
        let live = threads_answer(usize::MAX);
        assert!(
            live.rows.iter().any(|row| row.thread_id == 1234
                && row.handle == 0x7400_0010
                && row.entry_point == 0x1400
                && row.exit_code.is_none()),
            "a live thread answers with its id, handle and entry point"
        );

        SnapshotObserver.on_thread_exited(&sink, 1234, 7);
        let live = threads_answer(usize::MAX);
        assert!(
            live.rows
                .iter()
                .any(|row| row.thread_id == 1234 && row.exit_code == Some(7)),
            "the fold stamps the exit code the moment the thread exits"
        );
    }

    #[test]
    fn thread_exit_traffic_for_an_unknown_thread_answers_no_row() {
        let _guard = TEST_MUTEX.lock().unwrap();
        let sink = QuietSink;
        let before = threads_answer(usize::MAX);
        SnapshotObserver.on_thread_exited(&sink, 9_999, 0);
        let after = threads_answer(usize::MAX);
        assert_eq!(
            after.total_rows, before.total_rows,
            "a thread nobody created answers as no row"
        );
    }

    #[test]
    fn create_process_handle_traffic_folds_children_and_their_exit_codes_land() {
        let _guard = TEST_MUTEX.lock().unwrap();
        let sink = QuietSink;
        SnapshotObserver.on_handle_created(
            &sink,
            0x7400_0020,
            "Process",
            "pid=1234, exe=guest.exe",
        );
        SnapshotObserver.on_handle_created(
            &sink,
            0x7400_0021,
            "Process",
            "pid=1234, primary thread handle",
        );
        let live = children_answer(usize::MAX);
        assert_eq!(
            live.rows
                .iter()
                .filter(|row| row.pid == 1234 && row.exit_code.is_none())
                .count(),
            2,
            "both handles the child was handed answer with the pid the detail spelled"
        );

        SnapshotObserver.on_child_exited(&sink, 1234, 42);
        let live = children_answer(usize::MAX);
        assert!(
            live.rows
                .iter()
                .filter(|row| row.pid == 1234)
                .all(|row| row.exit_code == Some(42)),
            "the reaped child's exit code lands on every child handle's row"
        );

        SnapshotObserver.on_handle_closed(&sink, 0x7400_0020);
        let live = children_answer(usize::MAX);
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
        let _guard = TEST_MUTEX.lock().unwrap();
        let sink = QuietSink;
        SnapshotObserver.on_handle_created(&sink, 0x7400_0022, "Process", "current process");
        SnapshotObserver.on_handle_created(&sink, 0x7400_0023, "Thread", "tid=7");
        let live = children_answer(usize::MAX);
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
        let _guard = TEST_MUTEX.lock().unwrap();
        let sink = QuietSink;
        SnapshotObserver.on_handle_created(&sink, 0x7400_0024, "Process", "pid=4321, exe=g.exe");
        fold_relayed_event(&DevEvent::HandleCreated {
            handle: 0x7400_0024,
            kind: "Process".to_owned(),
            detail: "pid=4321, exe=g.exe".to_owned(),
        });
        fold_relayed_event(&DevEvent::ChildExited {
            pid: 4321,
            exit_code: 42,
        });

        let live = children_answer(usize::MAX);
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
        let _guard = TEST_MUTEX.lock().unwrap();
        let sink = QuietSink;
        SnapshotObserver.on_tls_allocated(&sink, 0x4100_0001);
        let live = tls_slots_answer(usize::MAX);
        assert!(
            live.rows.iter().any(|row| row.index == 0x4100_0001),
            "the allocated slot shows up as a live row with its index"
        );

        SnapshotObserver.on_tls_freed(&sink, 0x4100_0001);
        let live = tls_slots_answer(usize::MAX);
        assert!(
            !live.rows.iter().any(|row| row.index == 0x4100_0001),
            "the free drops the slot from the answer"
        );
    }

    #[test]
    fn a_relayed_tls_free_drops_only_the_relayed_lane_of_a_shared_index() {
        let _guard = TEST_MUTEX.lock().unwrap();
        let sink = QuietSink;
        SnapshotObserver.on_tls_allocated(&sink, 0x4100_0002);
        fold_relayed_event(&DevEvent::TlsAllocated { index: 0x4100_0002 });
        fold_relayed_event(&DevEvent::TlsFreed { index: 0x4100_0002 });

        let live = tls_slots_answer(usize::MAX);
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
        let _guard = TEST_MUTEX.lock().unwrap();
        fold_relayed_event(&DevEvent::TlsAllocated { index: 0x4100_0003 });
        let live = tls_slots_answer(usize::MAX);
        assert!(
            live.rows.iter().any(|row| row.index == 0x4100_0003),
            "the relayed slot shows up as a live row too"
        );

        fold_relayed_event(&DevEvent::TlsFreed { index: 0x4100_0003 });
        let live = tls_slots_answer(usize::MAX);
        assert!(
            !live.rows.iter().any(|row| row.index == 0x4100_0003),
            "the relayed free drops the relayed slot"
        );
    }

    #[test]
    fn a_tls_free_for_an_unallocated_index_drops_nothing() {
        let _guard = TEST_MUTEX.lock().unwrap();
        let sink = QuietSink;
        SnapshotObserver.on_tls_freed(&sink, 0x4100_0009);
        let live = tls_slots_answer(usize::MAX);
        assert!(
            !live.rows.iter().any(|row| row.index == 0x4100_0009),
            "a free of a slot nobody allocated changes nothing"
        );
    }

    #[test]
    fn the_tls_answer_orders_its_rows_by_index() {
        let _guard = TEST_MUTEX.lock().unwrap();
        let sink = QuietSink;
        SnapshotObserver.on_tls_allocated(&sink, 0x4100_0005);
        SnapshotObserver.on_tls_allocated(&sink, 0x4100_0004);
        let live = tls_slots_answer(usize::MAX);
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

        SnapshotObserver.on_tls_freed(&sink, 0x4100_0004);
        SnapshotObserver.on_tls_freed(&sink, 0x4100_0005);
    }

    #[test]
    fn the_tls_answer_caps_at_the_query_budget_and_names_the_cap() {
        let _guard = TEST_MUTEX.lock().unwrap();
        let sink = QuietSink;
        SnapshotObserver.on_tls_allocated(&sink, 0x4100_0006);
        let zero_budget = tls_slots_answer(0);
        assert!(
            zero_budget.rows.is_empty() && zero_budget.total_rows >= 1,
            "a zero budget returns no rows but still counts the total: {zero_budget:?}"
        );

        SnapshotObserver.on_tls_freed(&sink, 0x4100_0006);
    }

    #[test]
    fn the_fake_teb_peb_store_answers_the_pair_the_install_sites_record() {
        let _guard = TEST_MUTEX.lock().unwrap();
        // The launcher's threading layer records its install beside its own
        // store; the answer names the thread block and the block its
        // self-pointer points at.
        track_fake_blocks(0x5000_0000, 0x5000_1000);
        let answer = teb_peb_answer();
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
