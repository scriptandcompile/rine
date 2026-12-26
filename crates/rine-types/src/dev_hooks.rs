//! Optional dev-mode hooks for runtime telemetry.
//!
//! When rine runs with `--dev`, a [`DevHook`] implementation is installed
//! that forwards handle/thread/TLS lifecycle events to the rine-dev
//! dashboard over the dev channel.  Without `--dev`, the global hook is
//! `None` and the inline checks compile to a single branch-not-taken.

use std::sync::OnceLock;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// Telemetry payload for opening a common-dialog API call.
#[derive(Debug, Clone, Copy)]
pub struct DialogOpenTelemetry<'a> {
    pub api: &'a str,
    pub theme: &'a str,
    pub native_backend: &'a str,
    pub windows_theme: &'a str,
}

/// Telemetry payload for the result of a common-dialog API call.
#[derive(Debug, Clone, Copy)]
pub struct DialogResultTelemetry<'a> {
    pub api: &'a str,
    pub theme: &'a str,
    pub native_backend: &'a str,
    pub windows_theme: &'a str,
    pub success: bool,
    pub error_code: u32,
    pub selected_path: Option<&'a str>,
}

/// Telemetry payload for one recorded call through a DLL plugin export
/// (issue #34). The wrapper fills this in; the bridge stamps the calling
/// thread's id onto the event it sends to the dev socket.
#[derive(Debug, Clone, Copy)]
pub struct ApiCallTelemetry<'a> {
    /// The DLL namespace the export answers through, e.g. `kernel32.dll`.
    pub dll: &'a str,
    /// The export name the guest resolved through the IAT.
    pub name: &'a str,
    /// The export's maturity tag: `implemented`, `partial`, or `stubbed`.
    pub maturity: &'static str,
    /// The call's scalar arguments, widened to `u64` slots.
    pub args: &'a [u64],
    /// The return value widened to `u64`, or `None` for a void export.
    pub retval: Option<u64>,
}

/// Telemetry payload for DLL registry counters.
#[derive(Debug, Clone, Copy)]
pub struct DllRegistryMetricsTelemetry {
    pub registered_dlls: usize,
    pub loaded_dlls: usize,
    pub name_lookups: usize,
    pub ordinal_lookups: usize,
    pub lazy_loads: usize,
    pub cache_hits: usize,
}

/// The region record the kernel32 image's region table answers for the
/// region an alloc/free traffic row names (issue #78, roadmap R8g): the
/// protection, state (`MEM_COMMIT`/`MEM_RESERVE` bits, or the state an
/// image region answers), type (`MEM_PRIVATE` or `MEM_IMAGE`), and the
/// base it was allocated at, as the table answers them when the traffic
/// runs — a later `VirtualProtect` leaves the traffic rows answering the
/// record their alloc made. Traffic for a region the region table never
/// heard of — a heap block, a C runtime allocation — names no record, so
/// the seam carries `None` beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct MemoryRegionTelemetry {
    pub protect: u32,
    pub state: u32,
    pub region_type: u32,
    pub allocation_base: u64,
}

/// One row of a region's *field map* (issue #100, roadmap R11a): a named
/// range of bytes in a region the runtime laid out itself, offset relative
/// to the region's base address. A descriptor names no value: a viewer
/// reads out the value each field carries from the snapshot blob the
/// manifest already points at, so a field map never carries guest bytes
/// over the wire (the bytes lane rule). Only the regions a runtime laid
/// out — the loader's mapped image, the threading layer's fake blocks —
/// carry a map; a heap block, a `VirtualAlloc` region or a stack names
/// no fields.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct FieldMapDescriptor {
    /// The field's name, spelled from the layout's own vocabulary: the
    /// name of a PE header structure, or a section's name.
    pub name: String,
    /// The field's offset from the region's base address.
    pub offset: u64,
    /// The number of bytes the field names.
    pub size: u64,
}

