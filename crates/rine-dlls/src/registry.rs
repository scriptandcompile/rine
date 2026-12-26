//! DLL function registry — maps Windows DLL names and function names/ordinals
//! to Rust function pointers that implement the corresponding Windows API.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use rine_types::config::{DllConfig, StubDisposition};
use rine_types::fault_record::{
    EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH, FaultRecord, RINE_UNIMPLEMENTED_EXPORT,
};

use crate::dynamic_provider::{
    DynamicProviderExportKind, DynamicProviderExportRole, DynamicProviderExportStatus,
    LoadedDynamicProviderLibrary, ResolvedDynamicExport, ResolvedDynamicProvider,
};
use crate::{DllPlugin, Export, PartialExport, StubExport};

/// A function pointer stored in the registry, castable to the appropriate signature.
///
/// Uses `extern "win64"` on x86_64 hosts because PE code calls through the
/// IAT using the Windows x64 calling convention. On non-x86_64 builds we use
/// a portable ABI to keep crates type-checkable while 32-bit runtime support
/// is still in progress.
#[cfg(target_arch = "x86_64")]
pub type WinApiFunc = unsafe extern "win64" fn();

#[cfg(not(target_arch = "x86_64"))]
pub type WinApiFunc = unsafe extern "C" fn();

/// The disposition a call into the unimplemented fallback stub obeys,
/// published once by the launcher from the config file's runtime section
/// before the guest runs (ADR-0001, issue #32). Every fallback slot reads
/// it at call time.
///
/// Owner: the launcher, publishing the run's config. Stays process-wide: a
/// published config seam, holding one disposition byte and no handle space
/// (docs/singleton-inventory.md).
static STUB_DISPOSITION: AtomicU8 = AtomicU8::new(StubDisposition::Terminate.to_u8());

/// Publish the configured disposition for calls into the registry's
/// fallback stub (issue #32).
pub fn set_stub_disposition(disposition: StubDisposition) {
    STUB_DISPOSITION.store(disposition.to_u8(), Ordering::Relaxed);
}

/// The disposition every fallback slot answers today.
pub fn stub_disposition() -> StubDisposition {
    StubDisposition::from_u8(STUB_DISPOSITION.load(Ordering::Relaxed))
}

/// Publish both halves of the published disposition at once: the outcome a
/// fallback slot answers and the chain head a `raise` fault walks. The
/// launchers call this right after loading the config file, before any
/// guest calls a slot (issue #32).
pub fn publish_stub_disposition_and_fault(
    disposition: StubDisposition,
    fault: UnimplementedExportFault,
) {
    set_stub_disposition(disposition);
    install_unimplemented_export_fault(fault);
}

/// The chain head the `raise` disposition enters: kernel32's dispatcher
/// entry for a synthesized export fault, published as a plain function
/// pointer like the host exit-code stage (issue #32). The record arrives
/// named for the slot the fault came from; the chain completes its
/// disposition and streams it on the dev socket. The filter's answer
/// decides what happens next: only `EXCEPTION_CONTINUE_EXECUTION` returns,
/// handing the slot its answer, and every other answer leaves the run
/// through the exit-code stage inside the chain head.
pub type UnimplementedExportFault = unsafe extern "C" fn(record: &FaultRecord) -> i32;

// Owner: the launcher publishing the chain head as a plain function
// pointer, installed before providers open. Stays process-wide: a published
// seam, one function address, no handle space.
static UNIMPLEMENTED_EXPORT_FAULT: AtomicUsize = AtomicUsize::new(0);

/// Publish the chain head a `raise` disposition drives. A registry build
/// that never installs one answers `raise` like `terminate`: there is no
/// record to stream and no chain to walk.
pub fn install_unimplemented_export_fault(handler: UnimplementedExportFault) {
    UNIMPLEMENTED_EXPORT_FAULT.store(handler as usize, Ordering::Release);
}

pub(crate) fn unimplemented_export_fault() -> Option<UnimplementedExportFault> {
    let value = UNIMPLEMENTED_EXPORT_FAULT.load(Ordering::Acquire);
    if value == 0 {
        None
    } else {
        // SAFETY: the installer's contract takes only `UnimplementedExportFault`
        // values, kept alive by the launcher for the process's lifetime; the
        // only writes to this slot come from that installer.
        Some(unsafe { std::mem::transmute::<usize, UnimplementedExportFault>(value) })
    }
}

/// The export name a host looks up to install the published disposition
/// into every provider image it opens.
pub const RINE_HOST_STUB_DISPOSITION_EXPORT: &[u8] = b"rine_install_host_stub_disposition\0";

/// Hand a provider image's copy of this crate the published disposition and
/// the chain head a `raise` walks. The x86 run answers DLLs out of provider
/// images that each link their own copy of this crate, and the fallback
/// slots answered there read the provider copy's published disposition and
/// chain-head slots — which the launcher's own publish never reaches
/// (issue #70). Every provider library opened through `dynamic_provider`
/// installs this alongside the config-file providers (issue #59's pattern).
///
/// The installer always answers 1: the disposition names the one run, so a
/// repeat install — one library opened twice — keeps the later value. A
/// `chain_head` of zero leaves this copy's chain-head slot as it stands:
/// without a chain head this registry answers `raise` like `terminate`.
///
/// # Safety
///
/// `chain_head` must be an [`UnimplementedExportFault`] the host keeps
/// valid for the process's lifetime; the only writes to this slot come
/// from that installer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rine_install_host_stub_disposition(
    disposition: u32,
    chain_head: usize,
) -> std::ffi::c_int {
    set_stub_disposition(StubDisposition::from_u8(disposition as u8));
    if chain_head != 0 {
        // SAFETY: per the contract above, the host keeps the chain head
        // alive for the process's lifetime.
        install_unimplemented_export_fault(unsafe {
            std::mem::transmute::<usize, UnimplementedExportFault>(chain_head)
        });
    }
    1
}

/// The DLL and export the registry last served with its unimplemented
/// fallback, named so the `raise` disposition's fault record names the
/// offending DLL and function (issue #32). One shared stub answers every
/// fallback slot, so no slot carries its own identity: the record names
/// the last unimplemented lookup the registry served, not the last call.
/// A run with a single unimplemented call — the acceptance fixture — names
/// the export it called; a run with several names the last one its delay
/// pass resolved, whichever slot it then calls.
///
// Owner: the registry itself, recording the last unimplemented lookup it
// served so the `raise` fault record names the DLL and function. It
// addresses no handle space of its own. The row rides the run's session
// state bundle (issue #88, roadmap R10b); the fallback where no host
// accessor resolves is spelled out in
// `rine_types::session_state::state_cell`.
fn last_unimplemented_slot() -> &'static Mutex<Option<SlotIdentity>> {
    rine_types::session_state::state_cell(|| Mutex::new(None))
}

#[derive(Clone)]
struct SlotIdentity {
    dll: String,
    function: String,
}

/// The registry's maturity tag for a slot it filled with the fallback
/// stub: the fallback answers every maturity when no export matches, and
/// the tag is `unimplemented` (issue #32).
const UNIMPLEMENTED_MATURITY_TAG: &str = "unimplemented";

fn note_unimplemented_slot(dll: &str, function: &str) {
    let mut slot = last_unimplemented_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *slot = Some(SlotIdentity {
        dll: dll.to_owned(),
        function: function.to_owned(),
    });
}

/// The synthesized record a `raise` disposition enters the chain with: the
/// customer-definable code ADR-0001 fixes, plus the naming fields the
/// registry's last fallback slot fills. No fault address belongs to a slot
/// that never ran guest code, so the record leaves it null-zeroed.
fn synthesized_fault_record() -> FaultRecord {
    let named = last_unimplemented_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    FaultRecord {
        exception_code: RINE_UNIMPLEMENTED_EXPORT,
        fault_address: 0,
        disposition: EXCEPTION_CONTINUE_SEARCH,
        dll: named.as_ref().map(|slot| slot.dll.clone()),
        function: named.map(|slot| slot.function.clone()),
        maturity: Some(UNIMPLEMENTED_MATURITY_TAG.to_owned()),
    }
}

/// Holds the function lookup tables for all reimplemented DLLs.
///
/// DLL names are normalized to lowercase. Function names are stored as-is
/// (Windows API names are case-sensitive).
pub struct DllRegistry {
    /// Map from lowercase DLL name → per-DLL function table.
    dlls: RwLock<HashMap<String, DllModule>>,
    /// Map from lowercase DLL name -> lazy provider factories, in the order
    /// they registered. The registry applies each factory over the previous
    /// ones' slots, so the factory registered last for one DLL owns its
    /// overlapping exports while earlier providers keep exports the later
    /// ones lack (issue #57).
    factories: HashMap<String, Vec<ProviderFactory>>,
    /// The lowercase DLL names the config file's `dll.force_stub` list
    /// pins: a forced DLL registers no provider factory or built-in
    /// plugin, and every lookup of its exports lands on the registry's
    /// fallback stub (issue #61). A plain `Vec` because the list is short,
    /// the probes in `forced_stub_probe` stay hashless, and a forced DLL
    /// consults none of the provider tables.
    forced_stub_dlls: Vec<String>,
    /// Map from lowercase DLL name -> per-DLL table of the `role: Override`
    /// entries that providers declared (issue #58). The registry consults
    /// these ahead of the DLL's own modules: one override entry answers one
    /// named export ahead of every provider that DLL's exports come from,
    /// and the DLL's remaining exports stay with their suppliers.
    overrides: RwLock<HashMap<String, DllModule>>,
    dynamic_libraries: RwLock<Vec<LoadedDynamicProviderLibrary>>,
    metrics: RegistryCounters,
}

type DllFactory = Arc<dyn Fn() -> Box<dyn DllPlugin> + Send + Sync + 'static>;

#[derive(Clone)]
enum ProviderFactory {
    Static(DllFactory),
    Dynamic(Arc<PathBuf>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DllRegistryMetrics {
    pub registered_dlls: usize,
    pub loaded_dlls: usize,
    pub name_lookups: usize,
    pub ordinal_lookups: usize,
    pub lazy_loads: usize,
    /// How many provider and module installs landed in the registry's
    /// tables: one per install call, builtin lazy DLL resolution included,
    /// not a provider tally. The plugin glue watches the number for movement
    /// as the sign that an answer registered after an image bound its
    /// imports, and re-patches what the image already bound (issue #62).
    pub providers_installed: usize,
    pub cache_hits: usize,
}

#[derive(Default)]
struct RegistryCounters {
    name_lookups: AtomicUsize,
    ordinal_lookups: AtomicUsize,
    lazy_loads: AtomicUsize,
    providers_installed: AtomicUsize,
    cache_hits: AtomicUsize,
}

impl RegistryCounters {
    fn snapshot(&self, registered_dlls: usize, loaded_dlls: usize) -> DllRegistryMetrics {
        DllRegistryMetrics {
            registered_dlls,
            loaded_dlls,
            name_lookups: self.name_lookups.load(Ordering::Relaxed),
            ordinal_lookups: self.ordinal_lookups.load(Ordering::Relaxed),
            lazy_loads: self.lazy_loads.load(Ordering::Relaxed),
            providers_installed: self.providers_installed.load(Ordering::Relaxed),
            cache_hits: self.cache_hits.load(Ordering::Relaxed),
        }
    }
}

/// A single reimplemented DLL module with its exported functions.
struct DllModule {
    /// Map from function name → function pointer.
    by_name: HashMap<&'static str, WinApiFunc>,
    /// Map from ordinal → function pointer.
    by_ordinal: HashMap<u16, WinApiFunc>,
    /// Set of function names that are stubs (low-priority implementations).
    stub_names: std::collections::HashSet<&'static str>,
    /// Set of function names that are partial implementations.
    partial_names: std::collections::HashSet<&'static str>,
}

impl DllModule {
    fn new() -> Self {
        Self {
            by_name: HashMap::new(),
            by_ordinal: HashMap::new(),
            stub_names: std::collections::HashSet::new(),
            partial_names: std::collections::HashSet::new(),
        }
    }
}

fn module_export_addresses(module: &DllModule) -> impl Iterator<Item = usize> + '_ {
    module
        .by_name
        .values()
        .chain(module.by_ordinal.values())
        .map(|&func| func as *const () as usize)
}

/// Result of looking up a single import.
#[derive(Debug, Clone, Copy)]
pub enum LookupResult {
    /// Found a fully-implemented Rust function for this import.
    Found(WinApiFunc),
    /// Found a partial implementation with some features missing.
    Partial(WinApiFunc),
    /// Found a stub implementation that provides default behavior.
    Stub(WinApiFunc),
    /// No implementation exists; no matching export, stub, or partial found.
    Unimplemented(WinApiFunc),
}

impl LookupResult {
    /// Get the function pointer regardless of implementation level.
    pub fn as_ptr(self) -> WinApiFunc {
        match self {
            LookupResult::Found(f)
            | LookupResult::Partial(f)
            | LookupResult::Stub(f)
            | LookupResult::Unimplemented(f) => f,
        }
    }
}

impl DllRegistry {
    /// Create an empty registry that can be populated lazily via plugin factories.
    pub fn new_lazy() -> Self {
        Self {
            dlls: RwLock::new(HashMap::new()),
            factories: HashMap::new(),
            forced_stub_dlls: Vec::new(),
            overrides: RwLock::new(HashMap::new()),
            dynamic_libraries: RwLock::new(Vec::new()),
            metrics: RegistryCounters::default(),
        }
    }

