//! The dev bridge: the run's side of the dev-event channel, the global
//! dev hook that streams events over it, and the state provider that
//! answers query frames beside them.
//!
//! Modules: `provider` (the run's region store, exit-time snapshot
//! writer, and query answers).

mod provider;

pub use provider::{
    SnapshotObserver, children_answer, emit_snapshot_at_exit, fold_relayed_event,
    gdi_objects_answer, handle_table_answer, region_map_answer, teb_peb_answer, threads_answer,
    tls_slots_answer, track_alloc, track_fake_blocks, windows_answer,
};

use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rine_channel::{
    DevEvent, DevSender, DllSummary, ImportResolution, ImportResolutionKind, QueryHandler,
    SectionInfo, StateAnswer, StateQuery,
};
use rine_runtime_core::loader::{memory::LoadedImage, resolver::ResolutionReport};
use rine_runtime_core::pe::parser::{ParsedPe, PeFormat};
use rine_types::dev_hooks::{
    self, DevHook, DialogOpenTelemetry, DialogResultTelemetry, DllRegistryMetricsTelemetry,
};
use tracing::{info, warn};

pub trait DevEventSink: Send + Sync {
    fn send_event(&self, event: DevEvent);

    /// The run finished streaming: a sink still holding transport state
    /// the run has not flushed — the socket sender, for one — flushes it
    /// and closes the seam. The default stands: an in-process sink has
    /// nothing to close.
    fn shutdown(&self) {}
}

/// A bare callback is a sink: the shape a session driver hands its
/// `with_dev_event_sink` (issue #67).
impl<F: Fn(DevEvent) + Send + Sync> DevEventSink for F {
    fn send_event(&self, event: DevEvent) {
        (self)(event)
    }
}

pub trait DevBridgeObserver: Send + Sync + 'static {
    /// The run inserted a handle into the kernel-object handle table
    /// (issue #74, roadmap R8c): the kind names the handle space the
    /// object came from, and the detail is the free text the API spelled
    /// beside it.
    fn on_handle_created(
        &self,
        _sink: &dyn DevEventSink,
        _handle: i64,
        _kind: &str,
        _detail: &str,
    ) {
    }

    /// The run closed a handle it had inserted (issue #74, roadmap R8c).
    fn on_handle_closed(&self, _sink: &dyn DevEventSink, _handle: i64) {}

    /// The run created a thread (issue #75, roadmap R8d): the id is the OS
    /// number the thread answers `GetCurrentThreadId` with and the
    /// `ApiCall` rows stamp beside their rows.
    fn on_thread_created(
        &self,
        _sink: &dyn DevEventSink,
        _handle: i64,
        _thread_id: u32,
        _entry_point: u64,
    ) {
    }

    /// A thread of the run exited, naming its exit code beside the id the
    /// thread-created traffic named (issue #75, roadmap R8d).
    fn on_thread_exited(&self, _sink: &dyn DevEventSink, _thread_id: u32, _exit_code: u32) {}

    /// A child process the run `CreateProcess`ed exited (issue #75,
    /// roadmap R8d): the kernel32 image's `reap_child` names the child's
    /// host pid beside its exit code.
    fn on_child_exited(&self, _sink: &dyn DevEventSink, _pid: u32, _exit_code: u32) {}

    /// The run allocated a TLS slot (issue #77, roadmap R8f): the index
    /// `TlsAlloc` returned, live until its `TlsFree` lands and the state
    /// provider enumerates it while the run's traffic keeps it.
    fn on_tls_allocated(&self, _sink: &dyn DevEventSink, _index: u32) {}

    /// The run freed a TLS slot (issue #77, roadmap R8f): the provider
    /// drops the index the moment its free arrives, and traffic naming a
    /// slot the run never allocated drops nothing.
    fn on_tls_freed(&self, _sink: &dyn DevEventSink, _index: u32) {}

    /// A device context selected a GDI object (issue #79, roadmap R8h):
    /// the gdi32 image's `SelectObject` names the device context handle
    /// and the object it now draws with, so the provider moves the
    /// selection onto the object row its GDI handle traffic created.
    fn on_object_selected(&self, _sink: &dyn DevEventSink, _dc: i64, _object: i64) {}

    /// The run allocated a memory region. `region` names the region record
    /// the run's `VirtualQuery` answers for it (issue #78, roadmap R8g);
    /// traffic for a region the region table never heard of — a heap
    /// block, a C runtime allocation — carries `None`.
    fn on_memory_allocated(
        &self,
        _sink: &dyn DevEventSink,
        _address: u64,
        _size: u64,
        _source: &str,
        _region: Option<rine_types::dev_hooks::MemoryRegionTelemetry>,
    ) {
    }

    /// The run freed a memory region, naming the record the freed region
    /// carried before its free dropped it from the region table (issue
    /// #78, roadmap R8g).
    fn on_memory_freed(
        &self,
        _sink: &dyn DevEventSink,
        _address: u64,
        _size: u64,
        _source: &str,
        _region: Option<rine_types::dev_hooks::MemoryRegionTelemetry>,
    ) {
    }

    fn on_process_exiting(&self, _sink: &dyn DevEventSink, _exit_code: i32) {}
}