/// Trait implemented by the dev-channel bridge in `rine`.
///
/// All methods take `&self` — implementations must use interior
/// mutability (e.g. `Mutex<DevSender>`) for the underlying I/O.
pub trait DevHook: Send + Sync {
    /// A new handle was inserted into the handle table.
    fn on_handle_created(&self, handle: i64, kind: &str, detail: &str);
    /// A handle was removed from the handle table.
    fn on_handle_closed(&self, handle: i64);
    /// A new thread was created via `CreateThread`.
    fn on_thread_created(&self, handle: i64, thread_id: u32, entry_point: u64);
    /// A thread exited.
    fn on_thread_exited(&self, thread_id: u32, exit_code: u32);
    /// A child process the run `CreateProcess`ed exited: the kernel32
    /// image's `reap_child` names the child's host pid beside its exit
    /// code, so the state provider can stamp the exit code onto the child
    /// row it folded from the `CreateProcess` handle traffic (issue #75,
    /// roadmap R8d).
    /// The default no-op keeps a hook that does not watch child processes.
    fn on_child_exited(&self, _pid: u32, _exit_code: u32) {}
    /// A TLS slot was allocated.
    fn on_tls_allocated(&self, index: u32);
    /// A TLS slot was freed.
    fn on_tls_freed(&self, index: u32);
    /// A device context selected a GDI object (issue #79, roadmap R8h):
    /// gdi32's `SelectObject` names the device context handle and the
    /// object it now draws with, so the state provider can move the
    /// selection onto the object row its GDI handle traffic created.
    /// The default no-op keeps a hook that does not watch selections.
    fn on_object_selected(&self, _dc: i64, _object: i64) {}
    /// A memory region was allocated. `region` names the region record the
    /// run's `VirtualQuery` answers for the region (issue #78, roadmap
    /// R8g); traffic for a region the region table never heard of — a heap
    /// block, a C runtime allocation — passes `None`.
    fn on_memory_allocated(
        &self,
        address: u64,
        size: u64,
        source: &str,
        region: Option<MemoryRegionTelemetry>,
    );
    /// A memory region was freed. `region` names the record the freed
    /// region carried before its free dropped it from the region table.
    fn on_memory_freed(
        &self,
        address: u64,
        size: u64,
        source: &str,
        region: Option<MemoryRegionTelemetry>,
    );
    /// A common-dialog API call was opened/requested.
    fn on_dialog_opened(&self, opened: DialogOpenTelemetry<'_>);
    /// A common-dialog API call completed.
    fn on_dialog_result(&self, result: DialogResultTelemetry<'_>);
    /// A DLL registry metrics snapshot is available.
    fn on_dll_registry_metrics(&self, _metrics: DllRegistryMetricsTelemetry) {}
    /// A fault reached the dispatcher and named a [`FaultRecord`]: the
    /// record streams on the dev socket. The default no-op keeps a hook
    /// that does not stream from the crash lane's path.
    ///
    /// [`FaultRecord`]: crate::fault_record::FaultRecord
    fn on_fault_record(&self, _record: &crate::fault_record::FaultRecord) {}
    /// A guest call crossed a recording export wrapper (issue #34). The
    /// default no-op keeps a hook that does not trace API calls off the
    /// IAT hot path.
    fn on_api_call(&self, _call: ApiCallTelemetry<'_>) {}
    /// The process is about to exit.  Implementations should flush any
    /// buffered events and shut down the channel.
    fn on_process_exiting(&self, exit_code: i32);
}

// Owner: the runtime that installs the hook, before PE entry. Stays
// process-wide: the glossary keeps one global dev hook per process. It
// addresses no handle space — the slot holds the boxed hook itself
// (docs/singleton-inventory.md).
static DEV_HOOK: OnceLock<Box<dyn DevHook>> = OnceLock::new();

/// Install the global dev hook.  Must be called at most once (before PE
/// entry).  Returns `Err` if a hook was already installed.
pub fn set_dev_hook(hook: Box<dyn DevHook>) -> Result<(), Box<dyn DevHook>> {
    DEV_HOOK.set(hook)
}

/// Install a host-provided dev hook inside this module's copy of the hook
/// slot.  A dynamic provider (a plugin DLL) dlopens this symbol right after
/// its handshake, and the host hands it the very [`DevHook`] its own bridge
/// installed: the `dyn` fat pointer travels with the host's vtable, so every
/// `dev_notify!` in the plugin's code reaches the host's channel.
///
/// # Safety
///
/// `hook` must be a `&dyn DevHook` the host keeps alive for the process's
/// lifetime (the bridge outlives every provider that receives it).
///
/// The fat pointer is the point: it crosses the plugin seam carrying the
/// host's vtable, so this is deliberately not a C-shape pointer.
#[allow(improper_ctypes_definitions)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rine_install_host_dev_hook(hook: *mut dyn DevHook) -> std::ffi::c_int {
    if hook.is_null() {
        return 0;
    }
    let boxed = unsafe { Box::from_raw(hook) };
    DEV_HOOK.set(boxed).is_ok() as std::ffi::c_int
}

/// The export name a host looks up to reach [`rine_install_host_dev_hook`].
pub const RINE_HOST_DEV_HOOK_EXPORT: &[u8] = b"rine_install_host_dev_hook\0";

/// Get a reference to the installed dev hook, if any.
#[inline]
pub fn dev_hook() -> Option<&'static dyn DevHook> {
    DEV_HOOK.get().map(|h| h.as_ref())
}

/// Convenience macro: call a [`DevHook`] method if the hook is installed.
///
/// ```ignore
/// dev_notify!(on_handle_created(handle, "File", &path));
/// ```
#[macro_export]
macro_rules! dev_notify {
    ($method:ident ( $($arg:expr),* $(,)? )) => {
        if let Some(hook) = $crate::dev_hooks::dev_hook() {
            hook.$method($($arg),*);
        }
    };
}