    /// Register a plugin factory for all DLL names declared by the plugin.
    ///
    /// The factory is called on first lookup of a DLL name, and the resulting
    /// module is cached for subsequent lookups.
    pub fn register_plugin_factory<F>(&mut self, factory: F)
    where
        F: Fn() -> Box<dyn DllPlugin> + Send + Sync + 'static,
    {
        let factory: DllFactory = Arc::new(factory);
        let names = {
            let plugin = factory();
            plugin
                .dll_names()
                .iter()
                .map(|name| normalize_dll_name(name))
                .collect::<Vec<_>>()
        };

        for name in names {
            // A DLL the config file forces to stub never registers its
            // built-in plugin: every export of it answers the fallback
            // stub instead (issue #61).
            if self.forced_stub_dlls.contains(&name) {
                continue;
            }
            self.factories
                .entry(name)
                .or_default()
                .push(ProviderFactory::Static(Arc::clone(&factory)));
        }
    }

    /// Register a lazily loaded dynamic provider library for specific DLL names.
    pub fn register_dynamic_provider_library<P>(&mut self, dll_names: &[&str], library_path: P)
    where
        P: AsRef<Path>,
    {
        let library_path = Arc::new(library_path.as_ref().to_path_buf());
        for dll_name in dll_names {
            let key = normalize_dll_name(dll_name);
            // A forced DLL loads no provider library either: no factory
            // for it ever opens (issue #61).
            if self.forced_stub_dlls.contains(&key) {
                continue;
            }
            self.factories
                .entry(key)
                .or_default()
                .push(ProviderFactory::Dynamic(Arc::clone(&library_path)));
        }
    }

    /// Build the registry from a set of DLL plugins.
    ///
    /// Each plugin declares which DLL name(s) it provides and returns its
    /// list of exports, stubs, and partial implementations. The registry
    /// collects everything into lookup tables and tracks them separately
    /// to distinguish fully-implemented, partial, and stubbed functions.
    pub fn from_plugins(plugins: &[&dyn DllPlugin]) -> Self {
        let reg = Self::new_lazy();

        for plugin in plugins {
            let dll_names = plugin.dll_names();
            let exports = plugin.exports();
            let stubs = plugin.stubs();
            let partials = plugin.partials();

            for dll_name in dll_names {
                reg.insert_module_for_dll(dll_name, &exports, &stubs, &partials);
            }

            tracing::debug!(
                dlls = ?dll_names,
                exports = exports.len(),
                stubs = stubs.len(),
                partials = partials.len(),
                "registered DLL plugin"
            );
        }

        reg
    }

    /// Publish the config file's `dll.force_stub` list into this registry:
    /// every export of a named DLL resolves to the registry's fallback
    /// stub (issue #61). Call this before any provider or built-in
    /// registers, so a forced DLL never loads an implementation for its
    /// slots.
    pub fn apply_force_stub(&mut self, dll: &DllConfig) {
        for name in dll.force_stub.iter().map(|name| normalize_dll_name(name)) {
            if !self.forced_stub_dlls.contains(&name) {
                self.forced_stub_dlls.push(name);
            }
        }
    }

    /// True when the normalized DLL name sits in the forced-stub list. The
    /// config file's list is short, so the linear scan is plenty and the
    /// probe stays hashless. (Issue #61 pins the guard ahead of every
    /// provider probe.)
    fn forced_stub_probe(&self, dll_key: &str) -> bool {
        self.forced_stub_dlls
            .iter()
            .any(|name| name.as_str() == dll_key)
    }

    /// Register the config file's provider entries for the DLL names the
    /// built-ins may still supply: every supplied name the config file's
    /// `search_order` leaves unnamed (issue #57). Call this before the
    /// built-in providers register, so a slot both providers carry stays
    /// with the built-in and the config provider only adds the DLLs the
    /// built-ins lack.
    pub fn register_extending_config_providers(&mut self, dll: &DllConfig) {
        self.register_config_providers(dll, |gated, name| !gated.contains(name));
    }

    /// Register the config file's provider entries for the DLL names the
    /// config file's `search_order` names (issue #57). Call this after the
    /// built-in providers register, so the config-file provider wins every
    /// slot both carry.
    pub fn register_stacking_config_providers(&mut self, dll: &DllConfig) {
        self.register_config_providers(dll, |gated, name| gated.contains(name));
    }

    fn register_config_providers(
        &mut self,
        dll: &DllConfig,
        supplies: impl Fn(&std::collections::HashSet<String>, &str) -> bool,
    ) {
        let gated = dll
            .search_order
            .iter()
            .map(|name| normalize_dll_name(name))
            .collect::<std::collections::HashSet<_>>();
        for entry in &dll.providers {
            // The names a provider entry supplies match the search order
            // the way the registry spells DLL names: aliased by
            // `normalize_dll_name` so `KERNEL32`, `kernel32` and
            // `kernel32.dll` are all one name.
            let supplied: Vec<String> = entry
                .dll_names
                .iter()
                .map(|name| normalize_dll_name(name))
                .filter(|name| supplies(&gated, name))
                .collect();
            if !supplied.is_empty() {
                let supplied: Vec<&str> = supplied.iter().map(String::as_str).collect();
                self.register_dynamic_provider_library(&supplied, &entry.so);
            }
        }
    }

    /// Look up a function by DLL name and function name.
    pub fn resolve_by_name(&self, dll: &str, name: &str) -> LookupResult {
        self.metrics.name_lookups.fetch_add(1, Ordering::Relaxed);
        let key = normalize_dll_name(dll);
        if self.forced_stub_probe(key.as_str()) {
            // The config file forced every export of this DLL onto the
            // fallback stub (issue #61); see `answer_forced_stub`.
            return self.answer_forced_stub(key.as_str(), name);
        }
        self.ensure_dll_loaded(&key);

        // A provider's override entry lands its slot ahead of every DLL's own
        // export, however that export was supplied: this is the single
        // resolution-precedence rule, not a special case at call sites
        // (issue #58).
        if let Some(result) = self.consult_overrides(&key, |module| lookup_in_module(module, name))
        {
            return result;
        }

        let dlls = self
            .dlls
            .read()
            .expect("dll registry read lock poisoned in resolve_by_name");
        if let Some(module) = dlls.get(key.as_str())
            && let Some(result) = lookup_in_module(module, name)
        {
            return result;
        }
        note_unimplemented_slot(key.as_str(), name);
        LookupResult::Unimplemented(unimplemented_fallback(name))
    }

    /// Look up a function by DLL name and ordinal number.
    pub fn resolve_by_ordinal(&self, dll: &str, ordinal: u16) -> LookupResult {
        self.metrics.ordinal_lookups.fetch_add(1, Ordering::Relaxed);
        let key = normalize_dll_name(dll);
        if self.forced_stub_probe(key.as_str()) {
            // The forced DLL's number lookup joins its name lookup on the
            // fallback stub (issue #61).
            return self.answer_forced_stub(key.as_str(), &format!("#{ordinal}"));
        }
        self.ensure_dll_loaded(&key);

        if let Some(result) = self.consult_overrides(&key, |module| {
            module
                .by_ordinal
                .get(&ordinal)
                .copied()
                .map(LookupResult::Found)
        }) {
            return result;
        }

        let dlls = self
            .dlls
            .read()
            .expect("dll registry read lock poisoned in resolve_by_ordinal");
        if let Some(module) = dlls.get(key.as_str())
            && let Some(&func) = module.by_ordinal.get(&ordinal)
        {
            return LookupResult::Found(func);
        }
        note_unimplemented_slot(key.as_str(), &format!("#{ordinal}"));
        LookupResult::Unimplemented(unimplemented_fallback(&format!("#{ordinal}")))
    }

    /// Every lookup of a forced DLL answers the fallback stub: the
    /// disposition the config file's runtime section names decides what a
    /// guest that calls through the slot sees, and the lookup counts as
    /// `Stub` so the loader binds the forced DLL's ordinary imports
    /// instead of failing the run (issue #61, and the exception
    /// `docs/standards.md` documents under "Fail loudly at import time").
    fn answer_forced_stub(&self, key: &str, function: &str) -> LookupResult {
        note_unimplemented_slot(key, function);
        // The forced slot answers the shape published for the export name, so
        // a guest calling through it cleans its stack like the real export
        // would have (issue #98).
        LookupResult::Stub(unimplemented_fallback(function))
    }

    /// Returns the list of DLL names this registry knows about.
    pub fn known_dlls(&self) -> Vec<String> {
        let mut names = self.factories.keys().cloned().collect::<Vec<_>>();

        let dlls = self
            .dlls
            .read()
            .expect("dll registry read lock poisoned in known_dlls");
        names.extend(dlls.keys().cloned());
        names.sort_unstable();
        names.dedup();
        names
    }

    /// Return a lightweight snapshot of registry counters.
    pub fn metrics(&self) -> DllRegistryMetrics {
        let registered_dlls = self.known_dlls().len();
        let loaded_dlls = self
            .dlls
            .read()
            .expect("dll registry read lock poisoned in metrics")
            .len();
        self.metrics.snapshot(registered_dlls, loaded_dlls)
    }

    /// Returns true if the registry has any implementation for the given DLL.
    pub fn has_dll(&self, dll: &str) -> bool {
        let key = normalize_dll_name(dll);
        if self
            .factories
            .get(key.as_str())
            .is_some_and(|factories| !factories.is_empty())
        {
            return true;
        }

        let dlls = self
            .dlls
            .read()
            .expect("dll registry read lock poisoned in has_dll");
        dlls.contains_key(key.as_str())
    }

    /// Returns true if the config file's `dll.force_stub` list names the
    /// DLL: the registry answers every export of it through the fallback
    /// stub, while nothing registers for it and `has_dll` stays false
    /// (issue #61). A caller that decides whether a DLL name already has an
    /// answer asks here as well, so a forced DLL never reaches a disk read.
    pub fn is_forced_stub_dll(&self, dll: &str) -> bool {
        self.forced_stub_probe(&normalize_dll_name(dll))
    }

    /// The addresses of the exports this registry carries for `dll`: named
    /// functions, partials, stubs, data exports, and ordinal functions,
    /// each as the host address inside the provider library that
    /// implements it. The loader indexes these to answer which module an
    /// address belongs to without resolving each export name on every
    /// query (issue #18). A DLL the registry lacks answers empty.
    pub fn export_addresses(&self, dll: &str) -> Vec<usize> {
        let key = normalize_dll_name(dll);
        self.ensure_dll_loaded(&key);

        // An overridden slot points at the address inside the override
        // provider's library, and the loader still owes every address a
        // module: the override tables travel beside the DLL's own exports
        // (issue #58).
        let mut addresses: Vec<usize> = Vec::new();
        {
            let overrides = self
                .overrides
                .read()
                .expect("dll registry read lock poisoned in export_addresses overrides");
            if let Some(module) = overrides.get(key.as_str()) {
                addresses.extend(module_export_addresses(module));
            }
        }

        let dlls = self
            .dlls
            .read()
            .expect("dll registry read lock poisoned in export_addresses");
        if let Some(module) = dlls.get(key.as_str()) {
            addresses.extend(module_export_addresses(module));
        }
        addresses
    }

    fn insert_module_for_dll(
        &self,
        dll_name: &str,
        exports: &[Export],
        stubs: &[StubExport],
        partials: &[PartialExport],
    ) {
        let key = normalize_dll_name(dll_name);
        let mut module = DllModule::new();
        populate_module(&mut module, exports, stubs, partials);

        let mut dlls = self
            .dlls
            .write()
            .expect("dll registry write lock poisoned while inserting module");
        // A later provider for the same DLL overlays its slots over the
        // earlier module's, so stacking one provider over another never
        // drops the earlier exports behind (issue #57).
        overlay_or_insert_module(&mut dlls, key, module);
        self.metrics
            .providers_installed
            .fetch_add(1, Ordering::Relaxed);
    }