#[derive(Debug, Default, Clone, Copy)]
pub struct NoopObserver;

impl DevBridgeObserver for NoopObserver {}

/// The socket's sender, spelled as an event sink: the transport behind the
/// CLI's `--dev` dashboard lane.
struct SocketSender {
    sender: Arc<Mutex<DevSender>>,
}

impl DevEventSink for SocketSender {
    fn send_event(&self, event: DevEvent) {
        if let Ok(mut sender) = self.sender.lock() {
            let _ = sender.send(&event);
        }
    }

    fn shutdown(&self) {
        if let Ok(mut sender) = self.sender.lock() {
            sender.shutdown();
        }
    }
}

/// Answer one inbound query frame from the provider store beside the
/// channel (issue #73, roadmap R8b): the region map, the handle table,
/// the threads and the children answer with the live rows this runtime
/// owns, in the very structs the embedding lane returns. A query this
/// runtime does not know names here its reason, and the reader writes
/// that refusal back instead of dropping it.
///
/// The rows answered are the running session's own (issue #90, roadmap
/// R10c): while a session owns the run, the query answers from the
/// store of the bundle that session installed; where no host accessor
/// resolves, it answers from the store of this image's private bundle,
/// and the x86 helper answers from the store of the bundle its own run
/// installs.
fn answer_state_query(query: StateQuery) -> Result<StateAnswer, String> {
    let session = rine_types::session_state::session_state_or_local();
    match query {
        StateQuery::RegionMap { max_rows } => {
            Ok(StateAnswer::RegionMap(region_map_answer(session, max_rows)))
        }
        StateQuery::HandleTable { max_rows } => Ok(StateAnswer::HandleTable(handle_table_answer(
            session,
            max_rows,
        ))),
        StateQuery::Threads { max_rows } => {
            Ok(StateAnswer::Threads(threads_answer(session, max_rows)))
        }
        StateQuery::Children { max_rows } => {
            Ok(StateAnswer::Children(children_answer(session, max_rows)))
        }
        StateQuery::TlsSlots { max_rows } => {
            Ok(StateAnswer::TlsSlots(tls_slots_answer(session, max_rows)))
        }
        StateQuery::TebPeb {} => Ok(StateAnswer::TebPeb(teb_peb_answer(session))),
        StateQuery::Windows { max_rows } => {
            Ok(StateAnswer::Windows(windows_answer(session, max_rows)))
        }
        StateQuery::GdiObjects { max_rows } => {
            Ok(StateAnswer::GdiObjects(gdi_objects_answer(session, max_rows)))
        }
    }
}

/// One event, every registered sink (issue #67): a session that
/// registers both the dashboard socket and an in-process callback gets
/// each row on both, and one global hook feeds this fan-out.
struct FanOut {
    sinks: Vec<Arc<dyn DevEventSink>>,
}

impl DevEventSink for FanOut {
    fn send_event(&self, event: DevEvent) {
        for sink in &self.sinks {
            sink.send_event(event.clone());
        }
    }

    fn shutdown(&self) {
        for sink in &self.sinks {
            sink.shutdown();
        }
    }
}

#[derive(Clone)]
pub struct DevBridge {
    sink: Arc<dyn DevEventSink>,
}

impl DevEventSink for DevBridge {
    fn send_event(&self, event: DevEvent) {
        self.sink.send_event(event);
    }

    fn shutdown(&self) {
        self.sink.shutdown();
    }
}

impl DevBridge {
    pub fn init_from_env(runtime_name: &str) -> Option<Self> {
        Self::init_from_env_with_observer(runtime_name, NoopObserver)
    }

    pub fn init_from_env_with_observer<O>(runtime_name: &str, observer: O) -> Option<Self>
    where
        O: DevBridgeObserver,
    {
        Self::init_from_env_with_observer_and_sink(runtime_name, observer, None)
    }

