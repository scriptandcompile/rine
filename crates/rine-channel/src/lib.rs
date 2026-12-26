//! The dev connection between a rine run and whoever consumes it: the
//! typed events a run streams, the query frames that ride beside them,
//! and the host-window lane.
//!
//! Modules: `frame` (the frame shape every end shares), `receiver` (the
//! consumer end), `sender` (the run end), `window_host` (the run's host
//! window lane).

mod frame;
mod receiver;
mod sender;
mod window_host;

pub use receiver::{DevFrame, DevReceiver};
pub use sender::{DevSender, QueryHandler};
pub use window_host::{WindowHostCommand, WindowHostEvent, WindowHostReceiver, WindowHostSender};

use serde::{Deserialize, Serialize};

/// Events sent from rine → rine-dev over the Unix domain socket.
///
/// Protocol: 4-byte little-endian length prefix + UTF-8 JSON payload.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum DevEvent {
    PeLoaded {
        exe_path: String,
        architecture: String,
        image_base: u64,
        image_size: u64,
        entry_rva: u64,
        relocation_delta: i64,
        sections: Vec<SectionInfo>,
    },
    ConfigLoaded {
        config_path: String,
        windows_version: String,
        environment_overrides: Vec<(String, String)>,
    },
    ImportsResolved {
        summaries: Vec<DllSummary>,
        total_resolved: usize,
        total_partial: usize,
        total_stubbed: usize,
        total_unimplemented: usize,
    },
    DllRegistryMetrics {
        registered_dlls: usize,
        loaded_dlls: usize,
        name_lookups: usize,
        ordinal_lookups: usize,
        lazy_loads: usize,
        cache_hits: usize,
    },
    // ── Handle & thread tracking ───────────────────────
    HandleCreated {
        handle: i64,
        kind: String,
        detail: String,
    },
    HandleClosed {
        handle: i64,
    },
    ThreadCreated {
        handle: i64,
        thread_id: u32,
        entry_point: u64,
    },
    ThreadExited {
        thread_id: u32,
        exit_code: u32,
    },
    /// A child process the run `CreateProcess`ed exited: the kernel32
    /// image's `reap_child` names the child's host pid beside its exit
    /// code, so the state provider can stamp the exit code onto the child
    /// row it folded from the `CreateProcess` handle traffic (issue #75,
    /// roadmap R8d).
    ChildExited {
        pid: u32,
        exit_code: u32,
    },
    TlsAllocated {
        index: u32,
    },
    TlsFreed {
        index: u32,
    },
    /// A device context selected a GDI object (issue #79, roadmap R8h):
    /// the gdi32 image's `SelectObject` names the device context handle and
    /// the object it now draws with, so the state provider can move the
    /// selection onto the object row its GDI handle traffic created.
    ObjectSelected {
        dc: i64,
        object: i64,
    },
    MemoryAllocated {
        address: u64,
        size: u64,
        source: String,
        /// The region record the run's `VirtualQuery` answers for the
        /// region this traffic names (issue #78, roadmap R8g): the
        /// alloc/free site in the kernel32 image carries it beside the
        /// bytes it made. Traffic for a region the region table never
        /// heard of — a heap block, a C runtime allocation — names no
        /// record, and an event row written before the record fields
        /// joined keeps parsing: `#[serde(default)]` keeps the schema
        /// room issue #72 reserved open.
        #[serde(default)]
        region: Option<rine_types::dev_hooks::MemoryRegionTelemetry>,
        /// The *field map* this region's known layout carries beside the
        /// region record (issue #100, roadmap R11a): the `{name, offset,
        /// size}` descriptors the loader computed at map time, region-
        /// relative. Traffic for a region nobody laid out names no map,
        /// and a row written before maps joined keeps parsing. The
        /// descriptors name no guest bytes: the value each field carries
        /// reads out of the snapshot blob, not this row (the bytes lane
        /// rule).
        #[serde(default)]
        field_map: Vec<rine_types::dev_hooks::FieldMapDescriptor>,
    },
    MemoryFreed {
        address: u64,
        size: u64,
        source: String,
        /// The record the freed region carried before its free dropped it
        /// from the region table (issue #78, roadmap R8g).
        #[serde(default)]
        region: Option<rine_types::dev_hooks::MemoryRegionTelemetry>,
    },
    MemorySnapshotReady {
        json_path: String,
        bin_path: String,
        region_count: usize,
        total_bytes: u64,
    },
    DialogOpened {
        api: String,
        theme: String,
        native_backend: String,
        windows_theme: String,
    },
    DialogResult {
        api: String,
        theme: String,
        native_backend: String,
        windows_theme: String,
        success: bool,
        error_code: u32,
        selected_path: Option<String>,
    },
    // ── API call recording (issue #34) ──────────────────────────────
    /// One recorded call through a DLL plugin export: the wrapper's scalar
    /// arguments as `u64` slots, the return value (or `None` for a void
    /// export), and the calling thread's id stamped by the bridge.
    ApiCall {
        dll: String,
        name: String,
        maturity: String,
        args: Vec<u64>,
        retval: Option<u64>,
        thread_id: u32,
    },
    // ── Faults ─────────────────────────────────────────────────────
    /// A fault reached rine's dispatcher and completed its fault record
    /// (issue #29): the named record streams once per fault, ahead of the
    /// exit-code stage that ends the run.
    FaultRecord {
        record: rine_types::fault_record::FaultRecord,
    },
    // ── Lifecycle ────────────────────────────────────────────────
    ProcessExited {
        exit_code: i32,
    },
    OutputData {
        stream: OutputStream,
        data: String,
    },
}

