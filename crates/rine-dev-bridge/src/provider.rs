//! The session-side state provider (issue #72, roadmap R8a), beside the
//! dev bridge so every runtime that owns a dev socket — the launcher and
//! the x86 helper runtime alike — answers query frames from its own rows
//! (issue #73, roadmap R8b). A run's dev alloc/free traffic folds into
//! the region table and its handle-created/closed traffic into the
//! handle table, and typed state queries answer from those tables (issue
//! #74, roadmap R8c). The exit-time memory snapshot writes from the
//! region table, and the region-map and handle-table queries answer live
//! rows. The store is reachable from any thread while the run is in
//! flight. It stays process-wide until roadmap R10 moves the registries
//! inside the session.

use std::collections::HashMap;
use std::io::Write;
use std::sync::{LazyLock, Mutex};

use rine_channel::{DevEvent, HandleRow, HandleTableAnswer, RegionMapAnswer, RegionRow};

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
/// free text that traffic spelled beside it.
fn track_handle(handle: i64, kind: &str, detail: &str, host_local: bool) {
    HANDLE_TABLE.lock().unwrap().insert(
        (host_local, handle),
        TrackedHandle {
            handle,
            kind: kind.to_owned(),
            detail: detail.to_owned(),
        },
    );
}

/// Drop one handle from its lane's half of the table as its close arrives.
fn close_handle(handle: i64, host_local: bool) {
    HANDLE_TABLE.lock().unwrap().remove(&(host_local, handle));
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
}