    fn insert_dynamic_provider(&self, provider: &ResolvedDynamicProvider) {
        // A provider `.so` opened for one DLL self-names the DLLs it supplies,
        // including spellings no registration carried. A forced DLL answers
        // only the fallback stub, so its exports, override entries, and spies
        // never land in any table here (issue #61).
        let forced_dll = |dll_name: &str| self.forced_stub_probe(&normalize_dll_name(dll_name));
        let mut modules = provider
            .dll_names
            .iter()
            .filter(|dll_name| !forced_dll(dll_name))
            .map(|dll_name| (normalize_dll_name(dll_name), DllModule::new()))
            .collect::<HashMap<_, _>>();
        // A `role: Override` entry claims the DLL slot it names out of the
        // table that DLL's providers stack their own exports into, landing in
        // an override table the lookups consult first (issue #58).
        let mut override_modules: HashMap<String, DllModule> = HashMap::new();

        for export in &provider.exports {
            let normalized_dll_name = normalize_dll_name(&export.dll_name);
            if forced_dll(&normalized_dll_name) {
                continue;
            }
            match export.role {
                DynamicProviderExportRole::Provider => {
                    let module = modules
                        .entry(normalized_dll_name)
                        .or_insert_with(DllModule::new);
                    insert_export_in_module(module, export);
                }
                DynamicProviderExportRole::Override => {
                    let module = override_modules
                        .entry(normalized_dll_name)
                        .or_insert_with(DllModule::new);
                    insert_export_in_module(module, export);
                }
                DynamicProviderExportRole::CallThrough => {
                    // A call-through entry lands in the second pass below:
                    // the host first writes the prior winner into the
                    // entry's original-function slot, then the entry's spy
                    // takes the slot.
                }
            }
        }

        // The second pass for `role: CallThrough` entries (issue #60): the
        // host writes into the entry's original-function slot the winner
        // the registry resolves first — built-in or provider, the same
        // provider's own entries included — and then the entry's spy takes
        // the slot in the DLL's own table, binding like the export it
        // replaces.
        for export in provider
            .exports
            .iter()
            .filter(|export| export.role == DynamicProviderExportRole::CallThrough)
        {
            let normalized_dll_name = normalize_dll_name(&export.dll_name);
            if forced_dll(&normalized_dll_name) {
                continue;
            }
            let winner = self.first_resolved_winner(
                &normalized_dll_name,
                export,
                &override_modules,
                &modules,
            );
            if !export.original_slot.is_null() {
                // The slot is a function-pointer cell in the provider's own
                // image, and the provider library stays open beside the
                // registry for as long as the slot may be read. Where the
                // registry never resolved the slot, the host writes null,
                // and the spy tail-calls nothing.
                let original: *const () = winner.map_or_else(std::ptr::null, |f| f as *const ());
                // SAFETY: `resolve_descriptor_v2` rejects a call-through
                // entry whose slot pointer is null, and the entry passes
                // that check before its resolution reaches this table.
                unsafe { *export.original_slot = original };
            }
            let module = modules
                .entry(normalized_dll_name)
                .or_insert_with(DllModule::new);
            insert_export_in_module(module, export);
        }

        if !override_modules.is_empty() {
            let mut overrides = self
                .overrides
                .write()
                .expect("dll registry write lock poisoned while inserting dynamic override tables");
            for (dll_name, module) in override_modules {
                overlay_or_insert_module(&mut overrides, dll_name, module);
            }
        }

        let mut dlls = self
            .dlls
            .write()
            .expect("dll registry write lock poisoned while inserting dynamic provider modules");
        for (dll_name, module) in modules {
            overlay_or_insert_module(&mut dlls, dll_name, module);
        }
        self.metrics
            .providers_installed
            .fetch_add(1, Ordering::Relaxed);
    }

    fn ensure_dll_loaded(&self, normalized_dll_name: &str) {
        {
            let dlls = self
                .dlls
                .read()
                .expect("dll registry read lock poisoned while checking module cache");
            if dlls.contains_key(normalized_dll_name) {
                self.metrics.cache_hits.fetch_add(1, Ordering::Relaxed);
                return;
            }
        }

        let Some(factories) = self.factories.get(normalized_dll_name).cloned() else {
            return;
        };

        // The registry applies every provider registered for this DLL, each
        // overlaid over the previous ones' slots: the provider registered
        // last owns the overlapping exports, and the earlier providers keep
        // serving exports the later ones lack (issue #57).
        for factory in factories {
            match factory {
                ProviderFactory::Static(factory) => {
                    let plugin = factory();
                    let exports = plugin.exports();
                    let stubs = plugin.stubs();
                    let partials = plugin.partials();

                    self.insert_module_for_dll(normalized_dll_name, &exports, &stubs, &partials);
                    self.metrics.lazy_loads.fetch_add(1, Ordering::Relaxed);

                    tracing::debug!(
                        dll = normalized_dll_name,
                        exports = exports.len(),
                        stubs = stubs.len(),
                        partials = partials.len(),
                        "loaded DLL plugin on demand"
                    );
                }
                ProviderFactory::Dynamic(path) => {
                    let result = unsafe { LoadedDynamicProviderLibrary::open(path.as_ref()) };
                    match result {
                        Ok(provider) => {
                            let provider_name = provider.resolved.provider_name.clone();
                            let export_count = provider.resolved.exports.len();
                            self.insert_dynamic_provider(&provider.resolved);
                            self.dynamic_libraries
                                .write()
                                .expect(
                                    "dll registry write lock poisoned while storing dynamic library",
                                )
                                .push(provider);
                            self.metrics.lazy_loads.fetch_add(1, Ordering::Relaxed);

                            tracing::debug!(
                                dll = normalized_dll_name,
                                provider = provider_name,
                                path = %path.display(),
                                exports = export_count,
                                "loaded dynamic DLL provider on demand"
                            );
                        }
                        Err(error) => {
                            tracing::error!(
                                dll = normalized_dll_name,
                                path = %path.display(),
                                error = %error,
                                "failed to load dynamic DLL provider"
                            );
                        }
                    }
                }
            }
        }
    }
}

fn dynamic_export_target(export: &ResolvedDynamicExport) -> WinApiFunc {
    match export.kind {
        DynamicProviderExportKind::NamedData => unsafe {
            core::mem::transmute::<*const (), WinApiFunc>(export.target)
        },
        DynamicProviderExportKind::NamedFunction | DynamicProviderExportKind::OrdinalFunction => unsafe {
            core::mem::transmute::<*const (), WinApiFunc>(export.target)
        },
    }
}

/// Land one provider export entry in the per-DLL table that supplies its
/// slot: the entry's maturity status rides along as the table's mark, so an
/// override binds exactly the lookup lane the export it replaces answers.
fn insert_export_in_module(module: &mut DllModule, export: &ResolvedDynamicExport) {
    let target = dynamic_export_target(export);

    match export.kind {
        DynamicProviderExportKind::NamedFunction | DynamicProviderExportKind::NamedData => {
            let Some(name) = export.export_name.as_deref() else {
                return;
            };
            // The registry's name keys live for the process lifetime, as the
            // plugin export names it overlays.
            let name = Box::leak(name.to_owned().into_boxed_str());
            module.by_name.insert(name, target);
            match export.status {
                DynamicProviderExportStatus::Implemented => {}
                DynamicProviderExportStatus::Partial => {
                    module.partial_names.insert(name);
                }
                DynamicProviderExportStatus::Stub => {
                    module.stub_names.insert(name);
                }
            }
        }
        DynamicProviderExportKind::OrdinalFunction => {
            module.by_ordinal.insert(export.ordinal, target);
        }
    }
}

/// One per-DLL table picks the lookup lane filling a named slot by its
/// maturity marks: shared by the DLL's own module and a provider's override
/// table, so an override answers `Found`/`Partial`/`Stub` exactly like the
/// export it replaces (issue #58).
fn lookup_in_module(module: &DllModule, name: &str) -> Option<LookupResult> {
    let &func = module.by_name.get(name)?;
    Some(if module.stub_names.contains(name) {
        LookupResult::Stub(func)
    } else if module.partial_names.contains(name) {
        LookupResult::Partial(func)
    } else {
        LookupResult::Found(func)
    })
}

/// A DLL's override table consults for the first lookup that answers the
/// slot, the closure naming which lane of the table to read: an override
/// entry answers ahead of every supplier that DLL's export comes from
/// (issue #58). The table's read lock never nests beside the DLL modules'
/// lock, so the two lookups take it in sequence.
impl DllRegistry {
    fn consult_overrides<T>(
        &self,
        key: &str,
        lookup: impl FnOnce(&DllModule) -> Option<T>,
    ) -> Option<T> {
        let overrides = self
            .overrides
            .read()
            .expect("dll registry read lock poisoned consulting provider overrides");
        overrides.get(key).and_then(lookup)
    }

    /// The answer the registry had already resolved for the slot a
    /// `CallThrough` entry names, in one lane — the lane the entry is
    /// keyed on. The lookup order follows the tables' precedence: this
    /// provider's own `Override` entries, then the committed override
    /// table, then the same provider's entries that landed ahead of the
    /// spy in the same call, then the DLL's committed module. A later spy
    /// chains onto the earlier one, since the earlier spy's target answers
    /// this lookup like any other entry (issue #60).
    fn first_resolved_winner(
        &self,
        key: &str,
        export: &ResolvedDynamicExport,
        local_overrides: &HashMap<String, DllModule>,
        local_modules: &HashMap<String, DllModule>,
    ) -> Option<WinApiFunc> {
        // A self-contained provider that supplies an export and spies on
        // it hands its spy its own implementation, not the built-in
        // behind it: the provider's entry answers the lookup because the
        // spy lands in the same module table on top of it (issue #60).
        if let Some(winner) = winner_in_module(local_overrides.get(key), export) {
            return Some(winner);
        }

        {
            let overrides = self
                .overrides
                .read()
                .expect("dll registry read lock poisoned consulting overrides for a spy");
            if let Some(winner) = winner_in_module(overrides.get(key), export) {
                return Some(winner);
            }
        }

        if let Some(winner) = winner_in_module(local_modules.get(key), export) {
            return Some(winner);
        }

        let dlls = self
            .dlls
            .read()
            .expect("dll registry read lock poisoned consulting a spy's dll");
        winner_in_module(dlls.get(key), export)
    }
}

/// The one slot a `CallThrough` entry names inside a module table, keyed on
/// the entry's lane alone: the name or the number, never both (issue #60).
/// A call-through entry naming a data export never reaches this lookup:
/// `resolve_descriptor_v2` rejects the pair at load.
fn winner_in_module(
    module: Option<&DllModule>,
    export: &ResolvedDynamicExport,
) -> Option<WinApiFunc> {
    let module = module?;
    match export.kind {
        DynamicProviderExportKind::NamedFunction => {
            module.by_name.get(export.export_name.as_deref()?).copied()
        }
        DynamicProviderExportKind::NamedData => None,
        DynamicProviderExportKind::OrdinalFunction => {
            module.by_ordinal.get(&export.ordinal).copied()
        }
    }
}

/// Overlay a provider's module onto the DLL's earlier modules, or install
/// it where the DLL has none yet.
fn overlay_or_insert_module(
    dlls: &mut HashMap<String, DllModule>,
    dll_name: String,
    module: DllModule,
) {
    if let Some(existing) = dlls.get_mut(&dll_name) {
        merge_modules(existing, module);
    } else {
        dlls.insert(dll_name, module);
    }
}

/// Overlay one provider's module over the same DLL's earlier providers: the
/// later provider wins its overlapping name and ordinal slots, its maturity
/// marks follow its own, and slots only the earlier provider carries stay
/// with it (issue #57).
fn merge_modules(existing: &mut DllModule, provider: DllModule) {
    for (name, func) in provider.by_name {
        existing.by_name.insert(name, func);
        if provider.stub_names.contains(name) {
            existing.partial_names.remove(name);
            existing.stub_names.insert(name);
        } else if provider.partial_names.contains(name) {
            existing.stub_names.remove(name);
            existing.partial_names.insert(name);
        } else {
            existing.stub_names.remove(name);
            existing.partial_names.remove(name);
        }
    }
    for (ordinal, func) in provider.by_ordinal {
        existing.by_ordinal.insert(ordinal, func);
    }
}

fn populate_module(
    module: &mut DllModule,
    exports: &[Export],
    stubs: &[StubExport],
    partials: &[PartialExport],
) {
    // Register fully-implemented exports. Maturity precedence across
    // providers lives in `merge_modules`, not here: this populates a
    // module one provider owns.
    for export in exports {
        match export {
            Export::Func(name, func) => {
                module.by_name.insert(name, *func);
            }
            Export::Ordinal(ord, func) => {
                module.by_ordinal.insert(*ord, *func);
            }
            Export::Data(name, addr) => {
                // SAFETY: data pointers are stored as WinApiFunc for
                // uniform IAT writing. The PE reads the raw address and
                // does not call it as a function.
                let func = unsafe { core::mem::transmute::<*const (), WinApiFunc>(*addr) };
                module.by_name.insert(name, func);
            }
        }
    }

    // Register stubs.
    for stub_export in stubs {
        module.by_name.insert(stub_export.name, stub_export.func);
        module.stub_names.insert(stub_export.name);
    }

    // Register partials.
    for partial_export in partials {
        module
            .by_name
            .insert(partial_export.name, partial_export.func);
        module.partial_names.insert(partial_export.name);
    }
}

/// Normalize a DLL name: lowercase, ensure `.dll` extension.
fn normalize_dll_name(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".dll") {
        lower
    } else {
        format!("{lower}.dll")
    }
}

/// The fallback slot a stubbed or unimplemented lookup answers with. The
/// slot obeys the disposition the config file's runtime section names
/// (issue #32) — where it once printed to stderr and aborted. The stderr
/// line never comes back: the wire contract keeps stderr clean, and the
/// `terminate` disposition keeps the rest of the crash lane whole.
#[cfg(target_arch = "x86_64")]
unsafe extern "win64" fn unimplemented_export_stub() -> u64 {
    answer_stub()
}

/// The x86 fallback thunk answers a guest that calls the Win32 API as the
/// interface declares it — an `stdcall` call whose arguments the callee pops.
/// A thunk that pops nothing leaks the guest's pushed argument across the
/// stubbed call: the guest carries on with its stack one word off, and the
/// next host call it enters faults on its misaligned stack (issue #98). So
/// the x86 thunk is shape-selected from the arity the plugin crates publish
/// for the export name, and answers with the same cleanup the real export
/// would have done.
#[cfg(not(target_arch = "x86_64"))]
const UNIMPLEMENTED_EXPORT_SHAPES: &[(&str, u8)] =
    include!(concat!(env!("OUT_DIR"), "/export_shapes.rs"));

