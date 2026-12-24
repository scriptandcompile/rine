use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char};
use std::path::{Path, PathBuf};
use std::ptr;
use std::str::Utf8Error;

use libloading::{Library, Symbol};
use thiserror::Error;

use crate::{DllPlugin, Export};

pub const DYNAMIC_PROVIDER_ABI_VERSION: u32 = 1;
/// ABI v2 (issue #58): every v2 export entry names beside `kind`/`status`
/// the role it declares for the DLL slot, and carries the original-function
/// slot a call-through spy will tail-call. Providers never claim v2 in a v1
/// descriptor: the entrypoint the host finds names the entry layout.
pub const DYNAMIC_PROVIDER_ABI_VERSION_V2: u32 = 2;
pub const DYNAMIC_PROVIDER_ENTRYPOINT: &str = "rine_dynamic_provider_v1";
/// The v2 entrypoint: same shape, entries of type
/// [`DynamicProviderExportV2`]. A provider exporting this symbol is read by
/// its v2 descriptor; a provider exporting only v1 keeps loading unchanged.
pub const DYNAMIC_PROVIDER_ENTRYPOINT_V2: &str = "rine_dynamic_provider_v2";

pub type DynamicProviderEntrypoint = unsafe extern "C" fn() -> *const DynamicProviderDescriptor;

/// A supplier for the host dev hook every provider loaded after this point
/// installs into its own process-wide hook slot (see
/// `rine_types::dev_hooks::RINE_HOST_DEV_HOOK_EXPORT`).
///
/// The supplier boxes a fresh copy per call: each plugin owns the hook it
/// drops into its static, so no allocation is shared across plugins.
/// A host dev hook handed to a plugin as a raw owned pointer: the plugin's
/// installer export takes it back over the FFI seam (see
/// `rine_types::dev_hooks::rine_install_host_dev_hook`).
pub type HostDevHookPtr = *mut dyn rine_types::dev_hooks::DevHook;

/// Boxes a fresh copy per call: each plugin owns the hook it drops into
/// its static, so no allocation is shared across plugins.
pub fn set_host_dev_hook_supplier(supplier: fn() -> HostDevHookPtr) {
    let _ = HOST_DEV_HOOK.set(supplier);
}

/// The plugin export every loaded provider calls to install the host hook.
const HOST_DEV_HOOK_INSTALL: &[u8] = b"rine_install_host_dev_hook\0";

// Owner: the host binary's dev-hook supplier, installed through the export
// every provider loads. Stays process-wide: a published seam over the one
// global dev hook, addressing no handle space.
static HOST_DEV_HOOK: std::sync::OnceLock<fn() -> HostDevHookPtr> = std::sync::OnceLock::new();

/// The host's exit-code stage (see `rine_types::process_exit_hook`): the
/// launcher publishes it once, and every provider loaded after that
/// installs it into the plugin's own copy of that module, so a guest
/// `TerminateProcess` served from plugin code ends the process through the
/// launcher — where the staged run record is.
pub fn set_host_process_exit_hook(hook: rine_types::process_exit_hook::ProcessExitHook) {
    let slot = hook as *const () as usize;
    HOST_PROCESS_EXIT_HOOK.store(slot, std::sync::atomic::Ordering::Release);
}

// Owner: the host's exit-code stage, published by the launcher and
// installed into each plugin image. Stays process-wide: a published seam,
// one function address, no handle space.
static HOST_PROCESS_EXIT_HOOK: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// The plugin export every loaded provider calls to install the host's
/// exit-code stage.
const PROCESS_EXIT_HOOK_INSTALL: &[u8] = b"rine_install_host_process_exit_hook\0";

/// The run's config-file DLL providers (issue #59): the launcher publishes
/// them once, before it opens any provider library, and every provider
/// loaded after that installs them into the plugin's own copy of that
/// module, so a guest's runtime `GetProcAddress` and `LoadLibrary` answered
/// from plugin code consult the same config-file providers — and their
/// per-export override entries — the launcher's loader bound the import
/// table from.
pub fn set_host_dll_providers(config: &rine_types::config::DllConfig) {
    let leaked =
        Box::into_raw(Box::new(config.clone())) as *const rine_types::config::DllConfig as usize;
    HOST_DLL_PROVIDER_CONFIG.store(leaked, std::sync::atomic::Ordering::Release);
}

/// The plugin export every loaded provider installs the run's config-file
/// providers through — the name the install export itself declares, so a
/// rename can't leave one side of the pair behind.
const DLL_PROVIDER_CONFIG_INSTALL: &[u8] =
    rine_types::dll_providers::RINE_HOST_DLL_PROVIDERS_EXPORT;

// Owner: the run's dll config, published by the launcher and installed
// into each plugin image. Stays process-wide: a published config seam, one
// leaked config pointer, no handle space.
static HOST_DLL_PROVIDER_CONFIG: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// The plugin export every loaded provider carries the published stub
/// disposition and the `raise` chain head through — the name the install
/// export itself declares, so a rename can't leave one side of the pair
/// behind (issue #70).
const STUB_DISPOSITION_INSTALL: &[u8] = crate::registry::RINE_HOST_STUB_DISPOSITION_EXPORT;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum DynamicProviderArch {
    X86 = 1,
    X64 = 2,
}