/// Which output stream a piece of data came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutputStream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SectionInfo {
    pub name: String,
    pub virtual_address: u64,
    pub virtual_size: u64,
    pub characteristics: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportResolutionKind {
    Implemented,
    Partial,
    Stubbed,
    Unimplemented,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportResolution {
    pub name: String,
    pub kind: ImportResolutionKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DllSummary {
    pub dll_name: String,
    /// Set when the summary resolved the delay-import directory rather than
    /// the ordinary one. Defaults to false on the wire.
    #[serde(default)]
    pub delay_load: bool,
    pub resolved: usize,
    pub partial: usize,
    pub stubbed: usize,
    pub unimplemented: usize,
    pub imports: Vec<ImportResolution>,
}

// ── State queries (issue #72, roadmap R8a) ───────────────────────────────
// The typed question a driver asks a session, with the typed answer that
// provider gives back. Every answer names its format version and the row
// budget the query declared: an answer caps at that budget, and it carries
// the provider's typed rows, never guest memory bytes.

/// One question asked against the session-side state provider: the
/// session answers it in-process as a typed method, and the dev socket
/// answers it as a frame beside the events (issue #73, roadmap R8b).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "query")]
pub enum StateQuery {
    /// Ask for the run's live region map: the provider answers with a
    /// [`RegionMapAnswer`], and `max_rows` declares that answer's row
    /// budget.
    RegionMap { max_rows: usize },
    /// Ask for the run's live handle table: the provider answers with a
    /// [`HandleTableAnswer`], and `max_rows` declares that answer's row
    /// budget (issue #74, roadmap R8c).
    HandleTable { max_rows: usize },
    /// Ask for the threads the run made: the provider answers with a
    /// [`ThreadsAnswer`], and `max_rows` declares that answer's row budget
    /// (issue #75, roadmap R8d).
    Threads { max_rows: usize },
    /// Ask for the child processes the run `CreateProcess`ed: the provider
    /// answers with a [`ChildrenAnswer`], and `max_rows` declares that
    /// answer's row budget (issue #75, roadmap R8d).
    Children { max_rows: usize },
    /// Ask for the run's live TLS slots: the provider answers with a
    /// [`TlsSlotsAnswer`] enumerating the indices the run's traffic
    /// allocated and has not freed, and `max_rows` declares that answer's
    /// row budget (issue #77, roadmap R8f).
    TlsSlots { max_rows: usize },
    /// Ask for the run's fake TEB/PEB blocks: the provider answers with a
    /// [`TebPebAnswer`] naming the thread block and the block it points at,
    /// as the runtime's threading layer installed them (issue #77, roadmap
    /// R8f). The answer is two scalars, so the query names no row budget.
    TebPeb {},
    /// Ask for the run's live windows: the provider answers with a
    /// [`WindowsAnswer`] enumerating the HWND rows its window-handle
    /// traffic created, with class, title and the parent/child link
    /// beside each row, and `max_rows` declares that answer's row budget
    /// (issue #79, roadmap R8h).
    Windows { max_rows: usize },
    /// Ask for the run's live GDI objects: the provider answers with a
    /// [`GdiObjectsAnswer`] enumerating the objects its GDI handle traffic
    /// created by kind, beside the device context that selects an object,
    /// and `max_rows` declares that answer's row budget (issue #79,
    /// roadmap R8h).
    GdiObjects { max_rows: usize },
}

/// One live region of the guest's address space, as the run's alloc/free
/// traffic recorded it: the region's base address, its size, and the source
/// that mapped it — and, for a region the region table knows, the record
/// that region's alloc traffic carried beside it: the protection, state and
/// type the allocation answered, and the base it was allocated at (issue
/// #78, roadmap R8g). A row the traffic made without a record keeps those
/// fields empty. A later `VirtualProtect` or `MEM_DECOMMIT` moves the live
/// region without traffic, so the fields answer the allocation, not the
/// region today. The row names no guest memory bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionRow {
    pub address: u64,
    pub size: u64,
    pub source: String,
    /// The protection the allocation answered, as `VirtualQuery` spells
    /// it: the guard bit rides it when the region carries one.
    #[serde(default)]
    pub protect: Option<u32>,
    /// `MEM_COMMIT`/`MEM_RESERVE` bits, or the state an image region
    /// answers.
    #[serde(default)]
    pub state: Option<u32>,
    /// `MEM_PRIVATE` or `MEM_IMAGE`.
    #[serde(default)]
    pub region_type: Option<u32>,
    /// The base the region was allocated at.
    #[serde(default)]
    pub allocation_base: Option<u64>,
}

/// The region-map query's answer: live rows ordered by base address, capped
/// at the query's declared row budget. The manifest fields the exit-time
/// snapshot named — the run's pid and the total bytes of its regions —
/// generalize into this answer (issue #76, roadmap R8e), so a consumer
/// migrating from the manifest reads them out of the answer instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionMapAnswer {
    /// The format version the region-map query names for its answer.
    pub format: String,
    /// The row budget the query declared, named by the answer beside it.
    pub cap: usize,
    /// The rows that fit into the answer.
    pub rows: Vec<RegionRow>,
    /// How many live rows the provider held before the cap: a consumer
    /// reads a truncated answer when this exceeds `rows.len()`.
    pub total_rows: usize,
    /// The pid of the process whose live rows these are: the run answering
    /// the query, spelled as the snapshot manifest spelled it.
    pub pid: u32,
    /// The bytes the provider's live rows carried before the cap. Guest
    /// memory bytes never ride the answer — this totals them, it carries
    /// none.
    pub total_bytes: u64,
}

impl RegionMapAnswer {
    /// The version of the region-map answer's format.
    pub const FORMAT: &'static str = "rine-region-map-v1";

    /// Build the answer from the provider's live rows: ordered by base
    /// address and capped at the query's `max_rows` budget. The answer
    /// names the answering process's pid and the total bytes the rows
    /// carried before the cap.
    pub fn capped(rows: Vec<RegionRow>, max_rows: usize) -> Self {
        let mut rows = rows;
        rows.sort_by_key(|row| row.address);
        let total_bytes = rows
            .iter()
            .fold(0u64, |sum, row| sum.saturating_add(row.size));
        let (rows, total_rows) = cap_rows(rows, max_rows);
        Self {
            format: Self::FORMAT.to_owned(),
            cap: max_rows,
            rows,
            total_rows,
            pid: std::process::id(),
            total_bytes,
        }
    }
}

/// The shape every state answer shares: an answer caps its rows at the
/// budget the query declared, and names the cap beside how many rows the
/// provider held before the cap.
fn cap_rows<Row>(mut rows: Vec<Row>, max_rows: usize) -> (Vec<Row>, usize) {
    let total_rows = rows.len();
    rows.truncate(max_rows);
    (rows, total_rows)
}

/// One live handle in the run's kernel-object handle space, as the run's
/// handle-created/closed traffic recorded it: the handle value, the kind
/// the creation spelled, and the detail that traffic carries (issue #74,
/// roadmap R8c).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandleRow {
    pub handle: i64,
    pub kind: String,
    pub detail: String,
}

/// The handle-table query's answer: live rows ordered by handle value,
/// capped at the query's declared row budget (issue #74, roadmap R8c).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandleTableAnswer {
    /// The format version the handle-table query names for its answer.
    pub format: String,
    /// The row budget the query declared, named by the answer beside it.
    pub cap: usize,
    /// The rows that fit into the answer.
    pub rows: Vec<HandleRow>,
    /// How many live handles the provider held before the cap: a consumer
    /// reads a truncated answer when this exceeds `rows.len()`.
    pub total_rows: usize,
}

impl HandleTableAnswer {
    /// The version of the handle-table answer's format.
    pub const FORMAT: &'static str = "rine-handle-table-v1";

    /// Build the answer from the provider's live handles: ordered by
    /// handle value and capped at the query's `max_rows` budget.
    pub fn capped(rows: Vec<HandleRow>, max_rows: usize) -> Self {
        let mut rows = rows;
        rows.sort_by_key(|row| row.handle);
        let (rows, total_rows) = cap_rows(rows, max_rows);
        Self {
            format: Self::FORMAT.to_owned(),
            cap: max_rows,
            rows,
            total_rows,
        }
    }
}

/// One thread of the run, as the run's thread-created and thread-exited
/// traffic recorded it. The thread id is the OS number the thread answers
/// `GetCurrentThreadId` with, and the same one the `ApiCall` rows stamp
/// beside their rows. The handle is the one its creation inserted, and the
/// entry point the one it named; the run's main thread spells its handle
/// -2. Once the thread has exited, the exit code the traffic named lands
/// on the row; the fold never drops the row (issue #75, roadmap R8d).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadRow {
    pub thread_id: u32,
    pub handle: i64,
    pub entry_point: u64,
    pub exit_code: Option<u32>,
}

