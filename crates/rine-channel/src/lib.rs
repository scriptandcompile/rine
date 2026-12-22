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
    TlsAllocated {
        index: u32,
    },
    TlsFreed {
        index: u32,
    },
    MemoryAllocated {
        address: u64,
        size: u64,
        source: String,
    },
    MemoryFreed {
        address: u64,
        size: u64,
        source: String,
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
}

/// One live region of the guest's address space, as the run's alloc/free
/// traffic recorded it: the region's base address, its size, and the source
/// that mapped it. The row names no guest memory bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionRow {
    pub address: u64,
    pub size: u64,
    pub source: String,
}

/// The region-map query's answer: live rows ordered by base address, capped
/// at the query's declared row budget.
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
}

impl RegionMapAnswer {
    /// The version of the region-map answer's format.
    pub const FORMAT: &'static str = "rine-region-map-v1";

    /// Build the answer from the provider's live rows: ordered by base
    /// address and capped at the query's `max_rows` budget.
    pub fn capped(rows: Vec<RegionRow>, max_rows: usize) -> Self {
        let total_rows = rows.len();
        let mut rows = rows;
        rows.sort_by_key(|row| row.address);
        rows.truncate(max_rows);
        Self {
            format: Self::FORMAT.to_owned(),
            cap: max_rows,
            rows,
            total_rows,
        }
    }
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
        }
    }

    fn handle_row(handle: i64, kind: &str, detail: &str) -> HandleRow {
        HandleRow {
            handle,
            kind: kind.to_owned(),
            detail: detail.to_owned(),
        }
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
        // memory bytes.
        let mut keys: Vec<&str> = json["rows"][0]
            .as_object()
            .expect("a row object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(keys, ["address", "size", "source"]);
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
}