impl DynamicProviderArch {
    pub const fn current() -> Self {
        #[cfg(target_pointer_width = "32")]
        {
            Self::X86
        }

        #[cfg(not(target_pointer_width = "32"))]
        {
            Self::X64
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum DynamicProviderExportKind {
    NamedFunction = 1,
    NamedData = 2,
    OrdinalFunction = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum DynamicProviderExportStatus {
    Implemented = 1,
    Partial = 2,
    Stub = 3,
}

/// What a v2 export entry declares about the DLL slot it names (issue #58):
///
/// - `Provider` supplies the DLL's own export, exactly as ABI v1 entries do;
/// - `Override` replaces the named export ahead of whatever the DLL's own
///   providers supply, and the override binds exactly like the export it
///   replaces;
/// - `CallThrough` wraps the slot with a spy: the host writes the winner
///   that resolved first — built-in or provider — into the
///   original-function slot the entry carries at resolve time, and the
///   entry's target owns the slot (issue #60).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum DynamicProviderExportRole {
    Provider = 1,
    Override = 2,
    CallThrough = 3,
}

#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct DynamicProviderExport {
    pub dll_name: *const c_char,
    pub export_name: *const c_char,
    pub ordinal: u16,
    pub kind: DynamicProviderExportKind,
    pub status: DynamicProviderExportStatus,
    pub target: *const (),
}

/// One v2 export entry: the v1 fields keep their meaning, and the v2 half
/// adds the role the entry declares for the DLL slot plus the
/// original-function slot a call-through spy tail-calls. The host writes
/// the winner that resolved first into `original_slot` at resolve time
/// (issue #60); an override entry carries nothing to tail-call.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct DynamicProviderExportV2 {
    pub dll_name: *const c_char,
    pub export_name: *const c_char,
    pub ordinal: u16,
    pub kind: DynamicProviderExportKind,
    pub status: DynamicProviderExportStatus,
    pub target: *const (),
    pub role: DynamicProviderExportRole,
    pub original_slot: *mut *const (),
}

#[derive(Debug)]
#[repr(C)]
pub struct DynamicProviderDescriptor {
    pub abi_version: u32,
    pub arch: DynamicProviderArch,
    pub provider_name: *const c_char,
    pub dll_count: usize,
    pub dll_names: *const *const c_char,
    pub export_count: usize,
    pub exports: *const DynamicProviderExport,
}

pub struct OwnedDynamicProviderDescriptor {
    descriptor: DynamicProviderDescriptor,
    _string_pool: Box<[CString]>,
    _dll_names: Box<[*const c_char]>,
    _exports: Box<[DynamicProviderExport]>,
}

#[derive(Debug, Clone)]
pub struct ResolvedDynamicProvider {
    pub provider_name: String,
    pub dll_names: Vec<String>,
    pub exports: Vec<ResolvedDynamicExport>,
}

#[derive(Debug, Clone)]
pub struct ResolvedDynamicExport {
    pub dll_name: String,
    pub export_name: Option<String>,
    pub ordinal: u16,
    pub kind: DynamicProviderExportKind,
    pub status: DynamicProviderExportStatus,
    pub target: *const (),
    /// The role the entry declares; a v1 entry resolves as `Provider`.
    pub role: DynamicProviderExportRole,
    /// The entry's original-function slot, read from the v2 descriptor; a v1
    /// entry resolves carrying null, and the host writes the first-resolved
    /// winner into a call-through entry's slot at resolve time (issue #60).
    pub original_slot: *mut *const (),
}

pub struct LoadedDynamicProviderLibrary {
    pub resolved: ResolvedDynamicProvider,
    /// The `dlopen` handle stays owned and is never closed: a provider image
    /// owns the cells its family consults insert into the run's state bundle
    /// (issue #92, roadmap R10e), and the drop glue plus resolved export
    /// pointers of those boxed rows live in the image's mapping. Closing the
    /// handle would unmap the image while the bundle's cell map still names
    /// it, and dropping the bundle then faulted on dangling vtables. Provider
    /// images stay mapped for the whole process, matching what the resolved
    /// descriptors' `'static` pointers already assume.
    _library: std::mem::ManuallyDrop<Library>,
}

#[derive(Debug, Error)]
pub enum DynamicProviderLoadError {
    #[error("failed to open dynamic provider library {path}: {source}")]
    Open {
        path: PathBuf,
        #[source]
        source: libloading::Error,
    },