/// The threads query's answer: rows ordered by thread id, capped at the
/// query's declared row budget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadsAnswer {
    /// The format version the threads query names for its answer.
    pub format: String,
    /// The row budget the query declared, named by the answer beside it.
    pub cap: usize,
    /// The rows that fit into the answer.
    pub rows: Vec<ThreadRow>,
    /// How many rows the provider held before the cap: a consumer reads a
    /// truncated answer when this exceeds `rows.len()`.
    pub total_rows: usize,
}

impl ThreadsAnswer {
    /// The version of the threads answer's format.
    pub const FORMAT: &'static str = "rine-threads-v1";

    /// Build the answer from the provider's thread rows: ordered by thread
    /// id and capped at the query's `max_rows` budget.
    pub fn capped(rows: Vec<ThreadRow>, max_rows: usize) -> Self {
        let mut rows = rows;
        rows.sort_by_key(|row| row.thread_id);
        let (rows, total_rows) = cap_rows(rows, max_rows);
        Self {
            format: Self::FORMAT.to_owned(),
            cap: max_rows,
            rows,
            total_rows,
        }
    }
}

/// One live child handle of the run, as the run's `CreateProcess`
/// handle-created traffic recorded it: the host pid the traffic spelled in
/// the handle detail, the handle the creation inserted, and — once the child
/// has one — the exit code the child-exited traffic stamped (issue #75,
/// roadmap R8d).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildRow {
    pub pid: u32,
    pub handle: i64,
    pub exit_code: Option<u32>,
}

/// The children query's answer: live rows ordered by handle value, capped at
/// the query's declared row budget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildrenAnswer {
    /// The format version the children query names for its answer.
    pub format: String,
    /// The row budget the query declared, named by the answer beside it.
    pub cap: usize,
    /// The rows that fit into the answer.
    pub rows: Vec<ChildRow>,
    /// How many live child handles the provider held before the cap: a
    /// consumer reads a truncated answer when this exceeds `rows.len()`.
    pub total_rows: usize,
}

impl ChildrenAnswer {
    /// The version of the children answer's format.
    pub const FORMAT: &'static str = "rine-children-v1";

    /// Build the answer from the provider's live child handles: ordered by
    /// handle value and capped at the query's `max_rows` budget.
    pub fn capped(rows: Vec<ChildRow>, max_rows: usize) -> Self {
        let total_rows = rows.len();
        let mut rows = rows;
        rows.sort_by_key(|row| row.handle);
        rows.truncate(max_rows);
        Self {
            format: Self::FORMAT.to_owned(),
            cap: max_rows,
            rows,
            total_rows,
        }
    }
}

/// One TLS slot live in the run, as the run's TLS alloc/free traffic
/// recorded it: the index `TlsAlloc` returned and `TlsFree` has not
/// released yet (issue #77, roadmap R8f).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlsRow {
    pub index: u32,
}

/// The TLS slots query's answer: live rows ordered by index, capped at the
/// query's declared row budget (issue #77, roadmap R8f).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlsSlotsAnswer {
    /// The format version the TLS slots query names for its answer.
    pub format: String,
    /// The row budget the query declared, named by the answer beside it.
    pub cap: usize,
    /// The rows that fit into the answer.
    pub rows: Vec<TlsRow>,
    /// How many live slots the provider held before the cap: a consumer
    /// reads a truncated answer when this exceeds `rows.len()`.
    pub total_rows: usize,
}

impl TlsSlotsAnswer {
    /// The version of the TLS slots answer's format.
    pub const FORMAT: &'static str = "rine-tls-slots-v1";

    /// Build the answer from the provider's live TLS slots: ordered by
    /// index and capped at the query's `max_rows` budget.
    pub fn capped(rows: Vec<TlsRow>, max_rows: usize) -> Self {
        let mut rows = rows;
        rows.sort_by_key(|row| row.index);
        let (rows, total_rows) = cap_rows(rows, max_rows);
        Self {
            format: Self::FORMAT.to_owned(),
            cap: max_rows,
            rows,
            total_rows,
        }
    }
}

/// The fake TEB/PEB query's answer (issue #77, roadmap R8f): the scalars of
/// the run's fake thread block and of the block it points at, as the
/// runtime's threading layer installed them — the bases a guest's
/// segment-based reads land on. A scalar answers once the threading layer
/// installed its block; before that install the answer names nothing.
/// Guest memory bytes never ride the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TebPebAnswer {
    /// The format version the fake TEB/PEB query names for its answer.
    pub format: String,
    /// The base of the run's fake thread block, or `None` before the
    /// threading layer installed it.
    pub teb: Option<u64>,
    /// The base of the fake process block the thread block points at, or
    /// `None` before the threading layer installed it.
    pub peb: Option<u64>,
}

impl TebPebAnswer {
    /// The version of the fake TEB/PEB answer's format.
    pub const FORMAT: &'static str = "rine-teb-peb-v1";
}

/// One live window of the run, as the run's window-handle traffic recorded
/// it: the HWND the traffic named, plus the class, title, and parent or
/// owner the traffic's detail spelled beside it (issue #79, roadmap R8h).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowRow {
    pub hwnd: i64,
    pub class_name: String,
    pub title: String,
    /// The HWND of the parent for a child window, or of the owner for an
    /// overlapped window, as the creation detail spelled it. `None` when the
    /// traffic carried no link — the run's top-level windows.
    pub parent: Option<i64>,
}

/// The windows query's answer: live rows ordered by HWND value, capped at
/// the query's declared row budget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowsAnswer {
    /// The format version the windows query names for its answer.
    pub format: String,
    /// The row budget the query declared, named by the answer beside it.
    pub cap: usize,
    /// The rows that fit into the answer.
    pub rows: Vec<WindowRow>,
    /// How many live windows the provider held before the cap: a consumer
    /// reads a truncated answer when this exceeds `rows.len()`.
    pub total_rows: usize,
}

impl WindowsAnswer {
    /// The version of the windows answer's format.
    pub const FORMAT: &'static str = "rine-windows-v1";

    /// Build the answer from the provider's live windows: ordered by HWND
    /// value and capped at the query's `max_rows` budget.
    pub fn capped(rows: Vec<WindowRow>, max_rows: usize) -> Self {
        let mut rows = rows;
        rows.sort_by_key(|row| row.hwnd);
        let (rows, total_rows) = cap_rows(rows, max_rows);
        Self {
            format: Self::FORMAT.to_owned(),
            cap: max_rows,
            rows,
            total_rows,
        }
    }
}

/// One live GDI object of the run, as the run's GDI handle traffic recorded
/// it: the handle the traffic named, the kind the traffic spelled
/// (bitmap, brush, pen, font, or stock object), and the device context that
/// selects the object, when one does (issue #79, roadmap R8h).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GdiObjectRow {
    pub handle: i64,
    pub kind: String,
    /// The handle of the device context that currently selects the object,
    /// or `None` when no device context selects it.
    pub selected_by: Option<i64>,
}

