//! The session-side state provider (issue #72, roadmap R8a), beside the
//! dev bridge so every runtime that owns a dev socket — the launcher and
//! the x86 helper runtime alike — answers region-map query frames from
//! its own rows (issue #73, roadmap R8b). A run's dev alloc/free traffic
//! folds into the region table, and typed state queries answer from that
//! table. The exit-time memory snapshot writes from it, and the region
//! map query answers live rows. The store is reachable from any thread
//! while the run is in flight. It stays process-wide until roadmap R10
//! moves the registries inside the session.

use std::collections::HashMap;
use std::io::Write;
use std::sync::{LazyLock, Mutex};

use rine_channel::{DevEvent, RegionMapAnswer, RegionRow};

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
/// #72, roadmap R8a) into the region table: the helper owns those bytes,
/// so the row answers region-map queries but joins no snapshot.
pub fn fold_relayed_event(event: &DevEvent) {
    match event {
        DevEvent::MemoryAllocated {
            address,
            size,
            source,
        } => track(*address, *size, source, false),
        DevEvent::MemoryFreed { address, .. } => free(*address, false),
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