    #[error(
        "failed to resolve entrypoint {entrypoint} in dynamic provider library {path}: {source}"
    )]
    MissingEntrypoint {
        path: PathBuf,
        entrypoint: &'static str,
        #[source]
        source: libloading::Error,
    },

    #[error("dynamic provider library {path} returned a null descriptor")]
    NullDescriptor { path: PathBuf },

    #[error(
        "dynamic provider library {path} uses unsupported ABI version {found}; expected {expected}"
    )]
    AbiVersionMismatch {
        path: PathBuf,
        expected: u32,
        found: u32,
    },

    #[error(
        "dynamic provider library {path} targets {found:?}, but this runtime expects {expected:?}"
    )]
    ArchMismatch {
        path: PathBuf,
        expected: DynamicProviderArch,
        found: DynamicProviderArch,
    },

    #[error("dynamic provider library {path} contains invalid UTF-8 in {field}: {source}")]
    InvalidUtf8 {
        path: PathBuf,
        field: &'static str,
        #[source]
        source: Utf8Error,
    },

    #[error("dynamic provider library {path} contains a null pointer for {field}")]
    NullField { path: PathBuf, field: &'static str },

    #[error("dynamic provider library {path} declares unknown role {value} in {field}")]
    UnknownRole {
        path: PathBuf,
        field: &'static str,
        value: u32,
    },

    #[error("dynamic provider library {path} calls through a data export named in {field}")]
    CallThroughDataExport { path: PathBuf, field: &'static str },
}

// SAFETY: exported metadata is immutable after construction and points either
// to process-lifetime C strings or function/data addresses owned by the plugin.
unsafe impl Send for DynamicProviderExport {}
unsafe impl Sync for DynamicProviderExport {}

// SAFETY: v2 export metadata is as immutable as v1's, and the original-slot
// pointer travels only as an address the host writes at resolve time.
unsafe impl Send for DynamicProviderExportV2 {}
unsafe impl Sync for DynamicProviderExportV2 {}

// SAFETY: resolved dynamic exports are immutable values copied from provider metadata.
unsafe impl Send for ResolvedDynamicExport {}
unsafe impl Sync for ResolvedDynamicExport {}

// SAFETY: the descriptor only contains immutable pointers into the owned string
// and export storage retained by OwnedDynamicProviderDescriptor.
unsafe impl Send for DynamicProviderDescriptor {}
unsafe impl Sync for DynamicProviderDescriptor {}

// SAFETY: owned descriptor state is built once, never mutated afterward, and
// keeps all pointees alive for the process lifetime through the static OnceLock.
unsafe impl Send for OwnedDynamicProviderDescriptor {}
unsafe impl Sync for OwnedDynamicProviderDescriptor {}

// SAFETY: loaded dynamic provider state is immutable after load and the library
// handle remains owned for the life of the registry that stores it.
unsafe impl Send for LoadedDynamicProviderLibrary {}
unsafe impl Sync for LoadedDynamicProviderLibrary {}

impl OwnedDynamicProviderDescriptor {
    pub fn from_plugin(plugin: &dyn DllPlugin) -> Self {
        let mut string_pool = Vec::new();
        let provider_name = push_c_string(&mut string_pool, plugin.provider_name());

        let dll_name_ptrs = plugin
            .dll_names()
            .iter()
            .map(|dll_name| {
                (
                    dll_name.to_string(),
                    push_c_string(&mut string_pool, dll_name),
                )
            })
            .collect::<HashMap<_, _>>();

        let dll_names = plugin
            .dll_names()
            .iter()
            .map(|dll_name| {
                *dll_name_ptrs
                    .get(*dll_name)
                    .expect("missing DLL name pointer")
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();

        let mut exports = Vec::new();

        append_exports(
            &mut exports,
            plugin.dll_names(),
            &dll_name_ptrs,
            &mut string_pool,
            plugin.exports(),
        );

        for stub in plugin.stubs() {
            for dll_name in plugin.dll_names() {
                exports.push(DynamicProviderExport {
                    dll_name: *dll_name_ptrs
                        .get(*dll_name)
                        .expect("missing DLL name pointer"),
                    export_name: push_c_string(&mut string_pool, stub.name),
                    ordinal: 0,
                    kind: DynamicProviderExportKind::NamedFunction,
                    status: DynamicProviderExportStatus::Stub,
                    target: stub.func as *const (),
                });
            }
        }

        for partial in plugin.partials() {
            for dll_name in plugin.dll_names() {
                exports.push(DynamicProviderExport {
                    dll_name: *dll_name_ptrs
                        .get(*dll_name)
                        .expect("missing DLL name pointer"),
                    export_name: push_c_string(&mut string_pool, partial.name),
                    ordinal: 0,
                    kind: DynamicProviderExportKind::NamedFunction,
                    status: DynamicProviderExportStatus::Partial,
                    target: partial.func as *const (),
                });
            }
        }

        let string_pool = string_pool.into_boxed_slice();
        let exports = exports.into_boxed_slice();
        let descriptor = DynamicProviderDescriptor {
            abi_version: DYNAMIC_PROVIDER_ABI_VERSION,
            arch: DynamicProviderArch::current(),
            provider_name,
            dll_count: dll_names.len(),
            dll_names: dll_names.as_ptr(),
            export_count: exports.len(),
            exports: exports.as_ptr(),
        };

        Self {
            descriptor,
            _string_pool: string_pool,
            _dll_names: dll_names,
            _exports: exports,
        }
    }

    pub fn as_ptr(&self) -> *const DynamicProviderDescriptor {
        &self.descriptor
    }

    pub fn descriptor(&self) -> &DynamicProviderDescriptor {
        &self.descriptor
    }
}

impl LoadedDynamicProviderLibrary {
    /// # Safety
    /// The loaded library must export a descriptor compatible with the current
    /// ABI and keep all pointed-to metadata alive while the library remains loaded.
    pub unsafe fn open(path: &Path) -> Result<Self, DynamicProviderLoadError> {
        let path = path.to_path_buf();
        let library =
            unsafe { Library::new(&path) }.map_err(|source| DynamicProviderLoadError::Open {
                path: path.clone(),
                source,
            })?;

        // The v2 entrypoint wins where a library exports both, and names the
        // entry layout the descriptor's `exports` table carries. A library
        // exporting only v1 — every provider this host met before issue #58 —
        // keeps loading exactly as it did.
        let (entrypoint, v2_provider) =
            match unsafe { library.get(DYNAMIC_PROVIDER_ENTRYPOINT_V2.as_bytes()) } {
                Ok(entrypoint) => (entrypoint, true),
                Err(_) => {
                    let entrypoint: Symbol<'_, DynamicProviderEntrypoint> =
                        match unsafe { library.get(DYNAMIC_PROVIDER_ENTRYPOINT.as_bytes()) } {
                            Ok(entrypoint) => entrypoint,
                            Err(source) => {
                                return Err(DynamicProviderLoadError::MissingEntrypoint {
                                    path: path.clone(),
                                    entrypoint: DYNAMIC_PROVIDER_ENTRYPOINT,
                                    source,
                                });
                            }
                        };
                    (entrypoint, false)
                }
            };

        let descriptor = unsafe { entrypoint() };
        if descriptor.is_null() {
            return Err(DynamicProviderLoadError::NullDescriptor { path });
        }

        let resolved = if v2_provider {
            unsafe { resolve_descriptor_v2(&path, &*descriptor) }?
        } else {
            unsafe { resolve_descriptor(&path, &*descriptor) }?
        };
        if let Some(supplier) = HOST_DEV_HOOK.get() {
            unsafe { install_hook(&library, *supplier) };
        }
        let exit_hook = HOST_PROCESS_EXIT_HOOK.load(std::sync::atomic::Ordering::Acquire);
        if exit_hook != 0 {
            unsafe { install_process_exit_hook(&library, exit_hook) };
        }
        let dll_providers = HOST_DLL_PROVIDER_CONFIG.load(std::sync::atomic::Ordering::Acquire);
        if dll_providers != 0 {
            unsafe { install_dll_provider_config(&library, dll_providers) };
        }
        // The published disposition and the chain head a `raise` fault
        // walks (issue #70): the fallback slots a provider image answers
        // read its own copy of the disposition and chain-head slots, and
        // the launcher's publish lands on the launcher's copy, never on
        // the provider's. Both halves travel together: a half-published
        // provider image answers `raise` like `terminate`. The pair is
        // read from this image's own slots. A plugin image propagates
        // what the host installed here, so the published disposition
        // reaches every image down the chain.
        let chain_head = crate::registry::unimplemented_export_fault()
            .map(|head| head as usize)
            .unwrap_or(0);
        if chain_head != 0 {
            let disposition = crate::registry::stub_disposition().to_u8() as u32;
            unsafe { install_stub_disposition(&library, disposition, chain_head) };
        }
        Ok(Self {
            resolved,
            _library: std::mem::ManuallyDrop::new(library),
        })
    }
}

/// Hand the plugin a hook that reaches the host's dev channel.  A plugin
/// that predates this export simply keeps its own empty hook slot, which is
/// exactly as quiet as a provider that never saw it.
///
/// # Safety
///
/// `supplier` must return a heap hook that the plugin can take ownership
/// of, per the contract of `rine_types::dev_hooks::rine_install_host_dev_hook`.
unsafe fn install_hook(library: &Library, supplier: fn() -> HostDevHookPtr) {
    let installer: Result<Symbol<'_, unsafe extern "C" fn(_) -> i32>, _> =
        unsafe { library.get(HOST_DEV_HOOK_INSTALL) };
    match installer {
        Ok(installer) => {
            if unsafe { installer(supplier()) } != 1 {
                tracing::warn!(
                    "dev: provider already had a dev hook; its telemetry will not reach the dashboard"
                );
            }
        }
        Err(_) => {
            tracing::debug!("dev: provider carries no dev-hook install symbol");
        }
    }
}

/// Hand the plugin the host's exit-code stage. A provider whose plugin copy
/// predates this export simply keeps terminating through its own statics,
/// which is all a copy that never saw the launcher's staging can do.
///
/// # Safety
///
/// `hook` must be the `ProcessExitHook` value the host published per the
/// contract of `rine_types::process_exit_hook::rine_install_host_process_exit_hook`.
unsafe fn install_process_exit_hook(library: &Library, hook: usize) {
    let installer: Result<Symbol<'_, unsafe extern "C" fn(_) -> i32>, _> =
        unsafe { library.get(PROCESS_EXIT_HOOK_INSTALL) };
    match installer {
        Ok(installer) => {
            if unsafe { installer(hook) } != 1 {
                tracing::warn!(
                    "exit: provider already had a host exit hook; its TerminateProcess will not reach the launcher's run record"
                );
            }
        }
        Err(_) => {
            tracing::debug!("exit: provider carries no process-exit-hook install symbol");
        }
    }
}

/// Hand a plugin copy of the runtime the run's config-file providers, so its
/// DLL registry stacks them beside the built-ins it lazy-loads. A provider
/// whose plugin copy predates this export simply answers from its own
/// built-ins, which is all a copy that never saw the launcher's dll config
/// can do.
///
/// # Safety
///
/// `config` must be the `DllConfig` pointer the host published, per the
/// contract of `rine_types::dll_providers::rine_install_host_dll_providers`.
unsafe fn install_dll_provider_config(library: &Library, config: usize) {
    let installer: Result<Symbol<'_, unsafe extern "C" fn(_) -> i32>, _> =
        unsafe { library.get(DLL_PROVIDER_CONFIG_INSTALL) };
    match installer {
        Ok(installer) => {
            if unsafe { installer(config) } != 1 {
                tracing::warn!(
                    "dll: provider already had a host dll-provider config; its runtime lookups answer the last run's providers"
                );
            }
        }
        Err(_) => {
            tracing::debug!("dll: provider carries no dll-provider config install symbol");
        }
    }
}

/// Hand a provider image's copy of the registry the disposition its
/// fallback slots answer and the chain head a `raise` fault walks, so a
/// forced DLL or unimplemented slot served from the plugin image obeys the
/// run's config instead of the defaults this copy shipped with (issue #70).
/// A provider whose image predates this export keeps the default
/// disposition and an unset chain head, which is all a copy the launcher
/// never reached can do.
///
/// # Safety
///
/// `chain_head` must be the `UnimplementedExportFault` this image's
/// launcher published, kept valid for the process's lifetime.
unsafe fn install_stub_disposition(library: &Library, disposition: u32, chain_head: usize) {
    let installer: Result<Symbol<'_, unsafe extern "C" fn(_, _) -> i32>, _> =
        unsafe { library.get(STUB_DISPOSITION_INSTALL) };
    match installer {
        // The installer's doc names no rejection: this host installs only
        // with a chain head, and the disposition accepts every value.
        Ok(installer) => {
            unsafe { installer(disposition, chain_head) };
        }
        Err(_) => {
            tracing::debug!("stub: provider carries no stub-disposition install symbol");
        }
    }
}

unsafe fn resolve_descriptor(
    path: &Path,
    descriptor: &DynamicProviderDescriptor,
) -> Result<ResolvedDynamicProvider, DynamicProviderLoadError> {
    // SAFETY: the entrypoint lookup that picked this path named the v1 entry
    // layout, and the caller promised a valid descriptor.
    let (provider_name, dll_names) = unsafe {
        resolve_descriptor_gates_and_names(path, descriptor, DYNAMIC_PROVIDER_ABI_VERSION)
    }?;

    let exports = read_ptr_slice(path, descriptor.exports, descriptor.export_count, "exports")?
        .iter()
        .map(|export| resolve_export(path, export))
        .collect::<Result<Vec<_>, _>>()?;

    Ok(ResolvedDynamicProvider {
        provider_name,
        dll_names,
        exports,
    })
}

/// Read a v2 provider descriptor: same gates as v1, with the version gate
/// pinned to the v2 ABI, and an `exports` table of
/// [`DynamicProviderExportV2`] entries beside v1's entries.
unsafe fn resolve_descriptor_v2(
    path: &Path,
    descriptor: &DynamicProviderDescriptor,
) -> Result<ResolvedDynamicProvider, DynamicProviderLoadError> {
    // SAFETY: the entrypoint lookup that picked this path named the v2 entry
    // layout, and the caller promised a valid descriptor.
    let (provider_name, dll_names) = unsafe {
        resolve_descriptor_gates_and_names(path, descriptor, DYNAMIC_PROVIDER_ABI_VERSION_V2)
    }?;

    // The entrypoint lookup named the entry layout; read the table as v2.
    let exports = read_ptr_slice(
        path,
        descriptor.exports as *const DynamicProviderExportV2,
        descriptor.export_count,
        "exports",
    )?
    .iter()
    .map(|export| resolve_export_v2(path, export))
    .collect::<Result<Vec<_>, _>>()?;

    Ok(ResolvedDynamicProvider {
        provider_name,
        dll_names,
        exports,
    })
}

/// The shape v1 and v2 provider descriptor reads share: the version gate
/// pinned to the ABI the caller names, the arch gate, and the provider's
/// name table. The entry types differ between the ABIs, so each caller reads
/// its own `exports` table (issue #58).
unsafe fn resolve_descriptor_gates_and_names(
    path: &Path,
    descriptor: &DynamicProviderDescriptor,
    expected_abi: u32,
) -> Result<(String, Vec<String>), DynamicProviderLoadError> {
    if descriptor.abi_version != expected_abi {
        return Err(DynamicProviderLoadError::AbiVersionMismatch {
            path: path.to_path_buf(),
            expected: expected_abi,
            found: descriptor.abi_version,
        });
    }

    let expected_arch = DynamicProviderArch::current();
    if descriptor.arch != expected_arch {
        return Err(DynamicProviderLoadError::ArchMismatch {
            path: path.to_path_buf(),
            expected: expected_arch,
            found: descriptor.arch,
        });
    }

    let provider_name = read_c_string(path, descriptor.provider_name, "provider_name")?;
    let dll_ptrs = read_ptr_slice(
        path,
        descriptor.dll_names,
        descriptor.dll_count,
        "dll_names",
    )?;
    let dll_names = dll_ptrs
        .iter()
        .map(|dll_name| read_c_string(path, *dll_name, "dll_name"))
        .collect::<Result<Vec<_>, _>>()?;

    Ok((provider_name, dll_names))
}

fn resolve_export(
    path: &Path,
    export: &DynamicProviderExport,
) -> Result<ResolvedDynamicExport, DynamicProviderLoadError> {
    let export_name = named_export_name(path, export.kind, export.export_name)?;

    Ok(ResolvedDynamicExport {
        dll_name: read_c_string(path, export.dll_name, "export.dll_name")?,
        export_name,
        ordinal: export.ordinal,
        kind: export.kind,
        status: export.status,
        target: export.target,
        role: DynamicProviderExportRole::Provider,
        original_slot: ptr::null_mut(),
    })
}

fn resolve_export_v2(
    path: &Path,
    export: &DynamicProviderExportV2,
) -> Result<ResolvedDynamicExport, DynamicProviderLoadError> {
    // The wire carries the role as a plain integer: a C provider puts any
    // value there, and only the discriminants `DynamicProviderExportRole`
    // lists (1..=3) are sound to read as that enum. Validate the raw value
    // before the entry's role is read as the enum, so a malformed entry is
    // rejected at load with the offending field named.
    let raw_role =
        unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(export.role).cast::<u32>()) };
    if !matches!(raw_role, 1..=3) {
        return Err(DynamicProviderLoadError::UnknownRole {
            path: path.to_path_buf(),
            field: "export.role",
            value: raw_role,
        });
    }

    let export_name = named_export_name(path, export.kind, export.export_name)?;

    // A spy tail-calls the DLL's own implementation: a data export carries
    // a value, not a function to run, so a call-through entry naming one is
    // malformed at load, named for the mismatched field (issue #60).
    if export.role == DynamicProviderExportRole::CallThrough
        && export.kind == DynamicProviderExportKind::NamedData
    {
        return Err(DynamicProviderLoadError::CallThroughDataExport {
            path: path.to_path_buf(),
            field: "export.kind",
        });
    }

    // A call-through entry without the original-function slot it would
    // tail-call is malformed at load, named for the missing field.
    if export.role == DynamicProviderExportRole::CallThrough && export.original_slot.is_null() {
        return Err(DynamicProviderLoadError::NullField {
            path: path.to_path_buf(),
            field: "export.original_slot",
        });
    }

    Ok(ResolvedDynamicExport {
        dll_name: read_c_string(path, export.dll_name, "export.dll_name")?,
        export_name,
        ordinal: export.ordinal,
        kind: export.kind,
        status: export.status,
        target: export.target,
        role: export.role,
        original_slot: export.original_slot,
    })
}

fn named_export_name(
    path: &Path,
    kind: DynamicProviderExportKind,
    export_name: *const c_char,
) -> Result<Option<String>, DynamicProviderLoadError> {
    match kind {
        DynamicProviderExportKind::NamedFunction | DynamicProviderExportKind::NamedData => {
            read_c_string(path, export_name, "export.export_name").map(Some)
        }
        DynamicProviderExportKind::OrdinalFunction => Ok(None),
    }
}

fn read_c_string(
    path: &Path,
    ptr: *const c_char,
    field: &'static str,
) -> Result<String, DynamicProviderLoadError> {
    if ptr.is_null() {
        return Err(DynamicProviderLoadError::NullField {
            path: path.to_path_buf(),
            field,
        });
    }

    unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .map(|value| value.to_owned())
        .map_err(|source| DynamicProviderLoadError::InvalidUtf8 {
            path: path.to_path_buf(),
            field,
            source,
        })
}

fn read_ptr_slice<'a, T>(
    path: &Path,
    ptr: *const T,
    len: usize,
    field: &'static str,
) -> Result<&'a [T], DynamicProviderLoadError> {
    if len == 0 {
        return Ok(&[]);
    }

    if ptr.is_null() {
        return Err(DynamicProviderLoadError::NullField {
            path: path.to_path_buf(),
            field,
        });
    }

    Ok(unsafe { std::slice::from_raw_parts(ptr, len) })
}