    /// Build the run's dev channel from both sink seams (issue #67,
    /// roadmap R7c): the `RINE_DEV_SOCKET` spelling the CLI `--dev` bridge
    /// still uses, and the in-process sink a session driver registered.
    /// A channel exists when either names one, and this installs one
    /// global hook over the fan-out, so `dev_notify!` traffic — thread
    /// lifecycle, the recording wrapper's ApiCall rows, fault records —
    /// reaches every sink beside the structured events the channel itself
    /// sends. A driver registering both gets each event on both.
    pub fn init_from_env_with_observer_and_sink<O>(
        runtime_name: &str,
        observer: O,
        in_process_sink: Option<Arc<dyn DevEventSink>>,
    ) -> Option<Self>
    where
        O: DevBridgeObserver,
    {
        let socket: Option<Arc<dyn DevEventSink>> = match std::env::var("RINE_DEV_SOCKET") {
            Ok(socket_path) => match Self::connect(std::path::Path::new(&socket_path)) {
                Ok(bridge) => {
                    info!(runtime = runtime_name, "connected to rine-dev dashboard");
                    Some(bridge.sink)
                }
                Err(e) => {
                    warn!(runtime = runtime_name, "failed to connect to rine-dev: {e}");
                    None
                }
            },
            Err(_) => None,
        };

        let mut sinks: Vec<Arc<dyn DevEventSink>> = Vec::new();
        sinks.extend(socket);
        sinks.extend(in_process_sink);
        if sinks.is_empty() {
            return None;
        }
        let sink: Arc<dyn DevEventSink> = if sinks.len() == 1 {
            sinks.remove(0)
        } else {
            Arc::new(FanOut { sinks })
        };
        let bridge = Self { sink };
        bridge.install_global_hook(observer);
        Some(bridge)
    }

    pub fn connect(socket_path: &Path) -> io::Result<Self> {
        let sender = Arc::new(Mutex::new(DevSender::connect(socket_path)?));
        // The socket's query lane (issue #73, roadmap R8b): a reader
        // beside the connection answers inbound query frames from the
        // provider store, and the answer frames ride the events'
        // connection until the run's write-half shutdown closes them.
        let handler: QueryHandler = Arc::new(answer_state_query);
        DevSender::spawn_query_reader(&sender, handler)?;
        Ok(Self {
            sink: Arc::new(SocketSender { sender }),
        })
    }

    pub fn install_global_hook<O>(&self, observer: O)
    where
        O: DevBridgeObserver,
    {
        let hook = ChannelDevHook {
            bridge: self.clone(),
            observer: Arc::new(observer),
        };
        // The same hook travels into every dynamic provider this process
        // dlopens, so plugin `dev_notify!` calls reach this channel.
        register_provider_hook(&hook);
        if dev_hooks::set_dev_hook(Box::new(hook)).is_err() {
            warn!("dev hook already installed; skipping duplicate bridge hook registration");
        }
    }

    /// Forward one event to every registered sink at once. A sink that
    /// cannot receive it drops its copy: the dev channel never fails a run
    /// over telemetry.
    pub fn send(&self, event: &DevEvent) {
        self.sink.send_event(event.clone());
    }

    pub fn shutdown(&self) {
        self.sink.shutdown();
    }
}

#[derive(Clone)]
struct ChannelDevHook {
    bridge: DevBridge,
    observer: Arc<dyn DevBridgeObserver>,
}

/// Publishes this process's channel hook for dynamic providers (plugin
/// DLLs). Every provider the process dlopens installs a copy into its own
/// dev-hook slot, so `dev_notify!` in plugin code reaches the dashboard.
pub(crate) fn register_provider_hook(hook: &ChannelDevHook) {
    if HOST_CHANNEL_HOOK.set(hook.clone()).is_ok() {
        rine_dlls::dynamic_provider::set_host_dev_hook_supplier(provider_hook_boxed);
    }
}

// Owner: the host binary's dashboard bridge. Stays process-wide: one bridge
// serves the process's providers — the dev bridge's named reason. It
// addresses no handle space: the slot holds a channel-hook clone
// (docs/singleton-inventory.md).
static HOST_CHANNEL_HOOK: std::sync::OnceLock<ChannelDevHook> = std::sync::OnceLock::new();

