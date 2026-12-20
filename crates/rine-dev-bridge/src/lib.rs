use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rine_channel::{
    DevEvent, DevSender, DllSummary, ImportResolution, ImportResolutionKind, SectionInfo,
};
use rine_runtime_core::loader::{memory::LoadedImage, resolver::ResolutionReport};
use rine_runtime_core::pe::parser::{ParsedPe, PeFormat};
use rine_types::dev_hooks::{
    self, DevHook, DialogOpenTelemetry, DialogResultTelemetry, DllRegistryMetricsTelemetry,
};
use tracing::{info, warn};

pub trait DevEventSink: Send + Sync {
    fn send_event(&self, event: DevEvent);
}

pub trait DevBridgeObserver: Send + Sync + 'static {
    fn on_memory_allocated(
        &self,
        _sink: &dyn DevEventSink,
        _address: u64,
        _size: u64,
        _source: &str,
    ) {
    }

    fn on_memory_freed(&self, _sink: &dyn DevEventSink, _address: u64, _size: u64, _source: &str) {}

    fn on_process_exiting(&self, _sink: &dyn DevEventSink, _exit_code: i32) {}
}

#[derive(Debug, Default, Clone, Copy)]
pub struct NoopObserver;

impl DevBridgeObserver for NoopObserver {}

#[derive(Clone)]
pub struct DevBridge {
    sender: Arc<Mutex<DevSender>>,
}

impl DevEventSink for DevBridge {
    fn send_event(&self, event: DevEvent) {
        let _ = self.send(&event);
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
        let socket_path = std::env::var("RINE_DEV_SOCKET").ok()?;
        match Self::connect(std::path::Path::new(&socket_path)) {
            Ok(bridge) => {
                info!(runtime = runtime_name, "connected to rine-dev dashboard");
                bridge.install_global_hook(observer);
                Some(bridge)
            }
            Err(e) => {
                warn!(runtime = runtime_name, "failed to connect to rine-dev: {e}");
                None
            }
        }
    }

    pub fn connect(socket_path: &Path) -> io::Result<Self> {
        let sender = DevSender::connect(socket_path)?;
        Ok(Self {
            sender: Arc::new(Mutex::new(sender)),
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

    pub fn send(&self, event: &DevEvent) -> io::Result<()> {
        if let Ok(mut sender) = self.sender.lock() {
            sender.send(event)
        } else {
            Err(io::Error::other("failed to lock dev sender"))
        }
    }

    pub fn shutdown(&self) {
        if let Ok(mut sender) = self.sender.lock() {
            sender.shutdown();
        }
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
        self.bridge.send_event(DevEvent::HandleCreated {
            handle,
            kind: kind.to_owned(),
            detail: detail.to_owned(),
        });
    }

    fn on_handle_closed(&self, handle: i64) {
        self.bridge.send_event(DevEvent::HandleClosed { handle });
    }

    fn on_thread_created(&self, handle: i64, thread_id: u32, entry_point: u64) {
        self.bridge.send_event(DevEvent::ThreadCreated {
            handle,
            thread_id,
            entry_point,
        });
    }

    fn on_thread_exited(&self, thread_id: u32, exit_code: u32) {
        self.bridge.send_event(DevEvent::ThreadExited {
            thread_id,
            exit_code,
        });
    }

    fn on_tls_allocated(&self, index: u32) {
        self.bridge.send_event(DevEvent::TlsAllocated { index });
    }

    fn on_tls_freed(&self, index: u32) {
        self.bridge.send_event(DevEvent::TlsFreed { index });
    }

    fn on_memory_allocated(&self, address: u64, size: u64, source: &str) {
        self.observer
            .on_memory_allocated(&self.bridge, address, size, source);
        self.bridge.send_event(DevEvent::MemoryAllocated {
            address,
            size,
            source: source.to_owned(),
        });
    }

    fn on_memory_freed(&self, address: u64, size: u64, source: &str) {
        self.observer
            .on_memory_freed(&self.bridge, address, size, source);
        self.bridge.send_event(DevEvent::MemoryFreed {
            address,
            size,
            source: source.to_owned(),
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