/// The GDI objects query's answer: live rows ordered by handle value, capped
/// at the query's declared row budget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GdiObjectsAnswer {
    /// The format version the GDI objects query names for its answer.
    pub format: String,
    /// The row budget the query declared, named by the answer beside it.
    pub cap: usize,
    /// The rows that fit into the answer.
    pub rows: Vec<GdiObjectRow>,
    /// How many live GDI objects the provider held before the cap: a
    /// consumer reads a truncated answer when this exceeds `rows.len()`.
    pub total_rows: usize,
}

impl GdiObjectsAnswer {
    /// The version of the GDI objects answer's format.
    pub const FORMAT: &'static str = "rine-gdi-objects-v1";

    /// Build the answer from the provider's live GDI objects: ordered by
    /// handle value and capped at the query's `max_rows` budget.
    pub fn capped(rows: Vec<GdiObjectRow>, max_rows: usize) -> Self {
        let mut rows = rows;
        rows.sort_by_key(|row| row.handle);
        let (rows, total_rows) = cap_rows(rows, max_rows);
        Self {
            format: Self::FORMAT.to_owned(),
            cap: max_rows,
            rows,
            total_rows,
        }
    }
}

// ── State query frames (issue #73, roadmap R8b) ─────────────────────────
// The same queries ride the connection the events already stream on,
// spelled as frames beside them: the consumer writes a query frame,
// and the run's answer frame lands between the event rows around it.

/// One query frame written on the connection the events ride (issue #73,
/// roadmap R8b): the query beside the identity its answer carries back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryFrame {
    pub id: u64,
    pub query: StateQuery,
}

/// The typed answer a query frame carries back: the very structs the
/// embedding lane returns, so a consumer without a socket sees nothing
/// new (issue #73, roadmap R8b).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateAnswer {
    RegionMap(RegionMapAnswer),
    HandleTable(HandleTableAnswer),
    Threads(ThreadsAnswer),
    Children(ChildrenAnswer),
    TlsSlots(TlsSlotsAnswer),
    TebPeb(TebPebAnswer),
    Windows(WindowsAnswer),
    GdiObjects(GdiObjectsAnswer),
}

