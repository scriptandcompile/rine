use std::path::Path;
use std::process::{Command, ExitCode};
#[cfg(feature = "dev")]
use std::{
    collections::HashMap,
    io::Write,
    sync::{LazyLock, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use clap::CommandFactory;

use crate::commands::{show_config, show_config_dashboard};

#[cfg(feature = "dev")]
use rine_dev_bridge::{
    DevBridge, DevBridgeObserver, DevEventSink, imports_resolved_event, pe_loaded_event,
};
use rine_dlls::DllRegistry;
use rine_types::config::{AppConfig, ConfigError};
use rine_types::run_record;
#[cfg(feature = "dev")]
use serde::Serialize;
use tracing::info;

use rine_runtime_core::loader::{entry, memory::LoadedImage, resolver};
use rine_runtime_core::loader::{entry::EntryError, memory::LoaderError, resolver::ResolverError};
use rine_runtime_core::pe::parser::{ParsedPe, PeError};

use crate::cli::Cli;
use crate::commands::window_host::{WINDOW_HOST_SOCKET_ENV, WindowHostSession};
use crate::config::manager::ConfigManager;
use crate::pe::probe::{PeArchitecture, ProbeError, detect_architecture};
use crate::subsys;

fn emit_registry_metrics(registry: &DllRegistry) {
    let metrics = registry.metrics();
    rine_types::dev_notify!(on_dll_registry_metrics(
        rine_types::dev_hooks::DllRegistryMetricsTelemetry {
            registered_dlls: metrics.registered_dlls,
            loaded_dlls: metrics.loaded_dlls,
            name_lookups: metrics.name_lookups,
            ordinal_lookups: metrics.ordinal_lookups,
            lazy_loads: metrics.lazy_loads,
            cache_hits: metrics.cache_hits,
        }
    ));
}

const DYNAMIC_PROVIDER_DIR_ENV: &str = "RINE_PLUGIN_DIR";
const MSVCRT_PROVIDER_DLL_NAMES: &[&str] = &[
    "msvcrt.dll",
    "api-ms-win-crt-runtime-l1-1-0.dll",
    "api-ms-win-crt-stdio-l1-1-0.dll",
    "api-ms-win-crt-math-l1-1-0.dll",
    "api-ms-win-crt-locale-l1-1-0.dll",
    "api-ms-win-crt-heap-l1-1-0.dll",
    "api-ms-win-crt-string-l1-1-0.dll",
    "api-ms-win-crt-convert-l1-1-0.dll",
    "api-ms-win-crt-environment-l1-1-0.dll",
    "api-ms-win-crt-time-l1-1-0.dll",
    "api-ms-win-crt-filesystem-l1-1-0.dll",
    "api-ms-win-crt-utility-l1-1-0.dll",
    "vcruntime140.dll",
];

struct DynamicProviderSpec {
    library_name: &'static str,
    dll_names: &'static [&'static str],
}

const DYNAMIC_PROVIDER_SPECS: &[DynamicProviderSpec] = &[
    DynamicProviderSpec {
        library_name: "librine64_kernel32.so",
        dll_names: &["kernel32.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine64_msvcrt.so",
        dll_names: MSVCRT_PROVIDER_DLL_NAMES,
    },
    DynamicProviderSpec {
        library_name: "librine64_ntdll.so",
        dll_names: &["ntdll.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine64_advapi32.so",
        dll_names: &["advapi32.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine64_gdi32.so",
        dll_names: &["gdi32.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine64_comdlg32.so",
        dll_names: &["comdlg32.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine64_shell32.so",
        dll_names: &["shell32.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine64_user32.so",
        dll_names: &["user32.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine64_ws2_32.so",
        dll_names: &["ws2_32.dll"],
    },
];

fn set_var_if_absent(key: &str, value: &str) {
    if std::env::var_os(key).is_none() {
        // SAFETY: invoked before PE entry while runtime is still single-threaded.
        unsafe { std::env::set_var(key, value) };
    }
}

fn current_thread_id() -> u32 {
    // Linux thread ID is the closest runtime identifier to Win32 thread ID.
    unsafe { libc::syscall(libc::SYS_gettid) as u32 }
}

fn resolve_dynamic_provider_path(library_name: &str) -> Result<std::path::PathBuf, RunError> {
    let exe = std::env::current_exe().map_err(RunError::CurrentExe)?;
    let runtime_dir = exe.parent().unwrap_or_else(|| Path::new("."));

    let mut candidates: Vec<(std::path::PathBuf, &'static str)> = Vec::new();

    if let Some(dir) = std::env::var_os(DYNAMIC_PROVIDER_DIR_ENV) {
        candidates.push((
            std::path::PathBuf::from(dir).join(library_name),
            DYNAMIC_PROVIDER_DIR_ENV,
        ));
    }

    candidates.push((runtime_dir.join(library_name), "runtime directory"));
    candidates.push((
        runtime_dir
            .join("..")
            .join("platform")
            .join("x64")
            .join(library_name),
        "runtime platform directory",
    ));

    let mut missing_path = std::path::PathBuf::from(library_name);
    let mut missing_lookup = "runtime directory";
    for (path, lookup) in candidates {
        if path.is_file() {
            return Ok(path);
        }
        missing_path = path;
        missing_lookup = lookup;
    }

    Err(RunError::DynamicProviderNotFound {
        path: missing_path,
        lookup: missing_lookup,
    })
}

fn register_required_dynamic_providers(
    registry: &mut DllRegistry,
    parsed: &ParsedPe,
) -> Result<(), RunError> {
    for spec in DYNAMIC_PROVIDER_SPECS {
        let provider_required = parsed.pe.import_data.as_ref().is_some_and(|imports| {
            imports.import_data.iter().any(|entry| {
                spec.dll_names
                    .iter()
                    .any(|dll_name| entry.name.eq_ignore_ascii_case(dll_name))
            })
        });

        if provider_required {
            let provider_path = resolve_dynamic_provider_path(spec.library_name)?;
            registry.register_dynamic_provider_library(spec.dll_names, &provider_path);
        }
    }

    Ok(())
}

/// Conditionally emits a dev event. Compiles to nothing without the `dev` feature.
macro_rules! dev_emit {
    ($bridge:expr, $event:expr) => {
        #[cfg(feature = "dev")]
        if let Some(bridge) = $bridge.as_ref() {
            let _ = bridge.send(&$event);
        }
    };
}

#[cfg(feature = "dev")]
#[derive(Debug, Clone)]
struct TrackedMemoryRegion {
    address: u64,
    size: u64,
    source: String,
}

#[cfg(feature = "dev")]
static MEMORY_REGIONS: LazyLock<Mutex<HashMap<u64, TrackedMemoryRegion>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[cfg(feature = "dev")]
#[derive(Debug, Serialize)]
struct SnapshotRegion {
    address: u64,
    size: u64,
    source: String,
    file_offset: u64,
}

#[cfg(feature = "dev")]
#[derive(Debug, Serialize)]
struct SnapshotManifest {
    format: String,
    pid: u32,
    created_unix_ms: u128,
    region_count: usize,
    total_bytes: u64,
    regions: Vec<SnapshotRegion>,
}

#[cfg(feature = "dev")]
fn track_memory_alloc(address: u64, size: u64, source: &str) {
    if address == 0 || size == 0 {
        return;
    }
    MEMORY_REGIONS.lock().unwrap().insert(
        address,
        TrackedMemoryRegion {
            address,
            size,
            source: source.to_owned(),
        },
    );
}

#[cfg(feature = "dev")]
fn track_memory_free(address: u64) {
    MEMORY_REGIONS.lock().unwrap().remove(&address);
}

#[cfg(feature = "dev")]
fn write_memory_snapshot_files() -> Option<(String, String, usize, u64)> {
    let regions: Vec<TrackedMemoryRegion> = {
        let guard = MEMORY_REGIONS.lock().ok()?;
        let mut items = guard.values().cloned().collect::<Vec<_>>();
        items.sort_by_key(|r| r.address);
        items
    };

    if regions.is_empty() {
        return None;
    }

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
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
        // SAFETY: Regions are tracked from successful alloc events and are expected
        // to remain valid while marked active.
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

#[cfg(feature = "dev")]
fn emit_memory_snapshot_ready(sink: &dyn DevEventSink) {
    if let Some((json_path, bin_path, region_count, total_bytes)) = write_memory_snapshot_files() {
        sink.send_event(rine_channel::DevEvent::MemorySnapshotReady {
            json_path,
            bin_path,
            region_count,
            total_bytes,
        });
    }
}

#[cfg(feature = "dev")]
struct SnapshotObserver;

#[cfg(feature = "dev")]
impl DevBridgeObserver for SnapshotObserver {
    fn on_memory_allocated(&self, _sink: &dyn DevEventSink, address: u64, size: u64, source: &str) {
        track_memory_alloc(address, size, source);
    }

    fn on_memory_freed(&self, _sink: &dyn DevEventSink, address: u64, size: u64, source: &str) {
        let _ = (size, source);
        track_memory_free(address);
    }

    fn on_process_exiting(&self, sink: &dyn DevEventSink, exit_code: i32) {
        let _ = exit_code;
        emit_memory_snapshot_ready(sink);
    }
}

/// Stages the provenance this process will stamp: what build ran, what bytes
/// executed, and what configuration identity the run consumed. The loader has
/// not mapped yet; [`run_record::stage_mapped_image`] fills `loaded` in when
/// the map lands, and a run that fails before then keeps it null.
///
/// Owner: the launcher, in the process that loaded the guest image. The record
/// writes once, at the exit call that ends the run.
fn stage_run_provenance(
    exe_path: &Path,
    arch: PeArchitecture,
    parsed: &ParsedPe,
    destination: run_record::Destination,
    app_config: &AppConfig,
    config_file: &Path,
) {
    run_record::stage_run_record(
        run_record::RunRecord {
            rine: run_record::RineBuild {
                version: crate::build_identity::CRATE_VERSION.to_owned(),
                build_hash: crate::build_identity::BUILD_REVISION.to_owned(),
                host_triple: crate::build_identity::HOST_TRIPLE.to_owned(),
            },
            guest: run_record::GuestRun {
                path: exe_path.display().to_string(),
                // The digest covers the bytes the loader read, not a path: a
                // renamed guest is the same guest.
                sha256: run_record::sha256_hex(parsed.file_bytes()),
                machine: arch.machine_id().to_owned(),
            },
            // The identity names the file the run actually read: the
            // `--config` file when the flag named one (issue #49).
            config: run_record::config_identity(config_file, app_config),
            loaded: None,
        },
        // Staging arms the exit seam, before import resolution can sink the
        // run into main's failure exit: every exit call from here writes.
        destination,
    );
}

pub fn run(exe_path: &Path, cli: &Cli) -> Result<std::convert::Infallible, RunError> {
    info!(exe = %exe_path.display(), "loading PE");

    // The canonical-environment manifest (issue #54) validates at startup:
    // a malformed or contradictory knob fails the run here, before any
    // state exists, with a diagnostic naming the offending variable.
    rine_types::canonical_env::canonical_environment_from_environment()
        .map_err(RunError::CanonicalEnvironment)?;

    // Hand every DLL plugin the launcher's exit-code stage, so a plugin's
    // own `TerminateProcess` leaves the run through the staged run record
    // (issue #30). See `set_host_process_exit_hook`.
    rine_dlls::dynamic_provider::set_host_process_exit_hook(
        rine_common_kernel32::process::host_exit_code_stage,
    );

    // ── Dev channel setup ──────────────────────────────────────────
    #[cfg(not(feature = "dev"))]
    let _dev_channel: Option<()> = None;
    #[cfg(feature = "dev")]
    let _dev_channel = DevBridge::init_from_env_with_observer("rine", SnapshotObserver);

    // Route by PE machine type so users can keep using `rine <exe>`.
    let arch = detect_architecture(exe_path).map_err(RunError::Probe)?;
    info!(
        architecture = arch.machine_name(),
        "detected PE architecture"
    );
    if let PeArchitecture::X86 = arch {
        // x86 executables are executed by the helper runtime (`rine32`). Emit
        // a synthetic PE lifecycle event so the dashboard can show progress
        // instead of remaining in the initial waiting state.
        dev_emit!(
            _dev_channel,
            rine_channel::DevEvent::PeLoaded {
                exe_path: exe_path.display().to_string(),
                architecture: "32-bit (PE32 / x86) via rine32 dispatch".to_owned(),
                image_base: 0,
                image_size: 0,
                entry_rva: 0,
                relocation_delta: 0,
                sections: Vec::new(),
            }
        );
        return dispatch_to_rine32(
            exe_path,
            cli,
            #[cfg(feature = "dev")]
            _dev_channel.as_ref(),
        )
        .map_err(RunError::Dispatch);
    }
    if let PeArchitecture::Unsupported(machine) = arch {
        return Err(RunError::UnsupportedMachine(machine));
    }

    // 0. Load the run's configuration. `--config <path>` supplies the whole
    // AppConfig from the named file, and the run never consults the per-app
    // config.toml (issue #49). A run whose config arrives by flag is
    // hermetic (issue #50): it persists nothing under the state tree, and
    // one switch — the persistence policy below — carries that to every
    // state-reading seam.
    let mgr = ConfigManager::new();
    let named_config = cli.named_config();
    let hermetic = named_config.is_some();
    let app_config = match named_config {
        Some(path) => rine_types::config::load_config_file(path).map_err(RunError::Config)?,
        None => mgr.load(exe_path).map_err(RunError::Config)?,
    };
    let config_file = match named_config {
        Some(path) => path.to_path_buf(),
        None => mgr.config_path(exe_path),
    };
    // Publish the file the run read, so the guest file layer maps a drive
    // letter with the same `[filesystem.drives]` and `default_root` this
    // launcher loaded (issue #51).
    // SAFETY: no thread reads the environment again before PE entry; see
    // `publish_config_file`.
    unsafe { rine_types::filesystem::publish_config_file(&config_file) };
    info!(
        version = %app_config.windows_version,
        config = %config_file.display(),
        "app config loaded"
    );

    // A hermetic run (GLOSSARY: reads and persists no state tree) has no
    // app state directory to hold a fallback record, so it refuses one: the
    // destination variable must name the record's place, or the launcher
    // fails the run on that refusal, before any state exists (issue #50).
    // A plain run keeps the app state fallback.
    let record_destination = if hermetic {
        run_record::require_explicit_destination().ok_or(RunError::NoRunRecordDestination)?
    } else {
        run_record::route_destination(&mgr.app_dir(exe_path))
    };

    // Publish the runtime section's disposition before any slot is served:
    // a call into the registry's fallback stub obeys it, and the
    // synthesized fault a `raise` names walks the chain through kernel32's
    // dispatcher (issue #32, ADR-0001).
    rine_dlls::publish_stub_disposition_and_fault(
        app_config.runtime.stub_disposition,
        rine_common_kernel32::process::unimplemented_export_fault,
    );

    dev_emit!(
        _dev_channel,
        rine_channel::DevEvent::ConfigLoaded {
            config_path: config_file.display().to_string(),
            windows_version: app_config.windows_version.to_string(),
            environment_overrides: app_config
                .environment
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        }
    );

    // Seed the app directory: the guest executable's directory, which the
    // kernel32 loader searches first when `LoadLibraryExW` names a DLL. The
    // launcher owns the guest path, so it publishes it where every DLL
    // image can read it (issue #15).
    if let Some(dir) = exe_path.parent() {
        let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        set_var_if_absent("RINE_APP_DIRECTORY", &dir.to_string_lossy());
    }

    // Inject environment overrides from the config.
    for (key, value) in &app_config.environment {
        // SAFETY: rine is single-threaded at this point (before PE entry).
        unsafe { std::env::set_var(key, value) };
    }

    // The registry store's persistence policy is the one switch that says
    // whether this run touches the state tree (issue #50).
    let persistence = registry_runtime::PersistencePolicy::for_named_config(hermetic);
    registry_runtime::init_registry_for_app(exe_path, app_config.windows_version, persistence);
    registry_runtime::try_import_win_ini_for_app(exe_path, persistence);

    // 1. Parse the PE file.
    let parsed = ParsedPe::load(exe_path)?;
    info!(
        format = ?parsed.format,
        entry_rva = format_args!("{:#x}", parsed.pe.entry),
        image_base = format_args!("{:#x}", parsed.pe.image_base),
        sections = parsed.pe.sections.len(),
        "PE parsed"
    );

    // Stage the run record at the parse, before import resolution can fail
    // the run: glibc's `on_exit` sees the exit code every path ends in, the
    // launcher's failure exit included. A guest that faults leaves by a
    // signal handler, which stamps the record before its `libc::_exit`.
    stage_run_provenance(
        exe_path,
        arch,
        &parsed,
        record_destination,
        &app_config,
        &config_file,
    );

    // 2. Load PE into memory (mmap sections, apply relocations).
    let image = LoadedImage::load(&parsed)?;
    run_record::stage_mapped_image(run_record::LoadedRun {
        actual_base: image.base().to_string(),
        size: image.size() as u64,
        relocation_delta: image.relocation_delta(),
    });

    // Publish the main image's handle where the kernel32 plugin's loader
    // can read it: GetModuleHandle(NULL) answers the launcher's own
    // mapping, which the plugin never sees (issue #17). The loader always
    // owns the value, so it overwrites anything an outer shell left behind.
    // SAFETY: still single-threaded before PE entry.
    unsafe { std::env::set_var("RINE_MAIN_IMAGE_BASE", image.base().as_usize().to_string()) };
    // ... and the mapped size beside it: `GetModuleHandleExW` answers an
    // address only when the launcher's base and this size both bound it
    // (issue #18).
    unsafe { std::env::set_var("RINE_MAIN_IMAGE_SIZE", image.size().to_string()) };
    // ... and the file it came from. A re-patch pass reads the import
    // directory and section records from that file, because the mapped
    // copy's import lookup table disappears once its slots bind (issue #62).
    unsafe { std::env::set_var("RINE_MAIN_IMAGE_PATH", exe_path.to_string_lossy().as_ref()) };
    info!(
        base = format_args!("{}", image.base()),
        size = format_args!("{:#x}", image.size()),
        "image loaded"
    );

    dev_emit!(_dev_channel, pe_loaded_event(exe_path, &parsed, &image));

    dev_emit!(
        _dev_channel,
        rine_channel::DevEvent::MemoryAllocated {
            address: image.base().as_usize() as u64,
            size: image.size() as u64,
            source: "PE Image".to_owned(),
        }
    );
    #[cfg(feature = "dev")]
    track_memory_alloc(
        image.base().as_usize() as u64,
        image.size() as u64,
        "PE Image",
    );

    // 3. Resolve imports (write function pointers into the IAT).
    // Publish the run's config-file providers before any provider library
    // opens. Every provider `.so` opened afterwards installs them into its
    // own copy of the runtime, so the plugin's DLL registry answers a
    // guest's runtime `GetProcAddress` and `LoadLibrary` from the same
    // providers, and their per-export override entries, that the launcher's
    // loader bound into the import table (issue #59).
    rine_dlls::dynamic_provider::set_host_dll_providers(&app_config.dll);
    // Config-file providers for DLLs the built-ins may still supply register
    // first, so the built-ins win slots both carry; the `search_order`-named
    // providers register last and win every slot (issue #57).
    let mut registry = DllRegistry::new_lazy();
    // The config file's `force_stub` list registers ahead of every
    // provider, so a forced DLL loads no provider and no built-in
    // implementation: its exports answer the fallback stub, and a call
    // into the slot obeys the disposition the config file's runtime
    // section names (issue #61).
    registry.apply_force_stub(&app_config.dll);
    registry.register_extending_config_providers(&app_config.dll);
    register_required_dynamic_providers(&mut registry, &parsed)?;
    registry.register_stacking_config_providers(&app_config.dll);
    emit_registry_metrics(&registry);
    let report = match resolver::resolve_imports(&image, &parsed.pe, parsed.format, &registry) {
        Ok(report) => report,
        Err(resolver::ResolverError::UnimplementedImports { imports, report }) => {
            emit_registry_metrics(&registry);
            dev_emit!(_dev_channel, imports_resolved_event(&report));
            return Err(RunError::Resolver(
                resolver::ResolverError::UnimplementedImports { imports, report },
            ));
        }
        Err(e) => return Err(RunError::Resolver(e)),
    };
    info!(
        resolved = report.total_resolved,
        stubbed = report.total_stubbed,
        "imports resolved"
    );

    // The delay-import directory binds at this same load: rine parses it
    // itself and fills its IAT slots before entry, so the guest's first
    // call reads a function address, not a helper stub (issue #22). The
    // delay DLLs join the ordinary imports in the resolution summary.
    let delay_report =
        resolver::resolve_delay_imports(&image, &parsed.pe, parsed.format, &registry)
            .map_err(RunError::Resolver)?;
    let mut report = report;
    report.merge(delay_report);

    dev_emit!(_dev_channel, imports_resolved_event(&report));
    emit_registry_metrics(&registry);

    // 4. Set final memory protections on PE sections.
    image.protect(&parsed.pe)?;

    // 5a. Set the spoofed Windows version from config.
    subsys::version::init_version(app_config.windows_version);

    // 5aa. Initialize dialog policy from config.
    subsys::dialogs::init_policy(app_config.dialogs.clone(), app_config.windows_version);
    if let Some(policy) = subsys::dialogs::policy() {
        info!(
            theme = ?policy.theme,
            native_backend = ?policy.native_backend,
            windows_theme = ?policy.windows_theme,
            desktop = ?policy.desktop,
            "dialog policy initialized"
        );

        // SAFETY: still single-threaded before PE entry.
        set_var_if_absent(
            "RINE_DIALOG_THEME",
            subsys::dialogs::dialog_theme_env(policy.theme),
        );
        set_var_if_absent(
            "RINE_DIALOG_NATIVE_BACKEND",
            subsys::dialogs::native_backend_env(policy.native_backend),
        );
        set_var_if_absent(
            "RINE_DIALOG_EMULATED_THEME",
            subsys::dialogs::windows_theme_env(policy.windows_theme),
        );
    }

    // 5b. Set up fake Windows Thread Environment Block (TEB) so CRT code
    //     that reads segment-based TEB fields doesn't fault.
    unsafe { subsys::threading::init_teb_for_format(parsed.format)? };

    // Emit a synthetic primary thread lifecycle for dashboards: even apps
    // that never call CreateThread execute on an implicit main thread.
    let main_tid = current_thread_id();
    let main_entry = image.base().as_usize() as u64 + parsed.pe.entry as u64;
    rine_types::dev_notify!(on_thread_created(-2, main_tid, main_entry));

    // 6. Execute the PE entry point. The run's hang budget (issue #53) arms
    // at this exec seam: a guest still holding the entry point when the
    // budget expires leaves by the launcher's failure exit — stop report
    // plus failure code — and the exit seam the staged record rode already
    // writes that stop to the record. An absent budget leaves the run
    // unbounded, today's behavior; the budget owns the run only until
    // entry returns.
    let hang_budget =
        rine_types::hang_budget::HangBudget::arm(app_config.runtime.hang_budget_secs, |secs| {
            eprintln!("{}", rine_types::hang_budget::stop_diagnostic(secs));
            std::process::exit(rine_types::hang_budget::LAUNCHER_FAILURE_EXIT_CODE);
        });
    let exit_code = rine_common_kernel32::process::run_with_unhandled_exception_filter(|| {
        entry::execute(&image, &parsed)
    })?;
    // The entry point returned: the budget no longer owns the run. (The
    // paths that fail the run above drop the budget, and the drop stands
    // the watchdog down the same way.)
    if let Some(budget) = hang_budget {
        budget.cancel();
    }
    rine_types::dev_notify!(on_thread_exited(main_tid, exit_code as u32));

    // ProcessExited + shutdown are normally handled by ExitProcess
    // (via the DevHook).  This is a fallback for PEs that return from
    // their entry point instead of calling ExitProcess.
    #[cfg(feature = "dev")]
    if let Some(bridge) = _dev_channel.as_ref() {
        emit_memory_snapshot_ready(bridge);
        let _ = bridge.send(&rine_channel::DevEvent::ProcessExited { exit_code });
        bridge.shutdown();
    }

    std::process::exit(exit_code);
}

/// Top-level error type wrapping all stages of PE loading and execution.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("{0}")]
    Config(#[source] ConfigError),

    #[error("{0}")]
    CanonicalEnvironment(#[from] rine_types::canonical_env::CanonicalEnvironmentError),

    #[error("{}", run_record::no_destination_diagnostic())]
    NoRunRecordDestination,

    #[error("{0}")]
    Probe(#[from] ProbeError),

    #[error("unsupported PE machine type: 0x{0:04x}")]
    UnsupportedMachine(u16),

    #[error("{0}")]
    Dispatch(#[from] DispatchError),

    #[error("failed to determine runtime executable path: {0}")]
    CurrentExe(#[source] std::io::Error),

    #[error("dynamic provider not found at {path} ({lookup})")]
    DynamicProviderNotFound {
        path: std::path::PathBuf,
        lookup: &'static str,
    },

    #[error("{0}")]
    Pe(#[from] PeError),

    #[error("{0}")]
    Loader(#[from] LoaderError),

    #[error("{0}")]
    Resolver(#[from] ResolverError),

    #[error("{0}")]
    Threading(#[from] crate::subsys::threading::ThreadingError),

    #[error("{0}")]
    Entry(#[from] EntryError),
}

#[derive(Debug, thiserror::Error)]
pub enum DispatchError {
    #[error(
        "this executable is 32-bit, but the 32-bit support component (rine32) could not be started: {source}\n\
         The rine installation may be incomplete or damaged. Try reinstalling rine."
    )]
    Spawn {
        helper: String,
        source: std::io::Error,
    },

    #[error(
        "this executable is 32-bit, but the 32-bit support component (rine32) was not found.\n\
         The rine installation may be incomplete or damaged. Try reinstalling rine."
    )]
    HelperNotFound,
}

fn dispatch_to_rine32(
    exe_path: &Path,
    #[allow(unused)] cli: &Cli,
    #[cfg(feature = "dev")] dev_bridge: Option<&DevBridge>,
) -> Result<std::convert::Infallible, DispatchError> {
    let window_host = match WindowHostSession::start() {
        Ok(session) => Some(session),
        Err(error) => {
            tracing::warn!(
                "failed to start x86 window host; continuing without native host: {error}"
            );
            None
        }
    };

    let helper_path = match resolve_rine32_helper_path() {
        Some(path) => path,
        None => return Err(DispatchError::HelperNotFound),
    };
    let helper = helper_path.display().to_string();

    let mut child = match spawn_rine32(
        &helper_path,
        exe_path,
        &cli.exe_args,
        cli.named_config(),
        window_host
            .as_ref()
            .map(|session| (WINDOW_HOST_SOCKET_ENV, session.socket_path())),
    ) {
        Ok(child) => child,
        Err(source) => {
            if let Some(session) = window_host {
                session.wait();
            }
            return Err(DispatchError::Spawn {
                helper: helper.clone(),
                source,
            });
        }
    };

    #[cfg(feature = "dev")]
    if let Some(bridge) = dev_bridge {
        // The x86 helper reuses the same dashboard socket. Release the parent
        // connection immediately so rine-dev can accept the follow-up stream
        // and surface ConfigLoaded/ImportsResolved before the PE starts running.
        bridge.shutdown();
    }

    let status = child.wait().map_err(|source| DispatchError::Spawn {
        helper: helper.clone(),
        source,
    })?;

    if let Some(session) = window_host {
        session.wait();
    }

    if status.success() {
        std::process::exit(0);
    }

    // Preserve the helper's exit semantics for x86 fixtures and real apps.
    // If the helper terminated via signal, fall back to a generic failure code.
    std::process::exit(status.code().unwrap_or(1))
}

fn resolve_rine32_helper_path() -> Option<std::path::PathBuf> {
    if let Some(explicit) = std::env::var_os("RINE_RINE32_HELPER") {
        return Some(explicit.into());
    }

    if let Ok(exe) = std::env::current_exe() {
        let sibling = exe.with_file_name("rine32");
        if sibling.is_file() {
            return Some(sibling);
        }
    }

    None
}

fn spawn_rine32(
    helper_path: &Path,
    exe_path: &Path,
    exe_args: &[String],
    config_file: Option<&Path>,
    window_host_socket: Option<(&str, &Path)>,
) -> Result<std::process::Child, std::io::Error> {
    let mut command = Command::new(helper_path);
    // The helper's `exe_args` is a trailing catch-all, so its own options
    // must precede the guest path (issue #49). The whole config arrives,
    // and with it the run's hang budget (issue #53): the helper arms the
    // budget at its own exec seam, so a wedged x86 guest stops with the
    // helper's failure exit long before the launcher's wait ends.
    if let Some(path) = config_file {
        command.arg(format!("--config={}", path.display()));
    }
    command.arg(exe_path).args(exe_args);
    if let Some(socket_path) = std::env::var_os("RINE_DEV_SOCKET") {
        command.env("RINE_DEV_SOCKET", socket_path);
    }
    // The helper runtime writes the record of an x86 run under the same
    // schema (issue #13), so the lane's destination goes with the guest.
    if let Some(destination) = std::env::var_os(run_record::DESTINATION_ENV) {
        command.env(run_record::DESTINATION_ENV, destination);
    }
    if let Some((key, value)) = window_host_socket {
        command.env(key, value);
    }
    command.spawn()
}

/// The run path the binary hands to the lib after it dispatches the
/// installer commands (issue #65): the drag-and-drop `--config` and `--dev`
/// dashboard lanes, the help fallback, the `--config` show and `--dev` child
/// lanes, and the loader run itself.
pub fn run_command(cli: &Cli) -> ExitCode {
    // A `--config` that names no exe, with or without a path, opens the
    // drag-and-drop config editor.
    if cli.config.is_some() && cli.exe_path.is_none() {
        return show_config_dashboard();
    }

    // Warn if --dev is used without the dev feature.
    #[cfg(not(feature = "dev"))]
    if cli.dev {
        eprintln!(
            "--dev requires rine to be built with the `dev` feature: cargo build --features dev"
        );
        return ExitCode::FAILURE;
    }

    // --dev without EXE: open the developer dashboard in drag-and-drop mode.
    #[cfg(feature = "dev")]
    if cli.dev && cli.exe_path.is_none() && std::env::var_os("RINE_DEV_SOCKET").is_none() {
        return launch_dev_dashboard(None);
    }

    let Some(exe_path) = cli.exe_path.as_deref() else {
        let _ = Cli::command().print_help();
        return ExitCode::FAILURE;
    };

    // `--config` with no path prints/creates the per-app config and exits.
    // With a path it falls through to the run: that file is the whole
    // AppConfig, and the run never consults the per-app file (issue #49).
    if cli.shows_config() {
        return show_config(exe_path);
    }

    // --dev: launch rine-dev which will spawn us back as a child with
    // piped stdout/stderr for output capture.
    #[cfg(feature = "dev")]
    if cli.dev && std::env::var_os("RINE_DEV_SOCKET").is_none() {
        return launch_dev_dashboard(Some(exe_path));
    }

    match run(exe_path, cli) {
        Ok(infallible) => match infallible {},
        Err(e) => {
            // The failed run answers with a user-facing report, not a log
            // line. It stays on stderr whatever `RUST_LOG` says (issue #9).
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// Launches the `rine-dev` dashboard binary, passing the guest path as an
/// `--exe` argument when the lane has one, and reports the child's exit.
#[cfg(feature = "dev")]
fn launch_dev_dashboard(exe: Option<&Path>) -> ExitCode {
    let dev_bin = std::env::current_exe()
        .ok()
        .and_then(|p| {
            let sibling = p.with_file_name("rine-dev");
            sibling.is_file().then_some(sibling)
        })
        .unwrap_or_else(|| std::path::PathBuf::from("rine-dev"));

    let mut command = std::process::Command::new(&dev_bin);
    if let Some(exe_path) = exe {
        command.arg("--exe").arg(exe_path);
    }

    match command.status() {
        Ok(status) => {
            if status.success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            eprintln!(
                "failed to launch rine-dev ({}): {e}\n\
                 hint: make sure rine-dev is built (`cargo build -p rine-dev`)",
                dev_bin.display()
            );
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_configs_hash_the_same_hatever_the_environment_order() {
        let mut first = AppConfig::default();
        first
            .environment
            .insert("SECOND".to_owned(), "b".to_owned());
        first.environment.insert("FIRST".to_owned(), "a".to_owned());
        let mut second = AppConfig::default();
        second
            .environment
            .insert("FIRST".to_owned(), "a".to_owned());
        second
            .environment
            .insert("SECOND".to_owned(), "b".to_owned());

        let digest = |config: &AppConfig| {
            run_record::sha256_hex(&run_record::canonical_config_bytes(config))
        };
        assert_eq!(
            digest(&first),
            digest(&second),
            "the map-backed config hashes serialize in key order"
        );

        let text = String::from_utf8(run_record::canonical_config_bytes(&first))
            .expect("the canonical bytes are UTF-8");
        let first_key = text.find("\"FIRST\"").expect("the key lands in the bytes");
        let second_key = text.find("\"SECOND\"").expect("the key lands in the bytes");
        assert!(
            first_key < second_key,
            "the canonical bytes order map keys, not the map's order: {text}"
        );
    }

    #[test]
    fn spawn_rine32_returns_error_for_missing_helper() {
        let helper = Path::new("/definitely/missing/rine32-helper-binary");
        let exe = Path::new("/tmp/fake-x86.exe");
        let args: Vec<String> = vec!["arg1".to_string()];

        let result = spawn_rine32(helper, exe, &args, None, None);
        assert!(result.is_err(), "missing helper should fail to spawn");
    }
}