/// A fresh heap copy of the host channel, for one provider to own.
fn provider_hook_boxed() -> *mut dyn rine_types::dev_hooks::DevHook {
    let channel = HOST_CHANNEL_HOOK
        .get()
        .expect("the supplier is registered with the channel set");
    let boxed: Box<dyn rine_types::dev_hooks::DevHook> = Box::new(channel.clone());
    Box::into_raw(boxed)
}

impl DevHook for ChannelDevHook {
    fn on_handle_created(&self, handle: i64, kind: &str, detail: &str) {
        self.observer
            .on_handle_created(&self.bridge, handle, kind, detail);
        self.bridge.send_event(DevEvent::HandleCreated {
            handle,
            kind: kind.to_owned(),
            detail: detail.to_owned(),
        });
    }

    fn on_handle_closed(&self, handle: i64) {
        self.observer.on_handle_closed(&self.bridge, handle);
        self.bridge.send_event(DevEvent::HandleClosed { handle });
    }

    fn on_thread_created(&self, handle: i64, thread_id: u32, entry_point: u64) {
        self.observer
            .on_thread_created(&self.bridge, handle, thread_id, entry_point);
        self.bridge.send_event(DevEvent::ThreadCreated {
            handle,
            thread_id,
            entry_point,
        });
    }

    fn on_thread_exited(&self, thread_id: u32, exit_code: u32) {
        self.observer
            .on_thread_exited(&self.bridge, thread_id, exit_code);
        self.bridge.send_event(DevEvent::ThreadExited {
            thread_id,
            exit_code,
        });
    }

    fn on_child_exited(&self, pid: u32, exit_code: u32) {
        self.observer.on_child_exited(&self.bridge, pid, exit_code);
        self.bridge
            .send_event(DevEvent::ChildExited { pid, exit_code });
    }

    fn on_tls_allocated(&self, index: u32) {
        self.observer.on_tls_allocated(&self.bridge, index);
        self.bridge.send_event(DevEvent::TlsAllocated { index });
    }

    fn on_tls_freed(&self, index: u32) {
        self.observer.on_tls_freed(&self.bridge, index);
        self.bridge.send_event(DevEvent::TlsFreed { index });
    }

    fn on_object_selected(&self, dc: i64, object: i64) {
        self.observer.on_object_selected(&self.bridge, dc, object);
        self.bridge
            .send_event(DevEvent::ObjectSelected { dc, object });
    }

    fn on_memory_allocated(
        &self,
        address: u64,
        size: u64,
        source: &str,
        region: Option<rine_types::dev_hooks::MemoryRegionTelemetry>,
    ) {
        self.observer
            .on_memory_allocated(&self.bridge, address, size, source, region);
        self.bridge.send_event(DevEvent::MemoryAllocated {
            address,
            size,
            source: source.to_owned(),
            region,
            // The dev-hook traffic this seam folds names no field map: a
            // map belongs to the run's laid-out regions, and the producers
            // that carry one — the launcher's image row — hand the event to
            // the channel directly (issue #100, roadmap R11a).
            field_map: Vec::new(),
        });
    }

    fn on_memory_freed(
        &self,
        address: u64,
        size: u64,
        source: &str,
        region: Option<rine_types::dev_hooks::MemoryRegionTelemetry>,
    ) {
        self.observer
            .on_memory_freed(&self.bridge, address, size, source, region);
        self.bridge.send_event(DevEvent::MemoryFreed {
            address,
            size,
            source: source.to_owned(),
            region,
        });
    }

    fn on_dialog_opened(&self, opened: DialogOpenTelemetry<'_>) {
        self.bridge.send_event(DevEvent::DialogOpened {
            api: opened.api.to_owned(),
            theme: opened.theme.to_owned(),
            native_backend: opened.native_backend.to_owned(),
            windows_theme: opened.windows_theme.to_owned(),
        });
    }

    fn on_dialog_result(&self, result: DialogResultTelemetry<'_>) {
        self.bridge.send_event(DevEvent::DialogResult {
            api: result.api.to_owned(),
            theme: result.theme.to_owned(),
            native_backend: result.native_backend.to_owned(),
            windows_theme: result.windows_theme.to_owned(),
            success: result.success,
            error_code: result.error_code,
            selected_path: result.selected_path.map(str::to_owned),
        });
    }

    fn on_fault_record(&self, record: &rine_types::fault_record::FaultRecord) {
        self.bridge.send_event(DevEvent::FaultRecord {
            record: record.clone(),
        });
    }