/// One answer frame on the dev connection: either the typed answer, or a
/// typed refusal for a query the run cannot answer — never a dropped
/// connection or a hang (issue #73, roadmap R8b).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum QueryAnswer {
    #[serde(rename = "query_answer")]
    Answer { id: u64, answer: StateAnswer },
    #[serde(rename = "query_refused")]
    Refused {
        id: u64,
        query: String,
        reason: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(address: u64, size: u64, source: &str) -> RegionRow {
        RegionRow {
            address,
            size,
            source: source.to_owned(),
            ..Default::default()
        }
    }

    /// A row whose traffic carried the region record `VirtualQuery` answers
    /// (issue #78, roadmap R8g).
    fn region_row(address: u64, size: u64, source: &str) -> RegionRow {
        RegionRow {
            address,
            size,
            source: source.to_owned(),
            protect: Some(0x40),
            state: Some(0x30_00),
            region_type: Some(0x2_0000),
            allocation_base: Some(address),
        }
    }

    fn handle_row(handle: i64, kind: &str, detail: &str) -> HandleRow {
        HandleRow {
            handle,
            kind: kind.to_owned(),
            detail: detail.to_owned(),
        }
    }

    fn thread_row(
        thread_id: u32,
        handle: i64,
        entry_point: u64,
        exit_code: Option<u32>,
    ) -> ThreadRow {
        ThreadRow {
            thread_id,
            handle,
            entry_point,
            exit_code,
        }
    }

    fn child_row(pid: u32, handle: i64, exit_code: Option<u32>) -> ChildRow {
        ChildRow {
            pid,
            handle,
            exit_code,
        }
    }

    #[test]
    fn threads_answer_caps_at_the_query_budget_and_names_the_cap() {
        let answer = ThreadsAnswer::capped(
            vec![
                thread_row(101, 0x7400_0001, 0x1400, None),
                thread_row(60, -2, 0x1000, None),
                thread_row(97, 0x7400_0002, 0x1800, Some(7)),
            ],
            2,
        );
        assert_eq!(answer.cap, 2, "the answer names the budget it obeyed");
        assert_eq!(answer.total_rows, 3, "the store held three threads");
        let ids: Vec<u32> = answer.rows.iter().map(|row| row.thread_id).collect();
        assert_eq!(
            ids,
            [60, 97],
            "rows order by thread id, then the cap keeps the front"
        );
    }

    #[test]
    fn threads_answer_carries_its_format_version_and_names_no_guest_bytes() {
        let answer = ThreadsAnswer::capped(vec![thread_row(101, 0x7400_0001, 0x1400, Some(7))], 8);
        let json = serde_json::to_value(&answer).expect("the answer serializes");
        assert_eq!(
            json["format"], "rine-threads-v1",
            "the answer carries its format version"
        );
        assert_eq!(json["cap"], 8);
        assert_eq!(json["total_rows"], 1);
        // One row's fields are its typed state: the id, its handle, its
        // entry point, and the exit code once the thread has one. No field
        // can carry guest bytes.
        let mut keys: Vec<&str> = json["rows"][0]
            .as_object()
            .expect("a row object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(keys, ["entry_point", "exit_code", "handle", "thread_id"]);
        assert_eq!(json["rows"][0]["exit_code"], 7);
    }

    #[test]
    fn a_thread_row_names_no_exit_code_until_the_thread_exits() {
        let answer = ThreadsAnswer::capped(vec![thread_row(101, 0x7400_0001, 0x1400, None)], 8);
        let json = serde_json::to_value(&answer).expect("the answer serializes");
        assert!(
            json["rows"][0]["exit_code"].is_null(),
            "a live thread names no exit code"
        );
    }

    #[test]
    fn threads_query_round_trips_beside_the_dev_events() {
        let query = StateQuery::Threads { max_rows: 4 };
        let json = serde_json::to_string(&query).expect("the query serializes");
        assert_eq!(
            serde_json::from_str::<StateQuery>(&json).expect("the query round-trips"),
            query
        );
    }

    #[test]
    fn a_threads_answer_frame_carries_the_typed_answer() {
        let answer = QueryAnswer::Answer {
            id: 12,
            answer: StateAnswer::Threads(ThreadsAnswer::capped(
                vec![thread_row(101, 0x7400_0001, 0x1400, None)],
                8,
            )),
        };
        let json = serde_json::to_value(&answer).expect("the answer frame serializes");
        assert_eq!(json["type"], "query_answer");
        assert_eq!(json["id"], 12);
        assert_eq!(
            json["answer"]["threads"]["format"], "rine-threads-v1",
            "the socket answer carries the very struct the embedding lane returns"
        );
        assert!(json["answer"]["threads"]["rows"].is_array());
    }

    #[test]
    fn children_answer_caps_at_the_query_budget_and_names_the_cap() {
        let answer = ChildrenAnswer::capped(
            vec![
                child_row(4242, 0x102, None),
                child_row(4300, 0x100, Some(42)),
                child_row(4301, 0x104, None),
            ],
            2,
        );
        assert_eq!(answer.cap, 2, "the answer names the budget it obeyed");
        assert_eq!(answer.total_rows, 3, "the store held three child handles");
        let handles: Vec<i64> = answer.rows.iter().map(|row| row.handle).collect();
        assert_eq!(
            handles,
            [0x100, 0x102],
            "rows order by handle value, then the cap keeps the front"
        );
    }

    #[test]
    fn children_answer_carries_its_format_version_and_names_no_guest_bytes() {
        let answer = ChildrenAnswer::capped(vec![child_row(4242, 0x100, Some(42))], 8);
        let json = serde_json::to_value(&answer).expect("the answer serializes");
        assert_eq!(
            json["format"], "rine-children-v1",
            "the answer carries its format version"
        );
        assert_eq!(json["cap"], 8);
        assert_eq!(json["total_rows"], 1);
        // One row's fields are its typed state: the host pid the handle
        // traffic spelled, the handle, and the exit code once the child has
        // one. No field can carry guest bytes.
        let mut keys: Vec<&str> = json["rows"][0]
            .as_object()
            .expect("a row object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(keys, ["exit_code", "handle", "pid"]);
        assert_eq!(json["rows"][0]["pid"], 4242);
        assert_eq!(json["rows"][0]["exit_code"], 42);
    }

    #[test]
    fn a_child_row_names_no_exit_code_until_the_child_exits() {
        let answer = ChildrenAnswer::capped(vec![child_row(4242, 0x100, None)], 8);
        let json = serde_json::to_value(&answer).expect("the answer serializes");
        assert!(
            json["rows"][0]["exit_code"].is_null(),
            "a live child names no exit code"
        );
    }

    #[test]
    fn children_query_round_trips_beside_the_dev_events() {
        let query = StateQuery::Children { max_rows: 4 };
        let json = serde_json::to_string(&query).expect("the query serializes");
        assert_eq!(
            serde_json::from_str::<StateQuery>(&json).expect("the query round-trips"),
            query
        );
    }

    #[test]
    fn a_children_answer_frame_carries_the_typed_answer() {
        let answer = QueryAnswer::Answer {
            id: 13,
            answer: StateAnswer::Children(ChildrenAnswer::capped(
                vec![child_row(4242, 0x100, None)],
                8,
            )),
        };
        let json = serde_json::to_value(&answer).expect("the answer frame serializes");
        assert_eq!(json["type"], "query_answer");
        assert_eq!(json["id"], 13);
        assert_eq!(
            json["answer"]["children"]["format"], "rine-children-v1",
            "the socket answer carries the very struct the embedding lane returns"
        );
        assert!(json["answer"]["children"]["rows"].is_array());
    }

    #[test]
    fn child_exited_traffic_names_the_childs_host_pid_beside_its_exit_code() {
        let json = serde_json::to_value(DevEvent::ChildExited {
            pid: 4242,
            exit_code: 42,
        })
        .expect("the event serializes");
        assert_eq!(json["type"], "ChildExited");
        assert_eq!(json["pid"], 4242);
        assert_eq!(json["exit_code"], 42);
    }

    #[test]
    fn tls_slots_answer_caps_at_the_query_budget_and_names_the_cap() {
        let answer = TlsSlotsAnswer::capped(
            vec![
                TlsRow { index: 5 },
                TlsRow { index: 0 },
                TlsRow { index: 3 },
            ],
            2,
        );
        assert_eq!(answer.cap, 2, "the answer reports the budget");
        assert_eq!(answer.total_rows, 3, "the store held three live slots");
        let indices: Vec<u32> = answer.rows.iter().map(|row| row.index).collect();
        assert_eq!(
            indices,
            [0, 3],
            "the rows sort by index, and the cap drops what does not fit"
        );
    }

    #[test]
    fn a_tls_slots_answer_carries_its_format_version() {
        let answer = TlsSlotsAnswer::capped(vec![TlsRow { index: 7 }], 8);
        let json = serde_json::to_value(&answer).expect("the answer converts to JSON");
        assert_eq!(
            json["format"], "rine-tls-slots-v1",
            "the answer carries its format version"
        );
        assert_eq!(json["cap"], 8);
        assert_eq!(json["total_rows"], 1);
        let mut keys: Vec<&str> = json["rows"][0]
            .as_object()
            .expect("a row object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(
            keys,
            ["index"],
            "the row object carries only its live slot index"
        );
    }

    #[test]
    fn tls_slots_query_round_trips_beside_the_dev_events() {
        let query = StateQuery::TlsSlots { max_rows: 4 };
        let json = serde_json::to_string(&query).expect("the query converts to JSON");
        assert_eq!(
            serde_json::from_str::<StateQuery>(&json).expect("the query reads back from JSON"),
            query
        );
    }

    #[test]
    fn a_tls_slots_answer_frame_carries_the_typed_answer() {
        let answer = QueryAnswer::Answer {
            id: 14,
            answer: StateAnswer::TlsSlots(TlsSlotsAnswer::capped(vec![TlsRow { index: 2 }], 8)),
        };
        let json = serde_json::to_value(&answer).expect("the answer frame converts to JSON");
        assert_eq!(json["type"], "query_answer");
        assert_eq!(json["id"], 14);
        assert_eq!(
            json["answer"]["tls_slots"]["format"], "rine-tls-slots-v1",
            "the socket answer uses the same type as the embedding lane's method"
        );
        assert!(json["answer"]["tls_slots"]["rows"].is_array());
    }

    #[test]
    fn the_fake_teb_peb_query_round_trips_and_names_two_scalars() {
        let query = StateQuery::TebPeb {};
        let json = serde_json::to_string(&query).expect("the query converts to JSON");
        assert_eq!(
            serde_json::from_str::<StateQuery>(&json).expect("the query reads back from JSON"),
            query
        );

        let answer = TebPebAnswer {
            format: TebPebAnswer::FORMAT.to_owned(),
            teb: Some(0x7_0000_1000),
            peb: Some(0x7_0000_2000),
        };
        let json = serde_json::to_value(&answer).expect("the answer converts to JSON");
        assert_eq!(
            json["format"], "rine-teb-peb-v1",
            "the answer carries its format version"
        );
        assert_eq!(
            json["teb"], 0x7_0000_1000i64,
            "the answer carries the thread block base"
        );
        assert_eq!(
            json["peb"], 0x7_0000_2000i64,
            "the answer carries the process block base"
        );
        let mut keys: Vec<&str> = json
            .as_object()
            .expect("the answer object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(
            keys,
            ["format", "peb", "teb"],
            "the answer carries only the two block scalars and its format"
        );
    }

    #[test]
    fn an_uninstalled_fake_teb_answers_no_scalars() {
        let answer = TebPebAnswer {
            format: TebPebAnswer::FORMAT.to_owned(),
            teb: None,
            peb: None,
        };
        let json = serde_json::to_value(&answer).expect("the answer converts to JSON");
        assert!(
            json["teb"].is_null(),
            "the uninstalled answer has no scalars"
        );
        assert!(json["peb"].is_null());
    }

    #[test]
    fn a_teb_peb_answer_frame_carries_the_typed_answer() {
        let answer = QueryAnswer::Answer {
            id: 15,
            answer: StateAnswer::TebPeb(TebPebAnswer {
                format: TebPebAnswer::FORMAT.to_owned(),
                teb: Some(0x7_0000_1000),
                peb: Some(0x7_0000_2000),
            }),
        };
        let json = serde_json::to_value(&answer).expect("the answer frame converts to JSON");
        assert_eq!(json["type"], "query_answer");
        assert_eq!(json["id"], 15);
        assert_eq!(
            json["answer"]["teb_peb"]["format"], "rine-teb-peb-v1",
            "the socket answer uses the same type as the embedding lane's method"
        );
    }

    #[test]
    fn handle_table_answer_caps_at_the_query_budget_and_names_the_cap() {
        let answer = HandleTableAnswer::capped(
            vec![
                handle_row(0x104, "Mutex", "(unnamed)"),
                handle_row(0x100, "Event", "manual-reset"),
                handle_row(-1, "Process", "pid=4242, exe=guest.exe"),
            ],
            2,
        );
        assert_eq!(answer.cap, 2, "the answer names the budget it obeyed");
        assert_eq!(answer.total_rows, 3, "the store held three handles");
        let handles: Vec<i64> = answer.rows.iter().map(|row| row.handle).collect();
        assert_eq!(
            handles,
            [-1, 0x100],
            "rows order by handle value, then the cap keeps the front"
        );
    }

    #[test]
    fn handle_table_answer_carries_its_format_version_and_names_no_guest_bytes() {
        let answer = HandleTableAnswer::capped(vec![handle_row(0x100, "Event", "manual-reset")], 8);
        let json = serde_json::to_value(&answer).expect("the answer serializes");
        assert_eq!(
            json["format"], "rine-handle-table-v1",
            "the answer carries its format version"
        );
        assert_eq!(json["cap"], 8);
        assert_eq!(json["total_rows"], 1);
        // One row's fields are its typed state: the handle, its kind, and
        // the detail the traffic spelled. No field can carry guest bytes.
        let mut keys: Vec<&str> = json["rows"][0]
            .as_object()
            .expect("a row object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(keys, ["detail", "handle", "kind"]);
        assert_eq!(json["rows"][0]["kind"], "Event");
        assert_eq!(json["rows"][0]["detail"], "manual-reset");
    }

    #[test]
    fn handle_table_query_round_trips_beside_the_dev_events() {
        let query = StateQuery::HandleTable { max_rows: 4 };
        let json = serde_json::to_string(&query).expect("the query serializes");
        assert_eq!(
            serde_json::from_str::<StateQuery>(&json).expect("the query round-trips"),
            query
        );
    }

    #[test]
    fn a_handle_table_answer_frame_carries_the_typed_answer() {
        let answer = QueryAnswer::Answer {
            id: 9,
            answer: StateAnswer::HandleTable(HandleTableAnswer::capped(
                vec![handle_row(0x100, "Event", "manual-reset")],
                8,
            )),
        };
        let json = serde_json::to_value(&answer).expect("the answer frame serializes");
        assert_eq!(json["type"], "query_answer");
        assert_eq!(json["id"], 9);
        assert_eq!(
            json["answer"]["handle_table"]["format"], "rine-handle-table-v1",
            "the socket answer carries the very struct the embedding lane returns"
        );
        assert!(json["answer"]["handle_table"]["rows"].is_array());
    }

    #[test]
    fn region_map_answer_caps_at_the_query_budget_and_names_the_cap() {
        let answer = RegionMapAnswer::capped(
            vec![
                row(0x4000, 4096, "VirtualAlloc"),
                row(0x1000, 64, "HeapAlloc"),
                row(0x8000, 1, "PE Image"),
            ],
            2,
        );
        assert_eq!(answer.cap, 2, "the answer names the budget it obeyed");
        assert_eq!(answer.total_rows, 3, "the store held three rows");
        let addresses: Vec<u64> = answer.rows.iter().map(|row| row.address).collect();
        assert_eq!(
            addresses,
            [0x1000, 0x4000],
            "rows order by base address, then the cap keeps the front"
        );
    }

    #[test]
    fn a_region_map_answer_names_the_run_pid_and_total_bytes_beside_the_rows() {
        // The manifest fields the exit-time snapshot named — pid, total
        // bytes — generalize into the region-map answer (issue #76,
        // roadmap R8e), so a consumer migrating from the manifest parses
        // them out of the answer instead.
        let answer = RegionMapAnswer::capped(
            vec![
                row(0x1000, 64, "HeapAlloc"),
                row(0x4000, 4096, "VirtualAlloc"),
            ],
            8,
        );
        assert_eq!(
            answer.pid,
            std::process::id(),
            "the answer names the pid of the process whose live rows these are"
        );
        assert_eq!(
            answer.total_bytes, 4160,
            "the answer totals the bytes the live rows carry"
        );
        let json = serde_json::to_value(&answer).expect("the answer serializes");
        assert_eq!(json["pid"], std::process::id());
        assert_eq!(json["total_bytes"], 4160);
    }

    #[test]
    fn the_region_map_total_bytes_cover_the_rows_before_the_cap() {
        // The total names the bytes the provider held before the cap, the
        // same shape total_rows tells the row count.
        let answer = RegionMapAnswer::capped(
            vec![
                row(0x1000, 10, "a"),
                row(0x2000, 20, "b"),
                row(0x3000, 30, "c"),
            ],
            2,
        );
        assert_eq!(answer.rows.len(), 2, "the cap kept the front rows");
        assert_eq!(
            answer.total_bytes, 60,
            "the total covers every live row, capped rows included"
        );
    }

    #[test]
    fn region_map_answer_carries_its_format_version_and_names_no_guest_bytes() {
        let answer = RegionMapAnswer::capped(vec![row(0x1000, 64, "HeapAlloc")], 8);
        let json = serde_json::to_value(&answer).expect("the answer serializes");
        assert_eq!(
            json["format"], "rine-region-map-v1",
            "the answer carries its format version"
        );
        assert_eq!(json["cap"], 8);
        assert_eq!(json["total_rows"], 1);
        // One row's fields are its typed state: no field can carry guest
        // memory bytes. The record fields (issue #78, roadmap R8g) spell
        // numbers, never bytes.
        let mut keys: Vec<&str> = json["rows"][0]
            .as_object()
            .expect("a row object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "address",
                "allocation_base",
                "protect",
                "region_type",
                "size",
                "source",
                "state",
            ]
        );
    }

    #[test]
    fn region_rows_carry_the_region_record_the_alloc_traffic_carried() {
        // Issue #78 (roadmap R8g): alloc/free traffic carries the region
        // record, and the answer rows grow those fields so the answer and
        // a guest's own `VirtualQuery` agree on one record.
        let record = rine_types::dev_hooks::MemoryRegionTelemetry {
            protect: 0x40,
            state: 0x30_00,
            region_type: 0x2_0000,
            allocation_base: 0x40_00,
        };
        let event = serde_json::to_value(&DevEvent::MemoryAllocated {
            address: 0x40_00,
            size: 4096,
            source: "VirtualAlloc".to_owned(),
            region: Some(record),
            field_map: Vec::new(),
        })
        .expect("the alloc event serializes");
        assert_eq!(event["region"]["protect"], 0x40);
        assert_eq!(event["region"]["state"], 0x30_00);
        assert_eq!(event["region"]["region_type"], 0x2_0000);
        assert_eq!(event["region"]["allocation_base"], 0x40_00);
        let back: DevEvent = serde_json::from_value(event).expect("the alloc event round-trips");
        match back {
            DevEvent::MemoryAllocated { region, .. } => {
                assert_eq!(region, Some(record));
            }
            _ => panic!("the alloc event survives its round-trip"),
        }

        let answer = RegionMapAnswer::capped(vec![region_row(0x40_00, 4096, "VirtualAlloc")], 8);
        let json = serde_json::to_value(&answer).expect("the answer serializes");
        assert_eq!(json["rows"][0]["protect"], 0x40);
        assert_eq!(json["rows"][0]["state"], 0x30_00);
        assert_eq!(json["rows"][0]["region_type"], 0x2_0000);
        assert_eq!(json["rows"][0]["allocation_base"], 0x40_00);
    }

    #[test]
    fn an_alloc_row_carries_its_regions_field_map_and_names_no_guest_bytes() {
        // Issue #100 (roadmap R11a): the field map rides the alloc traffic
        // beside the region record, descriptors only.
        let map = vec![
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
        ];
        let event = serde_json::to_value(&DevEvent::MemoryAllocated {
            address: 0x40_00,
            size: 4096,
            source: "PE Image".to_owned(),
            region: None,
            field_map: map.clone(),
        })
        .expect("the alloc event serializes");
        let rows = event["field_map"]
            .as_array()
            .expect("the field map rides the row");
        assert_eq!(rows[0]["name"], "DOS header");
        assert_eq!(rows[0]["offset"], 0);
        assert_eq!(rows[0]["size"], 0x40);
        assert_eq!(rows[1]["name"], ".text");
        let mut keys: Vec<&str> = rows[0]
            .as_object()
            .expect("a descriptor row")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(
            keys,
            ["name", "offset", "size"],
            "a descriptor names its three fields and no value: no guest byte crosses"
        );
        let back: DevEvent = serde_json::from_value(event).expect("the alloc event round-trips");
        match back {
            DevEvent::MemoryAllocated { field_map, .. } => assert_eq!(field_map, map),
            _ => panic!("the alloc event survives its round-trip"),
        }
    }

    #[test]
    fn traffic_and_rows_that_name_no_region_record_keep_parsing_as_before() {
        // Issue #72 reserved schema room for the added fields: heap
        // traffic and a consumer's old rows keep parsing, and the region
        // record fields stay absent there.
        let old_alloc: DevEvent = serde_json::from_str(
            r#"{"type":"MemoryAllocated","address":4096,"size":64,"source":"HeapAlloc"}"#,
        )
        .expect("today's alloc rows still parse");
        match old_alloc {
            DevEvent::MemoryAllocated {
                region, field_map, ..
            } => {
                assert!(region.is_none());
                assert!(field_map.is_empty(), "an old row names no field map");
            }
            _ => panic!("the alloc event parses"),
        }
        let old_freed: DevEvent = serde_json::from_str(
            r#"{"type":"MemoryFreed","address":4096,"size":64,"source":"HeapFree"}"#,
        )
        .expect("today's free rows still parse");
        match old_freed {
            DevEvent::MemoryFreed { region, .. } => assert!(region.is_none()),
            _ => panic!("the free event parses"),
        }

        let old_row: RegionRow =
            serde_json::from_str(r#"{"address":4096,"size":64,"source":"HeapAlloc"}"#)
                .expect("today's region rows still parse");
        assert_eq!(old_row.protect, None);
        assert_eq!(old_row.state, None);
        assert_eq!(old_row.region_type, None);
        assert_eq!(old_row.allocation_base, None);
    }

    #[test]
    fn region_map_query_round_trips_beside_the_dev_events() {
        let query = StateQuery::RegionMap { max_rows: 4 };
        let json = serde_json::to_string(&query).expect("the query serializes");
        assert_eq!(
            serde_json::from_str::<StateQuery>(&json).expect("the query round-trips"),
            query
        );
    }

    #[test]
    fn a_query_frame_names_its_identity_beside_the_typed_query() {
        let frame = QueryFrame {
            id: 7,
            query: StateQuery::RegionMap { max_rows: 4 },
        };
        let json = serde_json::to_value(&frame).expect("the frame serializes");
        assert_eq!(json["id"], 7, "the answer carries this id back");
        assert_eq!(
            json["query"],
            serde_json::json!({ "query": "RegionMap", "max_rows": 4 }),
            "the frame carries the very query the embedding lane answers"
        );
        assert_eq!(
            serde_json::from_value::<QueryFrame>(json).expect("the frame round-trips"),
            frame
        );
    }

    #[test]
    fn answer_and_refusal_frames_answer_the_query_without_opening_the_connection() {
        let answer = QueryAnswer::Answer {
            id: 1,
            answer: StateAnswer::RegionMap(RegionMapAnswer::capped(
                vec![row(0x1000, 64, "HeapAlloc")],
                8,
            )),
        };
        let json = serde_json::to_value(&answer).expect("the answer frame serializes");
        assert_eq!(json["type"], "query_answer");
        assert_eq!(json["id"], 1);
        assert_eq!(json["answer"]["region_map"]["format"], "rine-region-map-v1");
        assert!(
            json["answer"]["region_map"].get("rows").is_some(),
            "the answer frame carries the same struct the embedded lane returns"
        );

        let refusal = QueryAnswer::Refused {
            id: 2,
            query: "handle-table".to_owned(),
            reason: "the run has no handle-table query".to_owned(),
        };
        let json = serde_json::to_value(&refusal).expect("the refusal frame serializes");
        assert_eq!(json["type"], "query_refused");
        assert_eq!(json["query"], "handle-table");
        assert_eq!(
            serde_json::from_value::<QueryAnswer>(json).expect("the refusal round-trips"),
            refusal
        );
    }

    fn window_row(hwnd: i64, class_name: &str, title: &str, parent: Option<i64>) -> WindowRow {
        WindowRow {
            hwnd,
            class_name: class_name.to_owned(),
            title: title.to_owned(),
            parent,
        }
    }

    fn gdi_object_row(handle: i64, kind: &str, selected_by: Option<i64>) -> GdiObjectRow {
        GdiObjectRow {
            handle,
            kind: kind.to_owned(),
            selected_by,
        }
    }

    #[test]
    fn windows_answer_caps_at_the_query_budget_and_names_the_cap() {
        let answer = WindowsAnswer::capped(
            vec![
                window_row(0x20_0002, "Button", "OK", Some(0x20_0000)),
                window_row(0x20_0000, "TestWindowClass", "Test Window", None),
                window_row(-1, "Static", "Label", Some(0x20_0000)),
            ],
            2,
        );
        assert_eq!(answer.cap, 2, "the answer names the budget it obeyed");
        assert_eq!(answer.total_rows, 3, "the store held three windows");
        let hwnds: Vec<i64> = answer.rows.iter().map(|row| row.hwnd).collect();
        assert_eq!(
            hwnds,
            [-1, 0x20_0000],
            "rows order by HWND value, then the cap keeps the front"
        );
    }

    #[test]
    fn windows_answer_carries_its_format_version_and_names_the_window_fields() {
        let answer = WindowsAnswer::capped(
            vec![window_row(
                0x20_0000,
                "TestWindowClass",
                "Test Window",
                Some(0x10_0000),
            )],
            8,
        );
        let json = serde_json::to_value(&answer).expect("the answer serializes");
        assert_eq!(
            json["format"], "rine-windows-v1",
            "the answer carries its format version"
        );
        assert_eq!(json["cap"], 8);
        assert_eq!(json["total_rows"], 1);
        let mut keys: Vec<&str> = json["rows"][0]
            .as_object()
            .expect("a row object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(keys, ["class_name", "hwnd", "parent", "title"]);
        assert_eq!(json["rows"][0]["class_name"], "TestWindowClass");
        assert_eq!(json["rows"][0]["title"], "Test Window");
        assert_eq!(json["rows"][0]["parent"], 0x10_0000);
    }

    #[test]
    fn a_window_row_answers_no_parent_link_for_a_top_level_window() {
        let answer = WindowsAnswer::capped(vec![window_row(0x100, "Widget", "", None)], 8);
        let json = serde_json::to_value(&answer).expect("the answer serializes");
        assert!(
            json["rows"][0]["parent"].is_null(),
            "a top-level window answers no parent link"
        );
    }

    #[test]
    fn windows_query_round_trips_beside_the_dev_events() {
        let query = StateQuery::Windows { max_rows: 4 };
        let json = serde_json::to_string(&query).expect("the query serializes");
        assert_eq!(
            serde_json::from_str::<StateQuery>(&json).expect("the query round-trips"),
            query
        );
    }

    #[test]
    fn a_windows_answer_frame_carries_the_typed_answer() {
        let answer = QueryAnswer::Answer {
            id: 11,
            answer: StateAnswer::Windows(WindowsAnswer::capped(
                vec![window_row(0x100, "TestWindowClass", "Test Window", None)],
                8,
            )),
        };
        let json = serde_json::to_value(&answer).expect("the answer frame serializes");
        assert_eq!(json["type"], "query_answer");
        assert_eq!(json["id"], 11);
        assert_eq!(
            json["answer"]["windows"]["format"], "rine-windows-v1",
            "the socket answer carries the very struct the embedding lane returns"
        );
        assert!(json["answer"]["windows"]["rows"].is_array());
    }

    #[test]
    fn gdi_objects_answer_caps_at_the_query_budget_and_names_the_cap() {
        let answer = GdiObjectsAnswer::capped(
            vec![
                gdi_object_row(0x1_0002, "GdiPen", None),
                gdi_object_row(0x1_0000, "GdiBitmap", Some(0x2_0000)),
                gdi_object_row(0x1_0001, "GdiBrush", Some(0x2_0000)),
            ],
            2,
        );
        assert_eq!(answer.cap, 2, "the answer names the budget it obeyed");
        assert_eq!(answer.total_rows, 3, "the store held three objects");
        let handles: Vec<i64> = answer.rows.iter().map(|row| row.handle).collect();
        assert_eq!(
            handles,
            [0x1_0000, 0x1_0001],
            "rows order by handle value, then the cap keeps the front"
        );
    }

    #[test]
    fn gdi_objects_answer_carries_its_format_version_and_names_the_selecting_dc() {
        let answer = GdiObjectsAnswer::capped(
            vec![gdi_object_row(0x1_0000, "GdiBitmap", Some(0x2_0000))],
            8,
        );
        let json = serde_json::to_value(&answer).expect("the answer serializes");
        assert_eq!(
            json["format"], "rine-gdi-objects-v1",
            "the answer carries its format version"
        );
        assert_eq!(json["cap"], 8);
        assert_eq!(json["total_rows"], 1);
        let mut keys: Vec<&str> = json["rows"][0]
            .as_object()
            .expect("a row object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(keys, ["handle", "kind", "selected_by"]);
        assert_eq!(json["rows"][0]["kind"], "GdiBitmap");
        assert_eq!(
            json["rows"][0]["selected_by"], 0x2_0000,
            "the row names the device context that selects the object"
        );
    }

    #[test]
    fn an_object_row_answers_no_selecting_dc_when_nothing_selects_it() {
        let answer = GdiObjectsAnswer::capped(vec![gdi_object_row(0x1_0000, "GdiBrush", None)], 8);
        let json = serde_json::to_value(&answer).expect("the answer serializes");
        assert!(
            json["rows"][0]["selected_by"].is_null(),
            "an object no device context selects answers no selecting DC"
        );
    }

    #[test]
    fn gdi_objects_query_round_trips_beside_the_dev_events() {
        let query = StateQuery::GdiObjects { max_rows: 4 };
        let json = serde_json::to_string(&query).expect("the query serializes");
        assert_eq!(
            serde_json::from_str::<StateQuery>(&json).expect("the query round-trips"),
            query
        );
    }

    #[test]
    fn a_gdi_objects_answer_frame_carries_the_typed_answer() {
        let answer = QueryAnswer::Answer {
            id: 12,
            answer: StateAnswer::GdiObjects(GdiObjectsAnswer::capped(
                vec![gdi_object_row(0x1_0000, "GdiBitmap", Some(0x2_0000))],
                8,
            )),
        };
        let json = serde_json::to_value(&answer).expect("the answer frame serializes");
        assert_eq!(json["type"], "query_answer");
        assert_eq!(json["id"], 12);
        assert_eq!(
            json["answer"]["gdi_objects"]["format"], "rine-gdi-objects-v1",
            "the socket answer carries the very struct the embedding lane returns"
        );
        assert!(json["answer"]["gdi_objects"]["rows"].is_array());
    }

    #[test]
    fn object_selection_traffic_names_the_dc_and_the_object_it_selected() {
        let event: DevEvent =
            serde_json::from_str(r#"{"type":"ObjectSelected","dc":131072,"object":65536}"#)
                .expect("the selection event parses");
        match event {
            DevEvent::ObjectSelected { dc, object } => {
                assert_eq!(dc, 0x2_0000);
                assert_eq!(object, 0x1_0000);
            }
            _ => panic!("the selection event parses"),
        }
        let json = serde_json::to_value(&DevEvent::ObjectSelected {
            dc: 0x2_0000,
            object: 0x1_0000,
        })
        .expect("the event serializes");
        assert_eq!(json["type"], "ObjectSelected");
    }
}