fn append_exports(
    dynamic_exports: &mut Vec<DynamicProviderExport>,
    dll_names: &[&str],
    dll_name_ptrs: &HashMap<String, *const c_char>,
    string_pool: &mut Vec<CString>,
    exports: Vec<Export>,
) {
    for export in exports {
        match export {
            Export::Func(name, func) => {
                for dll_name in dll_names {
                    dynamic_exports.push(DynamicProviderExport {
                        dll_name: *dll_name_ptrs
                            .get(*dll_name)
                            .expect("missing DLL name pointer"),
                        export_name: push_c_string(string_pool, name),
                        ordinal: 0,
                        kind: DynamicProviderExportKind::NamedFunction,
                        status: DynamicProviderExportStatus::Implemented,
                        target: func as *const (),
                    });
                }
            }
            Export::Ordinal(ordinal, func) => {
                for dll_name in dll_names {
                    dynamic_exports.push(DynamicProviderExport {
                        dll_name: *dll_name_ptrs
                            .get(*dll_name)
                            .expect("missing DLL name pointer"),
                        export_name: ptr::null(),
                        ordinal,
                        kind: DynamicProviderExportKind::OrdinalFunction,
                        status: DynamicProviderExportStatus::Implemented,
                        target: func as *const (),
                    });
                }
            }
            Export::Data(name, addr) => {
                for dll_name in dll_names {
                    dynamic_exports.push(DynamicProviderExport {
                        dll_name: *dll_name_ptrs
                            .get(*dll_name)
                            .expect("missing DLL name pointer"),
                        export_name: push_c_string(string_pool, name),
                        ordinal: 0,
                        kind: DynamicProviderExportKind::NamedData,
                        status: DynamicProviderExportStatus::Implemented,
                        target: addr,
                    });
                }
            }
        }
    }
}

