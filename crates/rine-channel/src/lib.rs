mod receiver;
mod sender;
mod window_host;

pub use receiver::DevReceiver;
pub use sender::DevSender;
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