    fn on_api_call(&self, call: rine_types::dev_hooks::ApiCallTelemetry<'_>) {
        // The wrapper baked the scalar slots; the bridge stamps the calling
        // thread's id host-side.
        self.bridge.send_event(DevEvent::ApiCall {
            dll: call.dll.to_owned(),
            name: call.name.to_owned(),
            maturity: call.maturity.to_owned(),
            args: call.args.to_vec(),
            retval: call.retval,
            thread_id: calling_thread_id(),
        });
    }

    fn on_dll_registry_metrics(&self, metrics: DllRegistryMetricsTelemetry) {
        self.bridge.send_event(DevEvent::DllRegistryMetrics {
            registered_dlls: metrics.registered_dlls,
            loaded_dlls: metrics.loaded_dlls,
            name_lookups: metrics.name_lookups,
            ordinal_lookups: metrics.ordinal_lookups,
            lazy_loads: metrics.lazy_loads,
            cache_hits: metrics.cache_hits,
        });
    }

    fn on_process_exiting(&self, exit_code: i32) {
        let tid = calling_thread_id();
        // The exit seam names the main thread's exit code even for a run
        // that never ran a recording `ExitProcess` wrapper: the threads
        // answer stamps the row the same way `on_thread_exited` would.
        self.observer
            .on_thread_exited(&self.bridge, tid, exit_code as u32);
        self.bridge.send_event(DevEvent::ThreadExited {
            thread_id: tid,
            exit_code: exit_code as u32,
        });
        self.observer.on_process_exiting(&self.bridge, exit_code);
        self.bridge
            .send_event(DevEvent::ProcessExited { exit_code });
        self.bridge.shutdown();
    }
}

/// The calling thread's id, straight from the kernel, that a few dev events
/// stamp when the bridge itself names who called (issue #34).
fn calling_thread_id() -> u32 {
    // `SYS_gettid`, the syscall `on_process_exiting` already reaches for.
    unsafe { libc::syscall(libc::SYS_gettid) as u32 }
}

pub fn pe_loaded_event(exe_path: &Path, parsed: &ParsedPe, image: &LoadedImage) -> DevEvent {
    DevEvent::PeLoaded {
        exe_path: exe_path.display().to_string(),
        architecture: architecture_name(parsed.format).to_owned(),
        image_base: image.base().as_usize() as u64,
        image_size: image.size() as u64,
        entry_rva: parsed.pe.entry as u64,
        relocation_delta: image.base().as_usize() as i64 - parsed.pe.image_base as i64,
        sections: parsed
            .pe
            .sections
            .iter()
            .map(|section| SectionInfo {
                name: String::from_utf8_lossy(&section.name)
                    .trim_end_matches('\0')
                    .to_string(),
                virtual_address: section.virtual_address as u64,
                virtual_size: section.virtual_size as u64,
                characteristics: section.characteristics,
            })
            .collect(),
    }
}

pub fn imports_resolved_event(report: &ResolutionReport) -> DevEvent {
    DevEvent::ImportsResolved {
        summaries: report
            .dll_summaries
            .iter()
            .map(|dll| DllSummary {
                dll_name: dll.dll_name.clone(),
                delay_load: dll.delay_load,
                resolved: dll.resolved,
                partial: dll.partial,
                stubbed: dll.stubbed,
                unimplemented: dll.unimplemented,
                imports: dll
                    .imports
                    .iter()
                    .map(|entry| ImportResolution {
                        name: entry.name.clone(),
                        kind: match entry.kind {
                            rine_runtime_core::loader::resolver::ImportResolutionKind::Implemented => {
                                ImportResolutionKind::Implemented
                            }
                            rine_runtime_core::loader::resolver::ImportResolutionKind::Partial => {
                                ImportResolutionKind::Partial
                            }
                            rine_runtime_core::loader::resolver::ImportResolutionKind::Stubbed => {
                                ImportResolutionKind::Stubbed
                            }
                            rine_runtime_core::loader::resolver::ImportResolutionKind::Unimplemented => {
                                ImportResolutionKind::Unimplemented
                            }
                        },
                    })
                    .collect(),
            })
            .collect(),
        total_resolved: report.total_resolved,
        total_partial: report.total_partial,
        total_stubbed: report.total_stubbed,
        total_unimplemented: report.total_unimplemented,
    }
}

fn architecture_name(format: PeFormat) -> &'static str {
    match format {
        PeFormat::Pe32 => "32-bit (PE32 / x86)",
        PeFormat::Pe32Plus => "64-bit (PE32+ / x64)",
    }
}