fn push_c_string(pool: &mut Vec<CString>, value: &str) -> *const c_char {
    let c_string = CString::new(value).expect("dynamic provider metadata cannot contain NUL bytes");
    let ptr = c_string.as_ptr();
    pool.push(c_string);
    ptr
}

#[cfg(test)]
mod tests {
    use std::ffi::CStr;

    use super::*;
    use crate::{PartialExport, StubExport};

    struct DynamicTestPlugin;

    #[cfg(target_arch = "x86_64")]
    unsafe extern "win64" fn fake_func() {}

    #[cfg(not(target_arch = "x86_64"))]
    unsafe extern "C" fn fake_func() {}

    static TEST_DATA: u32 = 7;

    impl DllPlugin for DynamicTestPlugin {
        fn dll_names(&self) -> &[&str] {
            &["alpha.dll", "beta.dll"]
        }

        fn exports(&self) -> Vec<Export> {
            vec![
                Export::Func("NamedFunc", fake_func),
                Export::Ordinal(77, fake_func),
                Export::Data("SharedData", (&TEST_DATA as *const u32).cast()),
            ]
        }

        fn stubs(&self) -> Vec<StubExport> {
            vec![StubExport {
                name: "StubbedFunc",
                func: fake_func,
            }]
        }

        fn partials(&self) -> Vec<PartialExport> {
            vec![PartialExport {
                name: "PartialFunc",
                func: fake_func,
            }]
        }
    }