/// The published arity of an x86 export name. Names the table lack — an
/// ordinal lookup, an export no plugin crate published — have no shape, and
/// the slot takes the thunk that pops no arguments.
#[cfg(not(target_arch = "x86_64"))]
fn stub_shape_arity(function: &str) -> Option<u8> {
    UNIMPLEMENTED_EXPORT_SHAPES
        .iter()
        .find_map(|&(name, arity)| (name == function).then_some(arity))
}

/// One x86 fallback thunk: the `extern "stdcall"` cleanup of one published
/// arity, `arity` parameter words dropped for the disposition's answer.
#[cfg(not(target_arch = "x86_64"))]
macro_rules! stub_shape_thunk {
    ($name:ident $(, $arg:ident)* $(,)?) => {
        #[allow(
            clippy::missing_safety_doc,
            clippy::too_many_arguments,
            unused_variables,
            reason = "one thunk per published x86 export shape"
        )]
        unsafe extern "stdcall" fn $name( $( $arg: usize ),* ) -> u32 {
            answer_stub() as u32
        }
    };
}

#[cfg(not(target_arch = "x86_64"))]
stub_shape_thunk!(stub_shape_arity0);
#[cfg(not(target_arch = "x86_64"))]
stub_shape_thunk!(stub_shape_arity1, arg0);
#[cfg(not(target_arch = "x86_64"))]
stub_shape_thunk!(stub_shape_arity2, arg0, arg1);
#[cfg(not(target_arch = "x86_64"))]
stub_shape_thunk!(stub_shape_arity3, arg0, arg1, arg2);
#[cfg(not(target_arch = "x86_64"))]
stub_shape_thunk!(stub_shape_arity4, arg0, arg1, arg2, arg3);
#[cfg(not(target_arch = "x86_64"))]
stub_shape_thunk!(stub_shape_arity5, arg0, arg1, arg2, arg3, arg4);
#[cfg(not(target_arch = "x86_64"))]
stub_shape_thunk!(stub_shape_arity6, arg0, arg1, arg2, arg3, arg4, arg5);
#[cfg(not(target_arch = "x86_64"))]
stub_shape_thunk!(stub_shape_arity7, arg0, arg1, arg2, arg3, arg4, arg5, arg6);
#[cfg(not(target_arch = "x86_64"))]
stub_shape_thunk!(
    stub_shape_arity8,
    arg0,
    arg1,
    arg2,
    arg3,
    arg4,
    arg5,
    arg6,
    arg7
);
#[cfg(not(target_arch = "x86_64"))]
stub_shape_thunk!(
    stub_shape_arity9,
    arg0,
    arg1,
    arg2,
    arg3,
    arg4,
    arg5,
    arg6,
    arg7,
    arg8
);
#[cfg(not(target_arch = "x86_64"))]
stub_shape_thunk!(
    stub_shape_arity10,
    arg0,
    arg1,
    arg2,
    arg3,
    arg4,
    arg5,
    arg6,
    arg7,
    arg8,
    arg9
);
#[cfg(not(target_arch = "x86_64"))]
stub_shape_thunk!(
    stub_shape_arity11,
    arg0,
    arg1,
    arg2,
    arg3,
    arg4,
    arg5,
    arg6,
    arg7,
    arg8,
    arg9,
    arg10
);
#[cfg(not(target_arch = "x86_64"))]
stub_shape_thunk!(
    stub_shape_arity12,
    arg0,
    arg1,
    arg2,
    arg3,
    arg4,
    arg5,
    arg6,
    arg7,
    arg8,
    arg9,
    arg10,
    arg11
);
#[cfg(not(target_arch = "x86_64"))]
stub_shape_thunk!(
    stub_shape_arity13,
    arg0,
    arg1,
    arg2,
    arg3,
    arg4,
    arg5,
    arg6,
    arg7,
    arg8,
    arg9,
    arg10,
    arg11,
    arg12
);
#[cfg(not(target_arch = "x86_64"))]
stub_shape_thunk!(
    stub_shape_arity14,
    arg0,
    arg1,
    arg2,
    arg3,
    arg4,
    arg5,
    arg6,
    arg7,
    arg8,
    arg9,
    arg10,
    arg11,
    arg12,
    arg13
);
#[cfg(not(target_arch = "x86_64"))]
stub_shape_thunk!(
    stub_shape_arity15,
    arg0,
    arg1,
    arg2,
    arg3,
    arg4,
    arg5,
    arg6,
    arg7,
    arg8,
    arg9,
    arg10,
    arg11,
    arg12,
    arg13,
    arg14
);

/// The fallback thunk for a shape the plugin crates never published: the
/// host never learned the parameter words to pop, so the thunk pops none.
/// Published x86 exports all carry a shape; the shape-free thunk answers
/// ordinal lookups and names no plugin publishes.
#[cfg(not(target_arch = "x86_64"))]
unsafe extern "C" fn unimplemented_export_stub() -> u32 {
    answer_stub() as u32
}

/// The disposition the slot answers when the guest calls through it:
/// `terminate` aborts into the crash path it travels today, `return-zero`
/// hands the guest a zero in the return register and keeps the run
/// working, and `raise` enters the exception chain with a synthesized
/// fault record naming the slot (ADR-0001).
fn answer_stub() -> u64 {
    match stub_disposition() {
        StubDisposition::Terminate => std::process::abort(),
        StubDisposition::ReturnZero => 0,
        StubDisposition::Raise => raise_unimplemented_export_fault(),
    }
}

/// `raise` at the chain's head: the launcher's published dispatcher entry
/// walks the synthesized record through the filter stage and, unless the
/// filter resumed the run, the exit-code stage. A filter answering
/// `EXCEPTION_CONTINUE_EXECUTION` resumes: the stubbed call comes back with
/// a zero, like `return-zero` leaves it. Without that chain head — a
/// registry build the launcher never wired — the call ends like
/// `terminate` leaves it.
fn raise_unimplemented_export_fault() -> u64 {
    match unimplemented_export_fault() {
        Some(handler) => {
            // SAFETY: the published value names a live chain head, and the
            // record borrowed here stays live across the call.
            match unsafe { handler(&synthesized_fault_record()) } {
                EXCEPTION_CONTINUE_EXECUTION => 0,
                // The chain head's exit-code stage ends the run itself, so
                // only a resumed fault returns here. Anything else ends
                // like `terminate` leaves it.
                _ => std::process::abort(),
            }
        }
        None => std::process::abort(),
    }
}

