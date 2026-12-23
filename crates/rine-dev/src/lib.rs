use serde::Serialize;

/// Accumulated snapshot of the runtime state, served to the frontend on demand.
#[derive(Debug, Clone, Default, Serialize)]
pub struct StateSnapshot {
    pub awaiting_executable_drop: bool,
    pub pe: Option<PeInfo>,
    pub config: Option<ConfigInfo>,
    pub imports: Option<ImportsInfo>,
    pub dll_registry_metrics: Option<DllRegistryMetricsInfo>,
    pub handles: Vec<HandleInfo>,
    pub threads: Vec<ThreadInfo>,
    /// Every call the recording wrapper streamed, in socket order and
    /// capped to the most recent rows (issue #47).
    pub calls: Vec<ApiCallInfo>,
    pub tls_slots: Vec<u32>,
    /// The last region-map answer read off the dev connection (issue #76,
    /// roadmap R8e): the memory tab renders its live rows instead of
    /// folding alloc/free events itself.
    pub memory_answer: Option<rine_channel::RegionMapAnswer>,
    pub memory_snapshot: Option<MemorySnapshotInfo>,
    pub dialog_calls: Vec<DialogCallInfo>,
    /// Every fault the dispatcher named, in stream order (issue #29).
    pub fault_records: Vec<rine_types::fault_record::FaultRecord>,
    pub exited: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PeInfo {
    pub exe_path: String,
    pub architecture: String,
    pub image_base: u64,
    pub image_size: u64,
    pub entry_rva: u64,
    pub relocation_delta: i64,
    pub sections: Vec<rine_channel::SectionInfo>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConfigInfo {
    pub config_path: String,
    pub windows_version: String,
    pub environment_overrides: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportsInfo {
    pub summaries: Vec<rine_channel::DllSummary>,
    pub total_resolved: usize,
    pub total_partial: usize,
    pub total_stubbed: usize,
    pub total_unimplemented: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct DllRegistryMetricsInfo {
    pub registered_dlls: usize,
    pub loaded_dlls: usize,
    pub name_lookups: usize,
    pub ordinal_lookups: usize,
    pub lazy_loads: usize,
    pub cache_hits: usize,
}

/// A tracked handle (open or closed).
#[derive(Debug, Clone, Serialize)]
pub struct HandleInfo {
    pub handle: i64,
    pub kind: String,
    pub detail: String,
    pub closed: bool,
}

/// A tracked thread (running or exited).
#[derive(Debug, Clone, Serialize)]
pub struct ThreadInfo {
    pub handle: i64,
    pub thread_id: u32,
    pub entry_point: u64,
    pub exit_code: Option<u32>,
}

/// One call the recording wrapper streamed through a DLL plugin export
/// (issue #47): the widened argument slots, the widened return, and the
/// thread id that joins the row to the `ThreadInfo` it ran on.
#[derive(Debug, Clone, Serialize)]
pub struct ApiCallInfo {
    pub dll: String,
    pub name: String,
    pub maturity: String,
    pub args: Vec<u64>,
    pub retval: Option<u64>,
    pub thread_id: u32,
}

/// The exit-time snapshot's file-backed lane (issue #76, roadmap R8e): the
/// manifest and blob paths the `MemorySnapshotReady` row named, kept so the
/// dashboard's hex viewer keeps reading them in chunks — through
/// `load_memory_snapshot_meta` and `read_memory_snapshot_chunk` — unchanged.
/// The region rows themselves now come from the region-map answer beside
/// them, not from the manifest file.
#[derive(Debug, Clone, Serialize)]
pub struct MemorySnapshotInfo {
    pub json_path: String,
    pub bin_path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DialogCallInfo {
    pub phase: String,
    pub api: String,
    pub theme: String,
    pub native_backend: String,
    pub windows_theme: String,
    pub success: Option<bool>,
    pub error_code: Option<u32>,
    pub selected_path: Option<String>,
}