    fn make_minimal_descriptor(
        abi_version: u32,
        arch: DynamicProviderArch,
        provider_name: *const c_char,
    ) -> DynamicProviderDescriptor {
        DynamicProviderDescriptor {
            abi_version,
            arch,
            provider_name,
            dll_count: 0,
            dll_names: std::ptr::null(),
            export_count: 0,
            exports: std::ptr::null(),
        }
    }

    #[test]
    fn resolve_descriptor_rejects_wrong_abi_version() {
        let name = c"test-provider";
        let bad_version = DYNAMIC_PROVIDER_ABI_VERSION + 1;
        let descriptor =
            make_minimal_descriptor(bad_version, DynamicProviderArch::current(), name.as_ptr());

        let result = unsafe { resolve_descriptor(Path::new("fake.so"), &descriptor) };
        assert!(
            matches!(
                result,
                Err(DynamicProviderLoadError::AbiVersionMismatch {
                    expected,
                    found,
                    ..
                }) if expected == DYNAMIC_PROVIDER_ABI_VERSION && found == bad_version
            ),
            "expected AbiVersionMismatch, got: {result:?}"
        );
    }

    #[test]
    fn resolve_descriptor_rejects_wrong_arch() {
        let name = c"test-provider";
        let wrong_arch = match DynamicProviderArch::current() {
            DynamicProviderArch::X64 => DynamicProviderArch::X86,
            DynamicProviderArch::X86 => DynamicProviderArch::X64,
        };
        let descriptor =
            make_minimal_descriptor(DYNAMIC_PROVIDER_ABI_VERSION, wrong_arch, name.as_ptr());

        let result = unsafe { resolve_descriptor(Path::new("fake.so"), &descriptor) };
        assert!(
            matches!(
                result,
                Err(DynamicProviderLoadError::ArchMismatch { found, .. }) if found == wrong_arch
            ),
            "expected ArchMismatch, got: {result:?}"
        );
    }