/// The fallback stub as a registry function pointer: the slot answers
/// `return-zero` through the return register, which `WinApiFunc` itself
/// never spells. The transmute follows the precedent `as_win_api!` sets
/// for plugin exports: the PE caller invokes through the IAT with its own
/// argument layout either way.
fn unimplemented_fallback(function: &str) -> WinApiFunc {
    #[cfg(target_arch = "x86_64")]
    {
        // x64 Win32 knows no callee-cleaned ABI: the thunk is shape-free, and
        // no stubbed call ever leaves a 64-bit guest stack short a word.
        let _ = function;
        let stub: unsafe extern "win64" fn() -> u64 = unimplemented_export_stub;
        // SAFETY: all function pointers are pointer-sized.
        unsafe { core::mem::transmute::<*const (), WinApiFunc>(stub as *const ()) }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        // The published shape answers its thunk, the guest's `stdcall` call
        // balanced by the thunk popping the parameter words (issue #98). The
        // shape-free thunk answers an ordinal lookup, or a name no plugin
        // crate publishes.
        let stub: *const () = match stub_shape_arity(function) {
            Some(0) => stub_shape_arity0 as *const (),
            Some(1) => stub_shape_arity1 as *const (),
            Some(2) => stub_shape_arity2 as *const (),
            Some(3) => stub_shape_arity3 as *const (),
            Some(4) => stub_shape_arity4 as *const (),
            Some(5) => stub_shape_arity5 as *const (),
            Some(6) => stub_shape_arity6 as *const (),
            Some(7) => stub_shape_arity7 as *const (),
            Some(8) => stub_shape_arity8 as *const (),
            Some(9) => stub_shape_arity9 as *const (),
            Some(10) => stub_shape_arity10 as *const (),
            Some(11) => stub_shape_arity11 as *const (),
            Some(12) => stub_shape_arity12 as *const (),
            Some(13) => stub_shape_arity13 as *const (),
            Some(14) => stub_shape_arity14 as *const (),
            Some(15) => stub_shape_arity15 as *const (),
            _ => unimplemented_export_stub as *const (),
        };
        // SAFETY: all function pointers are pointer-sized.
        unsafe { core::mem::transmute::<*const (), WinApiFunc>(stub) }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::LazyLock;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::Export;
    use rine_types::config::ProviderEntry;

    struct TestPlugin;

    #[cfg(target_arch = "x86_64")]
    unsafe extern "win64" fn lazy_fake_func() {}

    #[cfg(not(target_arch = "x86_64"))]
    unsafe extern "C" fn lazy_fake_func() {}

    static LAZY_FACTORY_CALLS: AtomicUsize = AtomicUsize::new(0);
    static LAZY_EXPORT_CALLS: AtomicUsize = AtomicUsize::new(0);

    struct LazyTestPlugin;

    // Serializes tests touching this crate's process-wide published config
    // seams — the stub disposition and the unimplemented-export fault every
    // fallback slot reads — behind one lock (docs/singleton-inventory.md).
    static TEST_MUTEX: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    impl DllPlugin for TestPlugin {
        fn dll_names(&self) -> &[&str] {
            &["test.dll"]
        }

        fn exports(&self) -> Vec<Export> {
            #[cfg(target_arch = "x86_64")]
            unsafe extern "win64" fn fake_func() {}

            #[cfg(not(target_arch = "x86_64"))]
            unsafe extern "C" fn fake_func() {}

            vec![
                Export::Func("TestFunc", fake_func),
                Export::Ordinal(42, fake_func),
            ]
        }
    }

    impl DllPlugin for LazyTestPlugin {
        fn dll_names(&self) -> &[&str] {
            &["lazy.dll"]
        }

        fn exports(&self) -> Vec<Export> {
            LAZY_EXPORT_CALLS.fetch_add(1, Ordering::SeqCst);
            vec![Export::Func("LazyFunc", lazy_fake_func)]
        }
    }

    #[test]
    fn normalize_adds_dll_extension() {
        assert_eq!(normalize_dll_name("kernel32"), "kernel32.dll");
        assert_eq!(normalize_dll_name("KERNEL32.DLL"), "kernel32.dll");
        assert_eq!(normalize_dll_name("msvcrt.dll"), "msvcrt.dll");
    }

    #[test]
    fn plugin_registration_works() {
        let _guard = TEST_MUTEX.lock().unwrap();
        let plugin = TestPlugin;
        let reg = DllRegistry::from_plugins(&[&plugin]);

        assert!(reg.has_dll("test.dll"));
        assert!(matches!(
            reg.resolve_by_name("test.dll", "TestFunc"),
            LookupResult::Found(_)
        ));
        assert!(matches!(
            reg.resolve_by_ordinal("test.dll", 42),
            LookupResult::Found(_)
        ));
        assert!(matches!(
            reg.resolve_by_name("test.dll", "Missing"),
            LookupResult::Unimplemented(_)
        ));
    }

    #[test]
    fn export_addresses_indexes_registered_exports() {
        // The loader indexes a plugin-backed DLL's export addresses to
        // answer which module an address belongs to (issue #18): every
        // registered export, functions and ordinals alike, answers as the
        // host address it was registered with.
        #[cfg(target_arch = "x86_64")]
        unsafe extern "win64" fn indexed_named() {}
        #[cfg(target_arch = "x86_64")]
        unsafe extern "win64" fn indexed_ordinal() {}
        #[cfg(not(target_arch = "x86_64"))]
        unsafe extern "C" fn indexed_named() {}
        #[cfg(not(target_arch = "x86_64"))]
        unsafe extern "C" fn indexed_ordinal() {}

        let reg = DllRegistry::from_plugins(&[]);
        assert!(reg.export_addresses("indexed.dll").is_empty());

        struct IndexedPlugin;
        impl DllPlugin for IndexedPlugin {
            fn dll_names(&self) -> &[&str] {
                &["indexed.dll"]
            }
            fn exports(&self) -> Vec<Export> {
                vec![
                    Export::Func("IndexedNamed", indexed_named),
                    Export::Ordinal(7, indexed_ordinal),
                ]
            }
        }
        let reg = DllRegistry::from_plugins(&[&IndexedPlugin]);
        let mut expected = vec![
            indexed_named as *const () as usize,
            indexed_ordinal as *const () as usize,
        ];
        expected.sort();
        let mut addresses = reg.export_addresses("indexed.dll");
        addresses.sort();
        assert_eq!(
            addresses, expected,
            "registered export addresses answer as registered"
        );
    }

    #[test]
    fn unknown_dll_returns_unimplemented() {
        let _guard = TEST_MUTEX.lock().unwrap();
        let reg = DllRegistry::from_plugins(&[]);
        assert!(!reg.has_dll("imaginary.dll"));
        assert!(matches!(
            reg.resolve_by_name("imaginary.dll", "Foo"),
            LookupResult::Unimplemented(_)
        ));
    }

    #[test]
    fn a_published_disposition_answers_every_fallback_slot() {
        let _guard = TEST_MUTEX.lock().unwrap();
        // The launcher publishes the config file's runtime disposition once
        // before the run; every fallback slot reads it at call time. The
        // default is `terminate`, which is today's behavior (issue #32).
        // One test owns the global: it ends as it found it.
        assert_eq!(stub_disposition(), StubDisposition::Terminate);
        set_stub_disposition(StubDisposition::ReturnZero);
        assert_eq!(stub_disposition(), StubDisposition::ReturnZero);
        set_stub_disposition(StubDisposition::Raise);
        assert_eq!(stub_disposition(), StubDisposition::Raise);
        set_stub_disposition(StubDisposition::Terminate);
    }

    #[test]
    fn installing_the_host_stub_disposition_lands_both_halves() {
        let _guard = TEST_MUTEX.lock().unwrap();
        // The install export is what carries the published disposition
        // into a provider image's copy of this crate (issue #70): it lands
        // the disposition the fallback answers and the chain head a
        // `raise` fault walks, so a slot served there obeys the run.
        unsafe extern "C" fn stub_chain_head(_record: &FaultRecord) -> i32 {
            EXCEPTION_CONTINUE_EXECUTION
        }
        let chain_head: UnimplementedExportFault = stub_chain_head;
        let answered = unsafe {
            rine_install_host_stub_disposition(
                StubDisposition::Raise.to_u8() as u32,
                chain_head as usize,
            )
        };
        assert_eq!(answered, 1, "the install names the accepted value");
        assert_eq!(
            stub_disposition(),
            StubDisposition::Raise,
            "the installed disposition is the one the fallback answers"
        );
        assert!(
            unimplemented_export_fault().is_some(),
            "the installed chain head is the one a `raise` walks"
        );
        // The disposition ends as the neighbouring lane found it; the
        // installed chain head stays, and no lane reads for its absence.
        set_stub_disposition(StubDisposition::Terminate);
    }

    #[test]
    fn the_synthesized_record_names_the_slot_the_registry_last_served() {
        let _guard = TEST_MUTEX.lock().unwrap();
        // The `raise` disposition's record names the DLL and export the
        // fallback was served for, tagged with the registry's maturity for
        // the fallback (issue #32).
        note_unimplemented_slot("kernel32.dll", "broken_helper");
        let record = synthesized_fault_record();
        assert_eq!(record.exception_code, RINE_UNIMPLEMENTED_EXPORT);
        assert_eq!(record.fault_address, 0);
        assert_eq!(record.dll.as_deref(), Some("kernel32.dll"));
        assert_eq!(record.function.as_deref(), Some("broken_helper"));
        assert_eq!(
            record.maturity.as_deref(),
            Some("unimplemented"),
            "the fallback's maturity tag"
        );
    }

    #[test]
    fn lazy_factory_loads_on_first_hit_and_caches() {
        LAZY_FACTORY_CALLS.store(0, Ordering::SeqCst);
        LAZY_EXPORT_CALLS.store(0, Ordering::SeqCst);

        let mut reg = DllRegistry::new_lazy();
        reg.register_plugin_factory(|| {
            LAZY_FACTORY_CALLS.fetch_add(1, Ordering::SeqCst);
            Box::new(LazyTestPlugin)
        });

        assert!(reg.has_dll("lazy.dll"));
        assert_eq!(LAZY_FACTORY_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(LAZY_EXPORT_CALLS.load(Ordering::SeqCst), 0);
        assert_eq!(reg.metrics().registered_dlls, 1);
        assert_eq!(reg.metrics().loaded_dlls, 0);

        assert!(matches!(
            reg.resolve_by_name("lazy.dll", "LazyFunc"),
            LookupResult::Found(_)
        ));
        assert_eq!(LAZY_EXPORT_CALLS.load(Ordering::SeqCst), 1);
        let metrics = reg.metrics();
        assert_eq!(metrics.name_lookups, 1);
        assert_eq!(metrics.lazy_loads, 1);
        assert_eq!(metrics.loaded_dlls, 1);
        assert_eq!(metrics.cache_hits, 0);

        assert!(matches!(
            reg.resolve_by_name("lazy.dll", "LazyFunc"),
            LookupResult::Found(_)
        ));
        assert_eq!(LAZY_EXPORT_CALLS.load(Ordering::SeqCst), 1);
        let metrics = reg.metrics();
        assert_eq!(metrics.name_lookups, 2);
        assert_eq!(metrics.lazy_loads, 1);
        assert_eq!(metrics.cache_hits, 1);
    }

    #[test]
    fn lazy_unknown_dll_still_falls_back_to_unimplemented() {
        let _guard = TEST_MUTEX.lock().unwrap();
        let mut reg = DllRegistry::new_lazy();
        reg.register_plugin_factory(|| Box::new(LazyTestPlugin));

        assert!(matches!(
            reg.resolve_by_name("missing.dll", "Anything"),
            LookupResult::Unimplemented(_)
        ));
    }

    #[test]
    fn dynamic_provider_missing_library_keeps_stub_fallback() {
        let _guard = TEST_MUTEX.lock().unwrap();
        let mut reg = DllRegistry::new_lazy();
        reg.register_dynamic_provider_library(
            &["dynamic-missing.dll"],
            Path::new("/definitely/missing/librine_missing_provider.so"),
        );

        assert!(matches!(
            reg.resolve_by_name("dynamic-missing.dll", "Anything"),
            LookupResult::Unimplemented(_)
        ));
    }

    // The stacking lane issue #57 drives: a config-file provider registers
    // beside the built-ins for the DLL names it supplies, and whichever
    // provider registered last for one DLL wins its overlapping slots while
    // the earlier providers keep serving exports the later one lacks.
    static STACKER_SHARED_SLOT_CALLED: AtomicUsize = AtomicUsize::new(0);
    static BASE_SHARED_SLOT_CALLED: AtomicUsize = AtomicUsize::new(0);
    static ONLY_BASE_SLOT_CALLED: AtomicUsize = AtomicUsize::new(0);
    static BASE_ORDINAL_CALLED: AtomicUsize = AtomicUsize::new(0);
    static STACKER_ORDINAL_CALLED: AtomicUsize = AtomicUsize::new(0);

    #[cfg(target_arch = "x86_64")]
    unsafe extern "win64" fn base_shared_slot() {
        BASE_SHARED_SLOT_CALLED.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg(not(target_arch = "x86_64"))]
    unsafe extern "C" fn base_shared_slot() {
        BASE_SHARED_SLOT_CALLED.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg(target_arch = "x86_64")]
    unsafe extern "win64" fn only_base_slot() {
        ONLY_BASE_SLOT_CALLED.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg(not(target_arch = "x86_64"))]
    unsafe extern "C" fn only_base_slot() {
        ONLY_BASE_SLOT_CALLED.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg(target_arch = "x86_64")]
    unsafe extern "win64" fn stacking_shared_slot() {
        STACKER_SHARED_SLOT_CALLED.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg(not(target_arch = "x86_64"))]
    unsafe extern "C" fn stacking_shared_slot() {
        STACKER_SHARED_SLOT_CALLED.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg(target_arch = "x86_64")]
    unsafe extern "win64" fn base_ordinal_slot() {
        BASE_ORDINAL_CALLED.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg(not(target_arch = "x86_64"))]
    unsafe extern "C" fn base_ordinal_slot() {
        BASE_ORDINAL_CALLED.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg(target_arch = "x86_64")]
    unsafe extern "win64" fn stacking_ordinal_slot() {
        STACKER_ORDINAL_CALLED.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg(not(target_arch = "x86_64"))]
    unsafe extern "C" fn stacking_ordinal_slot() {
        STACKER_ORDINAL_CALLED.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg(target_arch = "x86_64")]
    unsafe extern "win64" fn mark_base_slot() {}

    #[cfg(not(target_arch = "x86_64"))]
    unsafe extern "C" fn mark_base_slot() {}

    #[cfg(target_arch = "x86_64")]
    unsafe extern "win64" fn ignored_slot() {}

    #[cfg(not(target_arch = "x86_64"))]
    unsafe extern "C" fn ignored_slot() {}

    struct BaseStackPlugin;

    impl DllPlugin for BaseStackPlugin {
        fn dll_names(&self) -> &[&str] {
            &["stacked.dll"]
        }

        fn exports(&self) -> Vec<Export> {
            vec![
                Export::Func("SharedSlot", base_shared_slot),
                Export::Func("OnlyBase", only_base_slot),
                Export::Func("Marked", mark_base_slot),
                Export::Ordinal(71, base_ordinal_slot),
            ]
        }
    }

    struct StackingPlugin;

    impl DllPlugin for StackingPlugin {
        fn dll_names(&self) -> &[&str] {
            &["stacked.dll"]
        }

        fn exports(&self) -> Vec<Export> {
            vec![
                Export::Func("SharedSlot", stacking_shared_slot),
                Export::Ordinal(71, stacking_ordinal_slot),
            ]
        }

        fn stubs(&self) -> Vec<StubExport> {
            vec![StubExport {
                name: "Marked",
                func: ignored_slot,
            }]
        }
    }

    #[test]
    fn the_last_provider_registered_for_a_dll_wins_its_overlapping_slots() {
        // One DLL can carry several providers, each stacked over the
        // earlier ones' overlapping slots. Exports the later provider
        // lacks stay with the provider that first carried them, so
        // stacking one DLL's exports over another's never drops the
        // earlier exports behind. Ordinal slots and maturity marks follow
        // the same precedence: the later provider owns the shared ordinal,
        // and a slot it stubs is answered as a stub. This precedence rule
        // is what puts a config-file provider ahead of the built-ins for
        // the DLLs `search_order` names, and it is the single rule issue
        // #56's override entries ride.
        let mut reg = DllRegistry::new_lazy();
        reg.register_plugin_factory(|| Box::new(BaseStackPlugin));
        reg.register_plugin_factory(|| Box::new(StackingPlugin));

        STACKER_SHARED_SLOT_CALLED.store(0, Ordering::SeqCst);
        BASE_SHARED_SLOT_CALLED.store(0, Ordering::SeqCst);
        ONLY_BASE_SLOT_CALLED.store(0, Ordering::SeqCst);
        BASE_ORDINAL_CALLED.store(0, Ordering::SeqCst);
        STACKER_ORDINAL_CALLED.store(0, Ordering::SeqCst);

        let slot = reg.resolve_by_name("stacked.dll", "SharedSlot").as_ptr();
        unsafe { slot() };
        assert_eq!(
            STACKER_SHARED_SLOT_CALLED.load(Ordering::SeqCst),
            1,
            "the later provider owns the shared slot"
        );
        assert_eq!(
            BASE_SHARED_SLOT_CALLED.load(Ordering::SeqCst),
            0,
            "the earlier provider's copy of the shared slot lost"
        );

        let slot = reg.resolve_by_name("stacked.dll", "OnlyBase").as_ptr();
        unsafe { slot() };
        assert_eq!(
            ONLY_BASE_SLOT_CALLED.load(Ordering::SeqCst),
            1,
            "an export only the earlier provider supplies stays with it"
        );

        let slot = reg.resolve_by_ordinal("stacked.dll", 71).as_ptr();
        unsafe { slot() };
        assert_eq!(
            STACKER_ORDINAL_CALLED.load(Ordering::SeqCst),
            1,
            "the later provider owns the shared ordinal slot"
        );
        assert_eq!(
            BASE_ORDINAL_CALLED.load(Ordering::SeqCst),
            0,
            "the earlier provider's copy of the shared ordinal lost"
        );

        assert!(
            matches!(
                reg.resolve_by_name("stacked.dll", "Marked"),
                LookupResult::Stub(_)
            ),
            "a slot the later provider stubs follows its stub mark"
        );
    }

    // The override-table precedence issue #58 pins at the registry seam: one
    // `role: Override` entry beats the DLL's own export, however that export
    // was supplied, and the DLL's remaining exports stay with their
    // suppliers.
    static OVERRIDE_NAMED_CALLED: AtomicUsize = AtomicUsize::new(0);
    static BASE_NAMED_CALLED: AtomicUsize = AtomicUsize::new(0);
    static UNTOUCHED_CALLED: AtomicUsize = AtomicUsize::new(0);
    static OVERRIDE_ORD79_CALLED: AtomicUsize = AtomicUsize::new(0);
    static BASE_ORD79_CALLED: AtomicUsize = AtomicUsize::new(0);
    static STACKED_CALLED: AtomicUsize = AtomicUsize::new(0);
    static SPIED_CALLED: AtomicUsize = AtomicUsize::new(0);
    static BASE_SPIED_CALLED: AtomicUsize = AtomicUsize::new(0);
    static OVERRIDE_STUB_CALLED: AtomicUsize = AtomicUsize::new(0);

    macro_rules! counting_slot {
        ($name:ident, $counter:ident) => {
            #[cfg(target_arch = "x86_64")]
            unsafe extern "win64" fn $name() {
                $counter.fetch_add(1, Ordering::SeqCst);
            }

            #[cfg(not(target_arch = "x86_64"))]
            unsafe extern "C" fn $name() {
                $counter.fetch_add(1, Ordering::SeqCst);
            }
        };
    }

    counting_slot!(override_named_slot, OVERRIDE_NAMED_CALLED);
    counting_slot!(base_named_slot, BASE_NAMED_CALLED);
    counting_slot!(untouched_slot, UNTOUCHED_CALLED);
    counting_slot!(override_ord79_slot, OVERRIDE_ORD79_CALLED);
    counting_slot!(base_ord79_slot, BASE_ORD79_CALLED);
    counting_slot!(stacked_slot, STACKED_CALLED);
    counting_slot!(spied_slot, SPIED_CALLED);
    counting_slot!(base_spied_slot, BASE_SPIED_CALLED);
    counting_slot!(override_stub_slot, OVERRIDE_STUB_CALLED);

    struct OverrideBasePlugin;

    impl DllPlugin for OverrideBasePlugin {
        fn dll_names(&self) -> &[&str] {
            &["overlapped.dll"]
        }

        fn exports(&self) -> Vec<Export> {
            vec![
                Export::Func("Overridden", base_named_slot),
                Export::Func("Untouched", untouched_slot),
                Export::Func("Spied", base_spied_slot),
                Export::Ordinal(79, base_ord79_slot),
            ]
        }
    }

    #[test]
    fn a_v2_override_entry_takes_the_slot_ahead_of_the_dlls_own_exports() {
        let mut reg = DllRegistry::new_lazy();
        reg.register_plugin_factory(|| Box::new(OverrideBasePlugin));
        // Resolve once up front, the way the built-ins land their module
        // before a config-file provider's library is ever opened: the test
        // then shows an override arriving after the DLL resolved its own
        // exports still takes the slot (issue #58).
        let warm = reg.resolve_by_name("overlapped.dll", "Untouched").as_ptr();
        unsafe { warm() };

        let provider = ResolvedDynamicProvider {
            provider_name: "override-fixture".to_owned(),
            dll_names: vec!["overlapped.dll".to_owned()],
            exports: vec![
                ResolvedDynamicExport {
                    dll_name: "overlapped.dll".to_owned(),
                    export_name: Some("Overridden".to_owned()),
                    ordinal: 0,
                    kind: DynamicProviderExportKind::NamedFunction,
                    status: DynamicProviderExportStatus::Implemented,
                    target: override_named_slot as *const (),
                    role: DynamicProviderExportRole::Override,
                    original_slot: std::ptr::null_mut(),
                },
                ResolvedDynamicExport {
                    dll_name: "overlapped.dll".to_owned(),
                    export_name: None,
                    ordinal: 79,
                    kind: DynamicProviderExportKind::OrdinalFunction,
                    status: DynamicProviderExportStatus::Implemented,
                    target: override_ord79_slot as *const (),
                    role: DynamicProviderExportRole::Override,
                    original_slot: std::ptr::null_mut(),
                },
                ResolvedDynamicExport {
                    dll_name: "overlapped.dll".to_owned(),
                    export_name: Some("StubbedOver".to_owned()),
                    ordinal: 0,
                    kind: DynamicProviderExportKind::NamedFunction,
                    status: DynamicProviderExportStatus::Stub,
                    target: override_stub_slot as *const (),
                    role: DynamicProviderExportRole::Override,
                    original_slot: std::ptr::null_mut(),
                },
                // A provider entry with no role spelled in a v1 descriptor
                // resolves as `Provider`: the module table, overlaid last,
                // still stacks like issue #57 left it.
                ResolvedDynamicExport {
                    dll_name: "overlapped.dll".to_owned(),
                    export_name: Some("Stacked".to_owned()),
                    ordinal: 0,
                    kind: DynamicProviderExportKind::NamedFunction,
                    status: DynamicProviderExportStatus::Implemented,
                    target: stacked_slot as *const (),
                    role: DynamicProviderExportRole::Provider,
                    original_slot: std::ptr::null_mut(),
                },
                // The call-through entry is validated at load and left
                // unwritten until issue #60 wires the spy.
                ResolvedDynamicExport {
                    dll_name: "overlapped.dll".to_owned(),
                    export_name: Some("Spied".to_owned()),
                    ordinal: 0,
                    kind: DynamicProviderExportKind::NamedFunction,
                    status: DynamicProviderExportStatus::Implemented,
                    target: spied_slot as *const (),
                    role: DynamicProviderExportRole::CallThrough,
                    original_slot: std::ptr::null_mut(),
                },
            ],
        };
        reg.insert_dynamic_provider(&provider);

        OVERRIDE_NAMED_CALLED.store(0, Ordering::SeqCst);
        BASE_NAMED_CALLED.store(0, Ordering::SeqCst);
        UNTOUCHED_CALLED.store(0, Ordering::SeqCst);
        OVERRIDE_ORD79_CALLED.store(0, Ordering::SeqCst);
        BASE_ORD79_CALLED.store(0, Ordering::SeqCst);
        STACKED_CALLED.store(0, Ordering::SeqCst);
        SPIED_CALLED.store(0, Ordering::SeqCst);
        BASE_SPIED_CALLED.store(0, Ordering::SeqCst);

        let slot = reg.resolve_by_name("overlapped.dll", "Overridden").as_ptr();
        unsafe { slot() };
        assert_eq!(
            OVERRIDE_NAMED_CALLED.load(Ordering::SeqCst),
            1,
            "the override entry owns the slot ahead of the DLL's own export"
        );
        assert_eq!(
            BASE_NAMED_CALLED.load(Ordering::SeqCst),
            0,
            "the DLL's own copy of the overridden slot lost"
        );

        assert!(
            matches!(
                reg.resolve_by_name("overlapped.dll", "StubbedOver"),
                LookupResult::Stub(_)
            ),
            "the override entry's own status mark rides the slot"
        );
        assert_eq!(
            OVERRIDE_STUB_CALLED.load(Ordering::SeqCst),
            0,
            "resolving the stub slot hands back its address without calling it"
        );

        let slot = reg.resolve_by_ordinal("overlapped.dll", 79).as_ptr();
        unsafe { slot() };
        assert_eq!(
            OVERRIDE_ORD79_CALLED.load(Ordering::SeqCst),
            1,
            "the override entry owns the ordinal slot too"
        );
        assert_eq!(
            BASE_ORD79_CALLED.load(Ordering::SeqCst),
            0,
            "the DLL's own copy of the overridden ordinal lost"
        );

        let slot = reg.resolve_by_name("overlapped.dll", "Untouched").as_ptr();
        unsafe { slot() };
        assert_eq!(
            UNTOUCHED_CALLED.load(Ordering::SeqCst),
            1,
            "a DLL's remaining exports keep coming from their supplier"
        );

        // A `Provider`-role entry from the same v2 provider still stacks into
        // the DLL's module table ahead of the built-ins, and the
        // `CallThrough` entry now answers its slot through the spy lane
        // (issue #60): the entry's target owns the slot, and the host
        // skipped its write because this entry carries no original-function
        // slot.
        let slot = reg.resolve_by_name("overlapped.dll", "Stacked").as_ptr();
        unsafe { slot() };
        assert_eq!(STACKED_CALLED.load(Ordering::SeqCst), 1);
        let slot = reg.resolve_by_name("overlapped.dll", "Spied").as_ptr();
        unsafe { slot() };
        assert_eq!(
            SPIED_CALLED.load(Ordering::SeqCst),
            1,
            "the call-through entry owns its slot once the spy lane lands"
        );
        assert_eq!(
            BASE_SPIED_CALLED.load(Ordering::SeqCst),
            0,
            "the DLL's own copy of the spied export stays behind the spy"
        );
    }

    // The ordinal lane issue #59 pins at the registry seam: an export's
    // name-and-number pair answers as one override, one override entry per
    // lane. The named entry never answers the number lane, and the
    // ordinal-keyed entry never names the export.
    static OVR_PAIR_CALLED: AtomicUsize = AtomicUsize::new(0);
    static BASE_PAIR_CALLED: AtomicUsize = AtomicUsize::new(0);
    static OVR_NAMED_ONLY_CALLED: AtomicUsize = AtomicUsize::new(0);
    static BASE_NAMED_ONLY_CALLED: AtomicUsize = AtomicUsize::new(0);
    static OVR_ORDINAL_ONLY_CALLED: AtomicUsize = AtomicUsize::new(0);
    static BASE_ORD_ONLY_CALLED: AtomicUsize = AtomicUsize::new(0);

    counting_slot!(ovr_pair_slot, OVR_PAIR_CALLED);
    counting_slot!(base_pair_slot, BASE_PAIR_CALLED);
    counting_slot!(ovr_named_only_slot, OVR_NAMED_ONLY_CALLED);
    counting_slot!(base_named_only_slot, BASE_NAMED_ONLY_CALLED);
    counting_slot!(ovr_ordinal_only_slot, OVR_ORDINAL_ONLY_CALLED);
    counting_slot!(base_ord_only_slot, BASE_ORD_ONLY_CALLED);

    struct OrdinalPairBasePlugin;

    impl DllPlugin for OrdinalPairBasePlugin {
        fn dll_names(&self) -> &[&str] {
            &["ordkey.dll"]
        }

        fn exports(&self) -> Vec<Export> {
            vec![
                Export::Func("Paired", base_pair_slot),
                Export::Ordinal(61, base_pair_slot),
                Export::Func("NamedOnly", base_named_only_slot),
                Export::Ordinal(62, base_named_only_slot),
                Export::Func("OrdinalOnly", base_ord_only_slot),
                Export::Ordinal(63, base_ord_only_slot),
            ]
        }
    }

    #[test]
    fn an_ordinal_keyed_override_entry_answers_the_number_lane_of_its_export() {
        let mut reg = DllRegistry::new_lazy();
        reg.register_plugin_factory(|| Box::new(OrdinalPairBasePlugin));
        // Resolve once before the provider arrives, so the DLL already knows
        // its own exports when the override tables join them.
        let warm = reg.resolve_by_name("ordkey.dll", "Paired").as_ptr();
        unsafe { warm() };

        let provider = ResolvedDynamicProvider {
            provider_name: "ordinal-override-fixture".to_owned(),
            dll_names: vec!["ordkey.dll".to_owned()],
            exports: vec![
                // The pair: one entry spells the export's name, one its
                // ordinal number beside the name the built-in declares, and
                // both entries ride the same override function.
                ResolvedDynamicExport {
                    dll_name: "ordkey.dll".to_owned(),
                    export_name: Some("Paired".to_owned()),
                    ordinal: 0,
                    kind: DynamicProviderExportKind::NamedFunction,
                    status: DynamicProviderExportStatus::Implemented,
                    target: ovr_pair_slot as *const (),
                    role: DynamicProviderExportRole::Override,
                    original_slot: std::ptr::null_mut(),
                },
                ResolvedDynamicExport {
                    dll_name: "ordkey.dll".to_owned(),
                    export_name: None,
                    ordinal: 61,
                    kind: DynamicProviderExportKind::OrdinalFunction,
                    status: DynamicProviderExportStatus::Implemented,
                    target: ovr_pair_slot as *const (),
                    role: DynamicProviderExportRole::Override,
                    original_slot: std::ptr::null_mut(),
                },
                // One entry per lone lane: each entry overrides only the
                // lane it's keyed on.
                ResolvedDynamicExport {
                    dll_name: "ordkey.dll".to_owned(),
                    export_name: Some("NamedOnly".to_owned()),
                    ordinal: 0,
                    kind: DynamicProviderExportKind::NamedFunction,
                    status: DynamicProviderExportStatus::Implemented,
                    target: ovr_named_only_slot as *const (),
                    role: DynamicProviderExportRole::Override,
                    original_slot: std::ptr::null_mut(),
                },
                ResolvedDynamicExport {
                    dll_name: "ordkey.dll".to_owned(),
                    export_name: None,
                    ordinal: 63,
                    kind: DynamicProviderExportKind::OrdinalFunction,
                    status: DynamicProviderExportStatus::Implemented,
                    target: ovr_ordinal_only_slot as *const (),
                    role: DynamicProviderExportRole::Override,
                    original_slot: std::ptr::null_mut(),
                },
            ],
        };
        reg.insert_dynamic_provider(&provider);

        OVR_PAIR_CALLED.store(0, Ordering::SeqCst);
        BASE_PAIR_CALLED.store(0, Ordering::SeqCst);
        OVR_NAMED_ONLY_CALLED.store(0, Ordering::SeqCst);
        BASE_NAMED_ONLY_CALLED.store(0, Ordering::SeqCst);
        OVR_ORDINAL_ONLY_CALLED.store(0, Ordering::SeqCst);
        BASE_ORD_ONLY_CALLED.store(0, Ordering::SeqCst);

        // The pair answers in both lanes: however the guest binds the
        // export, it lands on the one override both entries share.
        let slot = reg.resolve_by_name("ordkey.dll", "Paired").as_ptr();
        unsafe { slot() };
        assert_eq!(
            OVR_PAIR_CALLED.load(Ordering::SeqCst),
            1,
            "the named entry answers the name lane"
        );
        let slot = reg.resolve_by_ordinal("ordkey.dll", 61).as_ptr();
        unsafe { slot() };
        assert_eq!(
            OVR_PAIR_CALLED.load(Ordering::SeqCst),
            2,
            "the ordinal-keyed entry answers the number lane of the same export"
        );
        assert_eq!(
            BASE_PAIR_CALLED.load(Ordering::SeqCst),
            0,
            "the DLL's own pair lost both lanes"
        );

        // A lone entry answers only the lane it's keyed on: the export's
        // other spelling stays with the DLL's own supplier.
        let slot = reg.resolve_by_name("ordkey.dll", "NamedOnly").as_ptr();
        unsafe { slot() };
        assert_eq!(
            OVR_NAMED_ONLY_CALLED.load(Ordering::SeqCst),
            1,
            "the named override entry answers the name lane"
        );
        let slot = reg.resolve_by_ordinal("ordkey.dll", 62).as_ptr();
        unsafe { slot() };
        assert_eq!(
            BASE_NAMED_ONLY_CALLED.load(Ordering::SeqCst),
            1,
            "a named override entry never answers the number lane"
        );

        let slot = reg.resolve_by_ordinal("ordkey.dll", 63).as_ptr();
        unsafe { slot() };
        assert_eq!(
            OVR_ORDINAL_ONLY_CALLED.load(Ordering::SeqCst),
            1,
            "the ordinal-keyed entry answers its number lane ahead of the DLL"
        );
        let slot = reg.resolve_by_name("ordkey.dll", "OrdinalOnly").as_ptr();
        unsafe { slot() };
        assert_eq!(
            BASE_ORD_ONLY_CALLED.load(Ordering::SeqCst),
            1,
            "an ordinal-keyed entry never names the export"
        );
    }

    // The issue #60 lane at the registry seam: a `CallThrough` entry
    // answers its export ahead of the DLL's own supplier, and the
    // original-function slot the entry carries holds the winner that
    // resolved first at resolve time, built-in or provider.

    /// Written sentinel: an original-function slot no resolve touched. The
    /// host writes null where nothing had resolved, so a slot still holding
    /// the sentinel says the entry was skipped, not filled with null.
    const SPY_SLOT_UNTOUCHED: usize = 0xffff_dead;

    static SPY_BASE_NAMED_CALLED: AtomicUsize = AtomicUsize::new(0);
    static SPY_BASE_ORD79_CALLED: AtomicUsize = AtomicUsize::new(0);
    static SPY_BASE_UNTOUCHED_CALLED: AtomicUsize = AtomicUsize::new(0);
    static SPY_NAMED_CALLED: AtomicUsize = AtomicUsize::new(0);
    static SPY_ORD79_CALLED: AtomicUsize = AtomicUsize::new(0);
    static SPY_SECOND_NAMED_CALLED: AtomicUsize = AtomicUsize::new(0);
    static PROVIDER_NAMED_CALLED: AtomicUsize = AtomicUsize::new(0);

    static SPY_NAMED_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
    static SPY_ORD79_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
    static SPY_MISSING_ORIGINAL: AtomicUsize = AtomicUsize::new(SPY_SLOT_UNTOUCHED);
    static SPY_SECOND_NAMED_ORIGINAL: AtomicUsize = AtomicUsize::new(0);

    counting_slot!(spy_base_named_slot, SPY_BASE_NAMED_CALLED);
    counting_slot!(spy_base_ord79_slot, SPY_BASE_ORD79_CALLED);
    counting_slot!(spy_base_untouched_slot, SPY_BASE_UNTOUCHED_CALLED);
    counting_slot!(spy_named_slot, SPY_NAMED_CALLED);
    counting_slot!(spy_ord79_slot, SPY_ORD79_CALLED);
    counting_slot!(spy_second_named_slot, SPY_SECOND_NAMED_CALLED);
    counting_slot!(provider_named_slot, PROVIDER_NAMED_CALLED);

    struct SpyBasePlugin;

    impl DllPlugin for SpyBasePlugin {
        fn dll_names(&self) -> &[&str] {
            &["spied.dll"]
        }

        fn exports(&self) -> Vec<Export> {
            vec![
                Export::Func("Named", spy_base_named_slot),
                Export::Func("Untouched", spy_base_untouched_slot),
                Export::Ordinal(79, spy_base_ord79_slot),
            ]
        }
    }

    // Statics for the two lanes below, one pair of suppliers per lane so
    // concurrent tests sharing this file's process never trip over each
    // other's counters.

    static OVER_BASE_NAMED_CALLED: AtomicUsize = AtomicUsize::new(0);
    static OVERIDDEN_NAMED_CALLED: AtomicUsize = AtomicUsize::new(0);
    static SPY_ON_OVER_CALLED: AtomicUsize = AtomicUsize::new(0);
    static SPY_ON_OVER_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
    static PAIR_BASE_NAMED_CALLED: AtomicUsize = AtomicUsize::new(0);
    static PAIR_PROVIDER_CALLED: AtomicUsize = AtomicUsize::new(0);
    static PAIR_SPY_CALLED: AtomicUsize = AtomicUsize::new(0);
    static PAIR_ORIGINAL: AtomicUsize = AtomicUsize::new(0);

    counting_slot!(over_base_named_slot, OVER_BASE_NAMED_CALLED);
    counting_slot!(over_hidden_named_slot, OVERIDDEN_NAMED_CALLED);
    counting_slot!(spy_on_over_slot, SPY_ON_OVER_CALLED);
    counting_slot!(pair_base_named_slot, PAIR_BASE_NAMED_CALLED);
    counting_slot!(pair_provider_slot, PAIR_PROVIDER_CALLED);
    counting_slot!(pair_spy_slot, PAIR_SPY_CALLED);

    struct OverBasePlugin;

    impl DllPlugin for OverBasePlugin {
        fn dll_names(&self) -> &[&str] {
            &["overspy.dll"]
        }

        fn exports(&self) -> Vec<Export> {
            vec![Export::Func("Named", over_base_named_slot)]
        }
    }

    struct PairBasePlugin;

    impl DllPlugin for PairBasePlugin {
        fn dll_names(&self) -> &[&str] {
            &["selfspied.dll"]
        }

        fn exports(&self) -> Vec<Export> {
            vec![Export::Func("Named", pair_base_named_slot)]
        }
    }

    #[test]
    fn a_call_through_entry_answers_its_slot_and_fills_the_original_it_carries() {
        let mut reg = DllRegistry::new_lazy();
        reg.register_plugin_factory(|| Box::new(SpyBasePlugin));
        // Resolve once before the provider arrives, the way a config-file
        // provider's library opens after the DLL already resolved its own
        // exports (issue #58's warm-up, kept).
        let warm = reg.resolve_by_name("spied.dll", "Named").as_ptr();
        unsafe { warm() };

        let provider = ResolvedDynamicProvider {
            provider_name: "spy-fixture".to_owned(),
            dll_names: vec!["spied.dll".to_owned()],
            exports: vec![
                ResolvedDynamicExport {
                    dll_name: "spied.dll".to_owned(),
                    export_name: Some("Named".to_owned()),
                    ordinal: 0,
                    kind: DynamicProviderExportKind::NamedFunction,
                    status: DynamicProviderExportStatus::Implemented,
                    target: spy_named_slot as *const (),
                    role: DynamicProviderExportRole::CallThrough,
                    original_slot: &SPY_NAMED_ORIGINAL as *const _ as *mut *const (),
                },
                // The number lane: the ordinal-keyed entry wraps the export
                // the built-in pair declares beside the name.
                ResolvedDynamicExport {
                    dll_name: "spied.dll".to_owned(),
                    export_name: None,
                    ordinal: 79,
                    kind: DynamicProviderExportKind::OrdinalFunction,
                    status: DynamicProviderExportStatus::Implemented,
                    target: spy_ord79_slot as *const (),
                    role: DynamicProviderExportRole::CallThrough,
                    original_slot: &SPY_ORD79_ORIGINAL as *const _ as *mut *const (),
                },
                // A stub-marked spy on an export no supplier has answered
                // yet: the spy still owns the slot, and its status mark
                // rides. Nothing resolved first, so its slot reads null.
                ResolvedDynamicExport {
                    dll_name: "spied.dll".to_owned(),
                    export_name: Some("NeverSupplied".to_owned()),
                    ordinal: 0,
                    kind: DynamicProviderExportKind::NamedFunction,
                    status: DynamicProviderExportStatus::Stub,
                    target: spy_named_slot as *const (),
                    role: DynamicProviderExportRole::CallThrough,
                    original_slot: &SPY_MISSING_ORIGINAL as *const _ as *mut *const (),
                },
            ],
        };
        reg.insert_dynamic_provider(&provider);

        // The slots the entries carry hold the DLL's own exports: the
        // winner the registry resolved first, built-in at this resolve
        // time (issue #60).
        assert_eq!(
            SPY_NAMED_ORIGINAL.load(Ordering::SeqCst),
            spy_base_named_slot as *const () as usize,
            "the original slot holds the built-in export the spy wraps",
        );
        assert_eq!(
            SPY_ORD79_ORIGINAL.load(Ordering::SeqCst),
            spy_base_ord79_slot as *const () as usize,
            "the ordinal lane's original slot holds the built-in's pair too",
        );
        assert_eq!(
            SPY_MISSING_ORIGINAL.load(Ordering::SeqCst),
            0,
            "an export nothing resolved yet leaves the original slot written null",
        );

        // The spy owns its slot now: resolving calls it, and the DLL's own
        // copy stays behind the spy for the spy to tail-call.
        SPY_NAMED_CALLED.store(0, Ordering::SeqCst);
        SPY_BASE_NAMED_CALLED.store(0, Ordering::SeqCst);
        let slot = reg.resolve_by_name("spied.dll", "Named").as_ptr();
        unsafe { slot() };
        assert_eq!(
            SPY_NAMED_CALLED.load(Ordering::SeqCst),
            1,
            "the call-through entry owns the named slot ahead of the DLL's own export",
        );
        assert_eq!(
            SPY_BASE_NAMED_CALLED.load(Ordering::SeqCst),
            0,
            "the wrapped export waits behind the spy, not gone",
        );

        let slot = reg.resolve_by_ordinal("spied.dll", 79).as_ptr();
        unsafe { slot() };
        assert_eq!(
            SPY_ORD79_CALLED.load(Ordering::SeqCst),
            1,
            "the call-through entry owns the ordinal slot too",
        );
        assert_eq!(
            SPY_BASE_ORD79_CALLED.load(Ordering::SeqCst),
            0,
            "the wrapped ordinal waits behind the spy",
        );

        // The DLL's remaining exports keep coming from their supplier, and
        // the spy's own status mark rides its slot.
        let slot = reg.resolve_by_name("spied.dll", "Untouched").as_ptr();
        unsafe { slot() };
        assert_eq!(
            SPY_BASE_UNTOUCHED_CALLED.load(Ordering::SeqCst),
            1,
            "a DLL's remaining exports keep coming from their supplier",
        );
        assert!(
            matches!(
                reg.resolve_by_name("spied.dll", "NeverSupplied"),
                LookupResult::Stub(_)
            ),
            "the spy entry's own status mark rides the slot",
        );
    }

    #[test]
    fn the_original_slot_holds_the_provider_that_resolved_first_and_a_later_spy_wraps_the_first() {
        let reg = DllRegistry::new_lazy();

        // A config-file provider answers `Named` first, so the
        // first-resolved winner is that provider's export: the built-ins
        // stay behind the provider either way, and no built-in export
        // answers in this test's registry.
        let first_provider = ResolvedDynamicProvider {
            provider_name: "stacked-provider".to_owned(),
            dll_names: vec!["spied.dll".to_owned()],
            exports: vec![ResolvedDynamicExport {
                dll_name: "spied.dll".to_owned(),
                export_name: Some("Named".to_owned()),
                ordinal: 0,
                kind: DynamicProviderExportKind::NamedFunction,
                status: DynamicProviderExportStatus::Implemented,
                target: provider_named_slot as *const (),
                role: DynamicProviderExportRole::Provider,
                original_slot: std::ptr::null_mut(),
            }],
        };
        reg.insert_dynamic_provider(&first_provider);

        // Then a spy arrives: its original slot holds the provider that
        // resolved first, not the built-in behind it.
        let spy = ResolvedDynamicProvider {
            provider_name: "first-spy".to_owned(),
            dll_names: vec!["spied.dll".to_owned()],
            exports: vec![ResolvedDynamicExport {
                dll_name: "spied.dll".to_owned(),
                export_name: Some("Named".to_owned()),
                ordinal: 0,
                kind: DynamicProviderExportKind::NamedFunction,
                status: DynamicProviderExportStatus::Implemented,
                target: spy_named_slot as *const (),
                role: DynamicProviderExportRole::CallThrough,
                original_slot: &SPY_SECOND_NAMED_ORIGINAL as *const _ as *mut *const (),
            }],
        };
        reg.insert_dynamic_provider(&spy);
        assert_eq!(
            SPY_SECOND_NAMED_ORIGINAL.load(Ordering::SeqCst),
            provider_named_slot as *const () as usize,
            "the original slot holds the first-resolved winner, the provider's export",
        );

        // A later spy wraps the first spy: whatever the registry resolves
        // first is the winner, however it was supplied.
        let second_spy = ResolvedDynamicProvider {
            provider_name: "second-spy".to_owned(),
            dll_names: vec!["spied.dll".to_owned()],
            exports: vec![ResolvedDynamicExport {
                dll_name: "spied.dll".to_owned(),
                export_name: Some("Named".to_owned()),
                ordinal: 0,
                kind: DynamicProviderExportKind::NamedFunction,
                status: DynamicProviderExportStatus::Implemented,
                role: DynamicProviderExportRole::CallThrough,
                // Reusing the slot: a second write shows what it saw.
                original_slot: &SPY_SECOND_NAMED_ORIGINAL as *const _ as *mut *const (),
                target: spy_second_named_slot as *const (),
            }],
        };
        reg.insert_dynamic_provider(&second_spy);
        assert_eq!(
            SPY_SECOND_NAMED_ORIGINAL.load(Ordering::SeqCst),
            spy_named_slot as *const () as usize,
            "a later call-through entry wraps the spy that resolved first",
        );
    }

    #[test]
    fn the_original_slot_holds_the_override_tables_export_ahead_of_the_dlls_own() {
        let mut reg = DllRegistry::new_lazy();
        reg.register_plugin_factory(|| Box::new(OverBasePlugin));
        let warm = reg.resolve_by_name("overspy.dll", "Named").as_ptr();
        unsafe { warm() };

        // An override entry answers `Named` ahead of every supplier, and a
        // later call-through entry's original slot holds that override:
        // the first-resolved lookup consults the override table first.
        let override_provider = ResolvedDynamicProvider {
            provider_name: "overriding-provider".to_owned(),
            dll_names: vec!["overspy.dll".to_owned()],
            exports: vec![ResolvedDynamicExport {
                dll_name: "overspy.dll".to_owned(),
                export_name: Some("Named".to_owned()),
                ordinal: 0,
                kind: DynamicProviderExportKind::NamedFunction,
                status: DynamicProviderExportStatus::Implemented,
                target: over_hidden_named_slot as *const (),
                role: DynamicProviderExportRole::Override,
                original_slot: std::ptr::null_mut(),
            }],
        };
        reg.insert_dynamic_provider(&override_provider);

        let spy_provider = ResolvedDynamicProvider {
            provider_name: "spy-over-override".to_owned(),
            dll_names: vec!["overspy.dll".to_owned()],
            exports: vec![ResolvedDynamicExport {
                dll_name: "overspy.dll".to_owned(),
                export_name: Some("Named".to_owned()),
                ordinal: 0,
                kind: DynamicProviderExportKind::NamedFunction,
                status: DynamicProviderExportStatus::Implemented,
                target: spy_on_over_slot as *const (),
                role: DynamicProviderExportRole::CallThrough,
                original_slot: &SPY_ON_OVER_ORIGINAL as *const _ as *mut *const (),
            }],
        };
        reg.insert_dynamic_provider(&spy_provider);

        assert_eq!(
            SPY_ON_OVER_ORIGINAL.load(Ordering::SeqCst),
            over_hidden_named_slot as *const () as usize,
            "the original slot holds the override table's export, not the built-in behind it",
        );
    }

    #[test]
    fn one_v2_provider_supplying_an_export_hands_its_own_spy_the_implementation() {
        let mut reg = DllRegistry::new_lazy();
        reg.register_plugin_factory(|| Box::new(PairBasePlugin));
        let warm = reg.resolve_by_name("selfspied.dll", "Named").as_ptr();
        unsafe { warm() };

        // One descriptor supplies `Named` and spies on it. The host must
        // neither lose the provider's own entry from the DLL's table nor
        // leave the spy to tail-call the built-in behind it (issue #60).
        let pair = ResolvedDynamicProvider {
            provider_name: "self-contained-pair".to_owned(),
            dll_names: vec!["selfspied.dll".to_owned()],
            exports: vec![
                ResolvedDynamicExport {
                    dll_name: "selfspied.dll".to_owned(),
                    export_name: Some("Named".to_owned()),
                    ordinal: 0,
                    kind: DynamicProviderExportKind::NamedFunction,
                    status: DynamicProviderExportStatus::Implemented,
                    target: pair_provider_slot as *const (),
                    role: DynamicProviderExportRole::Provider,
                    original_slot: std::ptr::null_mut(),
                },
                ResolvedDynamicExport {
                    dll_name: "selfspied.dll".to_owned(),
                    export_name: Some("Named".to_owned()),
                    ordinal: 0,
                    kind: DynamicProviderExportKind::NamedFunction,
                    status: DynamicProviderExportStatus::Implemented,
                    target: pair_spy_slot as *const (),
                    role: DynamicProviderExportRole::CallThrough,
                    original_slot: &PAIR_ORIGINAL as *const _ as *mut *const (),
                },
            ],
        };
        reg.insert_dynamic_provider(&pair);

        assert_eq!(
            PAIR_ORIGINAL.load(Ordering::SeqCst),
            pair_provider_slot as *const () as usize,
            "the original slot hands the spy the same provider's export, not the built-in",
        );

        PAIR_SPY_CALLED.store(0, Ordering::SeqCst);
        PAIR_PROVIDER_CALLED.store(0, Ordering::SeqCst);
        PAIR_BASE_NAMED_CALLED.store(0, Ordering::SeqCst);
        let slot = reg.resolve_by_name("selfspied.dll", "Named").as_ptr();
        unsafe { slot() };
        assert_eq!(
            PAIR_SPY_CALLED.load(Ordering::SeqCst),
            1,
            "the call-through entry owns the slot its own provider supplied",
        );
        assert_eq!(
            PAIR_PROVIDER_CALLED.load(Ordering::SeqCst),
            0,
            "the spy answers the slot, tail-calling through its original cell",
        );
        assert_eq!(
            PAIR_BASE_NAMED_CALLED.load(Ordering::SeqCst),
            0,
            "the built-in export waits behind the pair",
        );
    }

    #[test]
    fn search_order_gates_the_config_provider_dlls_that_stack_ahead_of_the_builtins() {
        // The config file's `search_order` names the provider-backed DLLs
        // that bind from the config-file providers before the built-ins
        // supply them, aliased case-insensitively and without the `.dll`
        // suffix. A provider DLL the search order leaves unnamed registers
        // as an extension of the built-ins instead, so the built-ins keep
        // their slots.
        let dll_config = rine_types::config::DllConfig {
            search_order: vec!["Gated".to_owned(), "Kernel32".to_owned()],
            providers: vec![ProviderEntry {
                so: PathBuf::from("/unused/libgate_fixture.so"),
                dll_names: vec![
                    "gated.dll".to_owned(),
                    "ungated.dll".to_owned(),
                    // Spelled differently from the search order's entry:
                    // the gate compares the names as the registry spells
                    // DLL names, so this one is gated too (issue #57).
                    "kernel32".to_owned(),
                ],
            }],
            ..Default::default()
        };
        let mut reg = DllRegistry::new_lazy();

        reg.register_extending_config_providers(&dll_config);
        assert!(
            reg.has_dll("ungated.dll"),
            "a DLL the search order leaves unnamed registers beside the built-ins"
        );
        assert!(
            !reg.has_dll("gated.dll"),
            "a DLL the search order names stacks only after the built-ins"
        );
        assert!(
            !reg.has_dll("kernel32.dll"),
            "the search order gates a provider name spelled differently"
        );

        reg.register_stacking_config_providers(&dll_config);
        assert!(
            reg.has_dll("gated.dll"),
            "the search-ordered provider stacks after the built-ins register"
        );
        assert!(
            reg.has_dll("kernel32.dll"),
            "the aliased gate stacks the differently spelled provider name"
        );
    }

    #[test]
    fn a_forced_dll_answers_its_whole_lane_on_the_fallback_stub() {
        static FORCED_PLUGIN_EXPORT_CALLS: AtomicUsize = AtomicUsize::new(0);

        struct ForcedPlugin;

        impl DllPlugin for ForcedPlugin {
            fn dll_names(&self) -> &[&str] {
                &["forced.dll"]
            }

            fn exports(&self) -> Vec<Export> {
                FORCED_PLUGIN_EXPORT_CALLS.fetch_add(1, Ordering::SeqCst);

                #[cfg(target_arch = "x86_64")]
                unsafe extern "win64" fn forced_func() {}

                #[cfg(not(target_arch = "x86_64"))]
                unsafe extern "C" fn forced_func() {}

                vec![Export::Func("ForcedFunc", forced_func)]
            }
        }

        let _guard = TEST_MUTEX.lock().unwrap();
        // The config file's `dll.force_stub` list, spelled one way, forces
        // the DLL the registry spells another: every export of a forced
        // DLL resolves to the fallback stub, and the DLL never opens its
        // built-in plugin (issue #61).
        let dll_config = DllConfig {
            force_stub: vec!["FORCED".to_owned()],
            ..Default::default()
        };
        let mut reg = DllRegistry::new_lazy();
        reg.apply_force_stub(&dll_config);
        reg.register_plugin_factory(|| Box::new(ForcedPlugin));

        let fallback = unimplemented_fallback("ForcedFunc") as usize;
        let result = reg.resolve_by_name("Forced.dll", "ForcedFunc");
        match result {
            LookupResult::Stub(func) => assert_eq!(
                func as usize, fallback,
                "a name lookup on a forced DLL answers the registry's fallback stub"
            ),
            _ => panic!("a forced DLL never answers its own export"),
        }
        let result = reg.resolve_by_ordinal("forced", 42);
        match result {
            LookupResult::Stub(func) => assert_eq!(
                func as usize, fallback,
                "a number lookup joins the name lookup on the fallback stub"
            ),
            _ => panic!("a forced DLL never answers its own export"),
        }

        assert_eq!(
            FORCED_PLUGIN_EXPORT_CALLS.load(Ordering::SeqCst),
            0,
            "a forced DLL loads no built-in implementation for it"
        );
        assert!(!reg.has_dll("forced.dll"), "a forced DLL registers nothing");
        assert!(
            !reg.known_dlls().contains(&"forced.dll".to_owned()),
            "a forced DLL names nothing the registry knows"
        );
    }

    #[test]
    fn a_forced_dll_takes_no_config_provider_for_its_slots() {
        let _guard = TEST_MUTEX.lock().unwrap();
        // A `[[dll.providers]]` entry supplying a forced DLL registers
        // nothing for it: the provider library never opens, and the
        // DLL's exports keep answering the fallback stub (issue #61).
        let dll_config = DllConfig {
            search_order: vec!["Forced.dll".to_owned()],
            providers: vec![ProviderEntry {
                so: PathBuf::from("/unused/libforced_fixture.so"),
                dll_names: vec!["forced".to_owned()],
            }],
            force_stub: vec!["forced.dll".to_owned()],
        };
        let mut reg = DllRegistry::new_lazy();
        reg.apply_force_stub(&dll_config);
        reg.register_extending_config_providers(&dll_config);
        reg.register_stacking_config_providers(&dll_config);

        assert!(
            !reg.has_dll("forced.dll"),
            "a forced DLL registers no config provider"
        );
        let result = reg.resolve_by_name("forced.dll", "Anything");
        assert!(
            matches!(result, LookupResult::Stub(func) if func as usize == unimplemented_fallback("Anything") as usize),
            "the forced DLL still answers on the fallback stub"
        );
    }

    #[test]
    fn a_provider_self_naming_a_forced_dll_installs_no_slots_for_it() {
        let _guard = TEST_MUTEX.lock().unwrap();
        // A provider `.so` opened for one DLL self-names every DLL it
        // supplies, and a forced DLL's spelling never lands in a table:
        // neither a plain provider entry nor an override entry supplies a
        // forced DLL, even when no registration named the provider for it
        // under that name (issue #61).
        unsafe extern "C" fn self_named_slot() {}
        let provider = ResolvedDynamicProvider {
            provider_name: "self-naming-provider".to_owned(),
            dll_names: vec!["forced.dll".to_owned(), "unforced.dll".to_owned()],
            exports: vec![
                ResolvedDynamicExport {
                    dll_name: "forced.dll".to_owned(),
                    export_name: Some("ForcedFunc".to_owned()),
                    ordinal: 0,
                    kind: DynamicProviderExportKind::NamedFunction,
                    status: DynamicProviderExportStatus::Implemented,
                    target: self_named_slot as *const (),
                    role: DynamicProviderExportRole::Provider,
                    original_slot: std::ptr::null_mut(),
                },
                ResolvedDynamicExport {
                    dll_name: "forced.dll".to_owned(),
                    export_name: Some("ForcedFunc".to_owned()),
                    ordinal: 0,
                    kind: DynamicProviderExportKind::NamedFunction,
                    status: DynamicProviderExportStatus::Implemented,
                    target: self_named_slot as *const (),
                    role: DynamicProviderExportRole::Override,
                    original_slot: std::ptr::null_mut(),
                },
            ],
        };
        let mut reg = DllRegistry::new_lazy();
        reg.apply_force_stub(&DllConfig {
            force_stub: vec!["FORCED".to_owned()],
            ..Default::default()
        });
        reg.insert_dynamic_provider(&provider);

        assert!(
            !reg.has_dll("forced.dll"),
            "a self-naming provider installs no module for a forced DLL"
        );
        assert!(
            !reg.known_dlls().contains(&"forced.dll".to_owned()),
            "a forced DLL names nothing the registry knows through the provider"
        );
        let result = reg.resolve_by_name("forced.dll", "ForcedFunc");
        assert!(
            matches!(result, LookupResult::Stub(func) if func as usize == unimplemented_fallback("ForcedFunc") as usize),
            "the provider keeps the forced DLL off its own slots"
        );
        assert!(
            reg.has_dll("unforced.dll"),
            "the same provider still supplies the DLLs it may name"
        );
    }

    #[test]
    #[cfg(not(target_arch = "x86_64"))]
    fn published_x86_exports_answer_their_arity_to_the_fallback_stub() {
        // Issue #98: an x86 guest calls the Win32 API `stdcall`, its callee
        // popping its parameter words, so the fallback thunk for a plugin
        // crate's export names lands on the arity that signature spells.
        assert_eq!(stub_shape_arity("GetStockObject"), Some(1));
        assert_eq!(stub_shape_arity("CreateCompatibleDC"), Some(1));
        assert_eq!(stub_shape_arity("DeleteDC"), Some(1));
        // Ordinal lookups and names no plugin crate publishes keep the
        // shape-free thunk.
        assert_eq!(stub_shape_arity("#42"), None);
        assert_eq!(stub_shape_arity("ForcedFunc"), None);
    }
}