    #[test]
    fn resolve_descriptor_rejects_null_provider_name() {
        let descriptor = make_minimal_descriptor(
            DYNAMIC_PROVIDER_ABI_VERSION,
            DynamicProviderArch::current(),
            std::ptr::null(),
        );

        let result = unsafe { resolve_descriptor(Path::new("fake.so"), &descriptor) };
        assert!(
            matches!(
                result,
                Err(DynamicProviderLoadError::NullField { field, .. }) if field == "provider_name"
            ),
            "expected NullField(provider_name), got: {result:?}"
        );
    }

    // The ABI v2 lane (issue #58): the version gate accepts v1 and v2 and
    // rejects a future version named, and a malformed v2 entry is rejected
    // at load with the offending field named.

    fn make_minimal_v2_descriptor(
        abi_version: u32,
        exports: *const DynamicProviderExportV2,
        export_count: usize,
    ) -> DynamicProviderDescriptor {
        let name = c"v2-provider";
        DynamicProviderDescriptor {
            abi_version,
            arch: DynamicProviderArch::current(),
            provider_name: name.as_ptr(),
            dll_count: 0,
            dll_names: std::ptr::null(),
            export_count,
            exports: exports as *const DynamicProviderExport,
        }
    }

    fn v2_entry(
        dll_name: *const std::ffi::c_char,
        export_name: *const std::ffi::c_char,
        role: DynamicProviderExportRole,
        original_slot: *mut *const (),
    ) -> DynamicProviderExportV2 {
        DynamicProviderExportV2 {
            dll_name,
            export_name,
            ordinal: 0,
            kind: DynamicProviderExportKind::NamedFunction,
            status: DynamicProviderExportStatus::Implemented,
            target: fake_func as *const (),
            role,
            original_slot,
        }
    }

    #[test]
    fn resolve_descriptor_v2_keeps_entry_roles_and_slots() {
        let mut slot_storage = std::ptr::null::<()>();
        let entries = [
            v2_entry(
                c"kernel32.dll".as_ptr(),
                c"GetVersion".as_ptr(),
                DynamicProviderExportRole::Provider,
                std::ptr::null_mut(),
            ),
            v2_entry(
                c"kernel32.dll".as_ptr(),
                c"GetComputerNameW".as_ptr(),
                DynamicProviderExportRole::Override,
                std::ptr::null_mut(),
            ),
            v2_entry(
                c"kernel32.dll".as_ptr(),
                c"WriteFile".as_ptr(),
                DynamicProviderExportRole::CallThrough,
                &mut slot_storage,
            ),
        ];
        let descriptor = make_minimal_v2_descriptor(
            DYNAMIC_PROVIDER_ABI_VERSION_V2,
            entries.as_ptr(),
            entries.len(),
        );

        let resolved = unsafe { resolve_descriptor_v2(Path::new("fake-v2.so"), &descriptor) }
            .expect("v2 load");
        assert_eq!(resolved.exports.len(), 3);
        assert_eq!(
            resolved.exports[0].role,
            DynamicProviderExportRole::Provider
        );
        assert_eq!(
            resolved.exports[1].role,
            DynamicProviderExportRole::Override
        );
        assert_eq!(
            resolved.exports[2].role,
            DynamicProviderExportRole::CallThrough
        );
        assert_eq!(
            resolved.exports[2].original_slot, &mut slot_storage as *mut *const (),
            "the entry's original-function slot travels to the registry"
        );
        assert_eq!(
            resolved.exports[1].export_name.as_deref(),
            Some("GetComputerNameW")
        );
    }

    #[test]
    fn resolve_descriptor_v2_rejects_a_future_abi_version() {
        let future = DYNAMIC_PROVIDER_ABI_VERSION_V2 + 1;
        let descriptor = make_minimal_v2_descriptor(future, std::ptr::null(), 0);

        let result = unsafe { resolve_descriptor_v2(Path::new("fake-v2.so"), &descriptor) };
        assert!(
            matches!(
                result,
                Err(DynamicProviderLoadError::AbiVersionMismatch { expected, found, .. })
                    if expected == DYNAMIC_PROVIDER_ABI_VERSION_V2 && found == future
            ),
            "a future ABI version must be rejected named, got: {result:?}"
        );
    }

    #[test]
    fn resolve_descriptor_v2_rejects_a_v1_abi_version() {
        let descriptor =
            make_minimal_v2_descriptor(DYNAMIC_PROVIDER_ABI_VERSION, std::ptr::null(), 0);

        let result = unsafe { resolve_descriptor_v2(Path::new("fake-v2.so"), &descriptor) };
        assert!(
            matches!(
                result,
                Err(DynamicProviderLoadError::AbiVersionMismatch { expected, found, .. })
                    if expected == DYNAMIC_PROVIDER_ABI_VERSION_V2
                        && found == DYNAMIC_PROVIDER_ABI_VERSION
            ),
            "a v1 ABI version under the v2 entrypoint must be rejected named, got: {result:?}",
        );
    }

    #[test]
    fn resolve_descriptor_v2_rejects_call_through_without_its_original_slot() {
        let entries = [v2_entry(
            c"kernel32.dll".as_ptr(),
            c"WriteFile".as_ptr(),
            DynamicProviderExportRole::CallThrough,
            std::ptr::null_mut(),
        )];
        let descriptor =
            make_minimal_v2_descriptor(DYNAMIC_PROVIDER_ABI_VERSION_V2, entries.as_ptr(), 1);

        let result = unsafe { resolve_descriptor_v2(Path::new("fake-v2.so"), &descriptor) };
        assert!(
            matches!(
                result,
                Err(DynamicProviderLoadError::NullField { field, .. })
                    if field == "export.original_slot"
            ),
            "a call-through entry without its original slot must name the field, got: {result:?}",
        );
    }

    #[test]
    fn resolve_descriptor_v2_rejects_call_through_on_a_data_export() {
        // A spy tail-calls the DLL's own implementation: a data export has
        // no implementation to run, so the pair of fields is malformed and
        // the load must name the mismatched one.
        let entry = DynamicProviderExportV2 {
            kind: DynamicProviderExportKind::NamedData,
            ..v2_entry(
                c"kernel32.dll".as_ptr(),
                c"version_data".as_ptr(),
                DynamicProviderExportRole::CallThrough,
                std::ptr::null_mut(),
            )
        };
        let entries = [entry];
        let descriptor =
            make_minimal_v2_descriptor(DYNAMIC_PROVIDER_ABI_VERSION_V2, entries.as_ptr(), 1);

        let result = unsafe { resolve_descriptor_v2(Path::new("fake-v2.so"), &descriptor) };
        assert!(
            matches!(
                result,
                Err(DynamicProviderLoadError::CallThroughDataExport { field, .. })
                    if field == "export.kind"
            ),
            "a call-through entry on a data export must name the field, got: {result:?}",
        );
    }

    #[test]
    fn resolve_descriptor_v2_rejects_an_unknown_role_value() {
        // A C provider writes the role as a plain integer, so any value can
        // travel there. The load must reject a value no role spells, naming
        // the field, rather than hand an invalid discriminant to the host as
        // a defined enum.
        let mut entry = v2_entry(
            c"kernel32.dll".as_ptr(),
            c"GetVersion".as_ptr(),
            DynamicProviderExportRole::Override,
            std::ptr::null_mut(),
        );
        unsafe {
            core::ptr::write_unaligned(core::ptr::addr_of_mut!(entry.role).cast::<u32>(), 0);
        }
        let descriptor = make_minimal_v2_descriptor(
            DYNAMIC_PROVIDER_ABI_VERSION_V2,
            std::ptr::addr_of!(entry),
            1,
        );

        let result = unsafe { resolve_descriptor_v2(Path::new("fake-v2.so"), &descriptor) };
        assert!(
            matches!(
                result,
                Err(DynamicProviderLoadError::UnknownRole { field, value, .. })
                    if field == "export.role" && value == 0
            ),
            "a role value no role spells must name the offending field, got: {result:?}",
        );
    }

    #[test]
    fn resolve_descriptor_v2_rejects_an_override_without_a_name() {
        let entries = [v2_entry(
            c"kernel32.dll".as_ptr(),
            // A named override read off the descriptor with a null name: the
            // load must reject it named for the field, not hand back a slot
            // the guest cannot bind.
            std::ptr::null(),
            DynamicProviderExportRole::Override,
            std::ptr::null_mut(),
        )];
        let descriptor =
            make_minimal_v2_descriptor(DYNAMIC_PROVIDER_ABI_VERSION_V2, entries.as_ptr(), 1);

        let result = unsafe { resolve_descriptor_v2(Path::new("fake-v2.so"), &descriptor) };
        assert!(
            matches!(
                result,
                Err(DynamicProviderLoadError::NullField { field, .. })
                    if field == "export.export_name"
            ),
            "a nameless override must name the offending field, got: {result:?}"
        );
    }

    #[test]
    fn owned_descriptor_captures_plugin_metadata() {
        let plugin = DynamicTestPlugin;
        let descriptor = OwnedDynamicProviderDescriptor::from_plugin(&plugin);
        let descriptor = descriptor.descriptor();

        assert_eq!(descriptor.abi_version, DYNAMIC_PROVIDER_ABI_VERSION);
        assert_eq!(descriptor.arch, DynamicProviderArch::current());
        assert_eq!(descriptor.dll_count, 2);
        assert_eq!(descriptor.export_count, 10);

        let provider_name = unsafe { CStr::from_ptr(descriptor.provider_name) }
            .to_str()
            .expect("provider name should be utf-8");
        assert!(provider_name.contains("DynamicTestPlugin"));

        let dll_names =
            unsafe { std::slice::from_raw_parts(descriptor.dll_names, descriptor.dll_count) };
        let dll_names = dll_names
            .iter()
            .map(|ptr| {
                unsafe { CStr::from_ptr(*ptr) }
                    .to_str()
                    .expect("dll name should be utf-8")
            })
            .collect::<Vec<_>>();
        assert_eq!(dll_names, vec!["alpha.dll", "beta.dll"]);

        let exports =
            unsafe { std::slice::from_raw_parts(descriptor.exports, descriptor.export_count) };
        assert_eq!(
            exports
                .iter()
                .filter(
                    |export| export.kind == DynamicProviderExportKind::NamedFunction
                        && export.status == DynamicProviderExportStatus::Implemented
                )
                .count(),
            2
        );
        assert_eq!(
            exports
                .iter()
                .filter(|export| export.kind == DynamicProviderExportKind::OrdinalFunction)
                .count(),
            2
        );
        assert_eq!(
            exports
                .iter()
                .filter(|export| export.kind == DynamicProviderExportKind::NamedData)
                .count(),
            2
        );
        assert_eq!(
            exports
                .iter()
                .filter(|export| export.status == DynamicProviderExportStatus::Stub)
                .count(),
            2
        );
        assert_eq!(
            exports
                .iter()
                .filter(|export| export.status == DynamicProviderExportStatus::Partial)
                .count(),
            2
        );
    }
}
