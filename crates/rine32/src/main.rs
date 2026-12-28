use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[cfg(not(target_pointer_width = "32"))]
compile_error!(
    "crate `rine32` must be built for a 32-bit target (for example: --target i686-unknown-linux-gnu)"
);

use clap::{CommandFactory, Parser};
use goblin::Object;
use rine_channel::DevEvent;
use rine_dev_bridge::{DevBridge, imports_resolved_event, pe_loaded_event};
use rine_dlls::DllRegistry;
use rine_runtime_core::loader::{entry, memory, resolver};
use rine_runtime_core::loader::{entry::EntryError, memory::LoaderError, resolver::ResolverError};
use rine_runtime_core::pe::parser::{ParsedPe, PeError, PeFormat};
use rine_types::config::{
    AppConfig, ConfigError, DialogTheme, EmulatedDialogTheme, NativeDialogBackend, WindowsVersion,
};
use rine_types::os::{VersionInfo, set_version};
use rine_types::run_record;
use thiserror::Error;
use tracing::info;
use tracing_subscriber::filter::{EnvFilter, LevelFilter};

/// The build identity this runtime stamps its run record with (issue #13):
/// the helper is the binary an x86 guest ran under, so its record names this
/// build and the triple it was built for, not the launcher's.
const CRATE_VERSION: &str = env!("CARGO_PKG_VERSION");
const BUILD_REVISION: &str = env!("RINE_BUILD_REVISION");
const HOST_TRIPLE: &str = env!("RINE_BUILD_HOST_TRIPLE");

/// Accessor for the one device-context state (issue #2).
///
/// The loader dlopens each reimplemented DLL as its own shared object; the
/// provider images resolve their device-context table and GDI handle
/// allocator through this symbol so a window DC acquired by user32's
/// `GetDC` is recognized by gdi32's object operations. The contract and its
/// safety conditions are documented on
/// [`rine_common_gdi32::host_gdi_state_cell`].
#[unsafe(no_mangle)]
pub extern "C" fn rine_gdi_state_acquire() -> *const core::ffi::c_void {
    rine_common_gdi32::host_gdi_state_cell() as *const _ as *const core::ffi::c_void
}

/// Accessor for the run's state bundle (issue #87, roadmap R10b), mirroring
/// the launcher's export: this helper's provider images resolve the run's
/// kernel handle space and TLS index space through this symbol, so host and
/// providers answer from the one bundle installed below instead of each
/// keeping a copy of the runtime's process statics.
#[unsafe(no_mangle)]
pub extern "C" fn rine_session_state_acquire() -> *const core::ffi::c_void {
    rine_types::session_state::acquired_session_state() as *const _ as *const core::ffi::c_void
}

/// Accessors for the one last-error value (issue #5).
///
/// Every reimplemented DLL image resolves the calling thread's last-error
/// value through these host exports, so a failure reported by the user32 or
/// gdi32 image is visible to a guest calling `GetLastError` in the kernel32
/// image. The storage, its fallback rules, and the accessors' safety
/// contract are documented on [`rine_types::last_error`].
#[unsafe(no_mangle)]
pub extern "C" fn rine_last_error_set(error_code: u32) {
    rine_types::last_error::set_thread_last_error(error_code);
}

/// Read the calling thread's last-error value; see [`rine_last_error_set`].
#[unsafe(no_mangle)]
pub extern "C" fn rine_last_error_get() -> u32 {
    rine_types::last_error::get_thread_last_error()
}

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

const IMAGE_FILE_MACHINE_I386: u16 = 0x014c;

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
        library_name: "librine32_kernel32.so",
        dll_names: &["kernel32.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine32_msvcrt.so",
        dll_names: MSVCRT_PROVIDER_DLL_NAMES,
    },
    DynamicProviderSpec {
        library_name: "librine32_ntdll.so",
        dll_names: &["ntdll.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine32_advapi32.so",
        dll_names: &["advapi32.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine32_gdi32.so",
        dll_names: &["gdi32.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine32_comdlg32.so",
        dll_names: &["comdlg32.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine32_shell32.so",
        dll_names: &["shell32.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine32_user32.so",
        dll_names: &["user32.dll"],
    },
    DynamicProviderSpec {
        library_name: "librine32_ws2_32.so",
        dll_names: &["ws2_32.dll"],
    },
];

fn resolve_dynamic_provider_path(library_name: &str) -> Result<std::path::PathBuf, Run32Error> {
    let exe = std::env::current_exe().map_err(Run32Error::CurrentExe)?;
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
            .join("x86")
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

    Err(Run32Error::DynamicProviderNotFound {
        path: missing_path,
        lookup: missing_lookup,
    })
}

fn register_required_dynamic_providers(
    registry: &mut DllRegistry,
    parsed: &ParsedPe,
) -> Result<(), Run32Error> {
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

#[cfg(target_arch = "x86")]
#[repr(C)]
struct UserDesc {
    entry_number: u32,
    base_addr: u32,
    limit: u32,
    flags: u32,
}

#[cfg(target_arch = "x86")]
const USER_DESC_SEG_32BIT: u32 = 1 << 0;
#[cfg(target_arch = "x86")]
const USER_DESC_LIMIT_IN_PAGES: u32 = 1 << 4;
#[cfg(target_arch = "x86")]
const USER_DESC_USEABLE: u32 = 1 << 6;

macro_rules! dev_emit {
    ($bridge:expr, $event:expr) => {
        if let Some(bridge) = $bridge.as_ref() {
            bridge.send(&$event);
        }
    };
}

fn current_thread_id() -> u32 {
    // Linux thread ID is the closest runtime identifier to Win32 thread ID.
    unsafe { libc::syscall(libc::SYS_gettid) as u32 }
}

#[derive(Parser, Debug)]
#[command(
    name = "rine32",
    version,
    about = "rine32 - 32-bit Windows PE runtime launcher",
    override_usage = "rine32 <EXE_PATH> [EXE_ARGS]..."
)]
struct Cli {
    /// Path to the Windows .exe to run.
    exe_path: Option<PathBuf>,

    /// Show or create the per-app config file instead of running the exe,
    /// when `--config` carries no path. When it carries one, the run's whole
    /// AppConfig comes from that file: the run never consults the per-app
    /// `config.toml` (issue #49). The launcher forwards the path it named.
    #[arg(long = "config", num_args = 0..=1, value_name = "PATH")]
    config: Option<Option<PathBuf>>,

    /// Arguments to pass to the Windows executable.
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    exe_args: Vec<String>,
}

impl Cli {
    /// The config file `--config <path>` names, when the launcher forwarded
    /// one. That file is the whole run's AppConfig (issue #49).
    fn named_config(&self) -> Option<&Path> {
        match &self.config {
            Some(Some(path)) => Some(path.as_path()),
            _ => None,
        }
    }

    /// Whether `--config` arrived with no path: the mode that shows or
    /// creates the per-app config file instead of running the exe.
    fn shows_config(&self) -> bool {
        matches!(self.config, Some(None))
    }
}

#[derive(Debug, Error)]
enum Run32Error {
    #[error("failed to read executable `{path}`: {source}")]
    Io {
        source: std::io::Error,
        path: PathBuf,
    },

    #[error("failed to parse executable `{path}`: {source}")]
    Parse {
        source: goblin::error::Error,
        path: PathBuf,
    },

    #[error("`{path}` is not a PE executable")]
    NotPe { path: PathBuf },

    #[error("`{path}` is not a 32-bit PE (machine=0x{machine:04x})")]
    NotPe32 { path: PathBuf, machine: u16 },

    #[error("{0}")]
    Config(#[from] ConfigError),

    #[error("{0}")]
    CanonicalEnvironment(#[from] rine_types::canonical_env::CanonicalEnvironmentError),

    #[error("{}", run_record::no_destination_diagnostic())]
    NoRunRecordDestination,

    #[error("{0}")]
    Pe(#[from] PeError),

    #[error("{0}")]
    Loader(#[from] LoaderError),

    #[error("{0}")]
    Resolver(#[from] ResolverError),

    #[error("{0}")]
    Entry(#[from] EntryError),

    #[error("failed to initialize 32-bit thread environment block")]
    TebInit,

    #[error("failed to determine runtime executable path: {0}")]
    CurrentExe(#[source] std::io::Error),

    #[error("dynamic provider not found at {path} ({lookup})")]
    DynamicProviderNotFound {
        path: std::path::PathBuf,
        lookup: &'static str,
    },
}

fn main() -> ExitCode {
    // The x86 helper runtime keeps its logs opt-in (issue #9). The default
    // directive is `off`, so a default run puts the guest's output on stderr
    // only. `RINE_LOG` brings the log lines back, per level or per target;
    // like the x64 launcher, it never reads the tracing-subscriber default
    // `RUST_LOG`.
    let log_filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::OFF.into())
        .parse_lossy(std::env::var(rine_types::config::LOG_ENV).unwrap_or_default());

    tracing_subscriber::fmt()
        .with_env_filter(log_filter)
        .with_target(false)
        .with_writer(std::io::stderr)
        .init();

    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => e.exit(),
    };

    // `--config` with no path prints/creates the per-app config and exits.
    // With a path it falls through to the run: that file is the whole
    // AppConfig, and the run never consults the per-app file (issue #49).
    // Both read the flag before `exe_path` moves out of `cli`.
    let shows_config = cli.shows_config();
    let named_config = cli.named_config().map(|path| path.to_path_buf());

    let Some(exe_path) = cli.exe_path else {
        let _ = Cli::command().print_help();
        return ExitCode::FAILURE;
    };

    if shows_config {
        return show_config(&exe_path);
    }

    match run(&exe_path, &cli.exe_args, named_config.as_deref()) {
        Ok(code) => ExitCode::from(code as u8),
        Err(e) => {
            // The failed run answers with a user-facing report, not a log
            // line. It stays on stderr whatever `RINE_LOG` says (issue #9).
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn run(
    exe_path: &Path,
    exe_args: &[String],
    named_config: Option<&Path>,
) -> Result<i32, Run32Error> {
    // The helper's bridge folds the guest's alloc rows into its own
    // provider store (issue #73, roadmap R8b): a query frame written on
    // the connection the helper's events ride answers from these rows.
    let dev_bridge =
        DevBridge::init_from_env_with_observer("rine32", rine_dev_bridge::SnapshotObserver);

    // The canonical-environment manifest (issue #54) validates at startup:
    // a malformed or contradictory knob fails the run here, before any
    // state exists, with a diagnostic naming the offending variable. The
    // helper reads its own environment, so a helper run started directly
    // validates the same knobs the launcher would have seen.
    rine_types::canonical_env::canonical_environment_from_environment()
        .map_err(Run32Error::CanonicalEnvironment)?;

    // Hand every DLL plugin the launcher's exit-code stage, so a plugin's
    // own `TerminateProcess` leaves the run through the staged run record
    // (issue #30). See `set_host_process_exit_hook`.
    rine_dlls::dynamic_provider::set_host_process_exit_hook(
        rine_common_kernel32::process::host_exit_code_stage,
    );

    // The guest's process starts its main thread at the x87 word a
    // Windows process hands its first thread, the way every thread the
    // row later spawns stands at it (issue #112).
    rine_types::fpu_default::set_fpu_default();

    let resolved = resolve_exe_path(exe_path);
    ensure_pe32(&resolved)?;
    // A `--config <path>` the launcher forwarded supplies the whole
    // AppConfig for the run; otherwise the per-app config.toml does
    // (issue #49).
    let config_file = match named_config {
        Some(path) => path.to_path_buf(),
        None => rine_types::config::config_path(exe_path),
    };
    let app_config = match named_config {
        Some(path) => rine_types::config::load_config_file(path)?,
        None => rine_types::config::load_config(exe_path)?,
    };
    // Publish the file the run read, so the guest file layer maps a drive
    // letter with the same `[filesystem.drives]` and `default_root` this
    // runtime loaded (issue #51).
    // SAFETY: no thread reads the environment again before PE entry; see
    // `publish_config_file`.
    unsafe { rine_types::filesystem::publish_config_file(&config_file) };

    // Publish the guest's own argv: the guest image path, then the
    // launcher's forwarded `EXE_ARGS`. Every argv seam reads this row — the
    // CRT's `main` arrays, the `_wcmdln` data cell and the `GetCommandLine*`
    // pair — so a guest that takes a named argument hears it and not the
    // helper's own command line (issue #96).
    rine_types::guest_argv::set_guest_argv(
        std::iter::once(resolved.display().to_string()).chain(exe_args.iter().cloned()),
    );

    // Publish the runtime section's disposition before any slot is served:
    // a call into the registry's fallback stub obeys it, and the
    // synthesized fault a `raise` names walks the chain through kernel32's
    // dispatcher (issue #32, ADR-0001).
    rine_dlls::publish_stub_disposition_and_fault(
        app_config.runtime.stub_disposition,
        rine_common_kernel32::process::unimplemented_export_fault,
    );

    info!(
        version = %app_config.windows_version,
        config = %config_file.display(),
        "app config loaded"
    );

    dev_emit!(
        dev_bridge,
        DevEvent::ConfigLoaded {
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
    if let Some(dir) = resolved.parent().or_else(|| exe_path.parent()) {
        let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        set_var_if_absent("RINE_APP_DIRECTORY", &dir.to_string_lossy());
    }

    for (key, value) in &app_config.environment {
        // SAFETY: invoked before PE execution while runtime is single-threaded.
        unsafe { std::env::set_var(key, value) };
    }

    // The config section's names join the guest-environment knobs the
    // session published before handing this helper the run, so the
    // kernel32 environment implementations answer the config's
    // overrides beside the session's injected entries (issue #68,
    // roadmap R7d).
    environment_runtime::publish_guest_env_names(
        environment_runtime::GUEST_ENV_INJECTED_ENV,
        app_config.environment.keys().cloned(),
    );

    apply_dialog_policy_env(&app_config);

    // The run's state bundle goes in before the run's config and
    // registry seeds land (issue #87, roadmap R10b): the run's kernel
    // handle space and TLS index space live in the one bundle, this
    // helper's own runtime copy reads its install slot outright, and
    // every provider `.so` opened below answers through the
    // `rine_session_state_acquire` export above, so host and providers
    // share one state. The helper's run ends with the process exiting,
    // and the bundle lives as long as the installed slot points at it.
    // Issue #92 (roadmap R10e) moved the environment store, hermetic
    // registry, virtual clock and CRT tables into the bundle too, so
    // the bundle must land before `init_registry_for_app` seeds the
    // run's registry rows.
    let session_state = std::sync::Arc::new(rine_types::session_state::SessionState::new());
    rine_types::session_state::install_session_state(&session_state);

    // The registry store's persistence policy is the one switch that says
    // whether this run touches the state tree (issue #50).
    let hermetic = named_config.is_some();
    let persistence = registry_runtime::PersistencePolicy::for_named_config(hermetic);
    registry_runtime::init_registry_for_app(exe_path, app_config.windows_version, persistence);
    registry_runtime::try_import_win_ini_for_app(exe_path, persistence);

    let parsed = ParsedPe::load(&resolved)?;
    if parsed.format != PeFormat::Pe32 {
        return Err(Run32Error::NotPe32 {
            path: resolved,
            machine: parsed.pe.header.coff_header.machine,
        });
    }

    // Stage the run record at the parse, before import resolution can fail the
    // run: staging arms the exit seam, and every path that ends the run ends
    // in the libc exit that seam registers for. A guest that faults leaves
    // through a fatal-signal handler instead, and that handler writes the
    // record before its `libc::_exit`.
    //
    // The record keys its identity by `exe_path`, not `resolved`: the run
    // loaded its config and registry state under `exe_path`, and `resolved`
    // only appends a missing `.exe` suffix. Naming `exe_path` keeps the
    // record's app state directory and config digest the ones this run used.
    //
    // A hermetic run (GLOSSARY: reads and persists no state tree) refuses
    // the per-app-state fallback for its record: the destination variable
    // must name the record's place, or the helper fails the run on that
    // refusal naming the variable (issue #50).
    let record_destination = if hermetic {
        run_record::require_explicit_destination().ok_or(Run32Error::NoRunRecordDestination)?
    } else {
        run_record::route_destination(&rine_types::config::app_dir(exe_path))
    };
    stage_run_provenance(
        exe_path,
        &parsed,
        record_destination,
        &app_config,
        &config_file,
    );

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

    info!(
        exe = %resolved.display(),
        arg_count = exe_args.len(),
        known_dlls = registry.known_dlls().len(),
        "validated 32-bit executable"
    );

    init_version_from_config(app_config.windows_version);

    let image = memory::LoadedImage::load(&parsed)?;
    run_record::stage_mapped_image(run_record::LoadedRun {
        actual_base: image.base().to_string(),
        size: image.size() as u64,
        relocation_delta: image.relocation_delta(),
    });

    // Publish the main image's handle where the kernel32 plugin's loader
    // can read it: GetModuleHandle(NULL) answers the helper's own mapping,
    // which the plugin never sees (issue #17). The loader always owns the
    // value, so it overwrites anything the dispatching runtime inherited.
    // SAFETY: still single-threaded before PE entry.
    unsafe { std::env::set_var("RINE_MAIN_IMAGE_BASE", image.base().as_usize().to_string()) };
    // ... and the mapped size beside it: `GetModuleHandleExW` answers an
    // address only when the launcher's base and this size both bound it
    // (issue #18).
    unsafe { std::env::set_var("RINE_MAIN_IMAGE_SIZE", image.size().to_string()) };
    // ... and the file it came from. A re-patch pass reads the import
    // directory and section records from that file, because the mapped
    // copy's import lookup table disappears once its slots bind (issue #62).
    unsafe { std::env::set_var("RINE_MAIN_IMAGE_PATH", resolved.to_string_lossy().as_ref()) };
    dev_emit!(dev_bridge, pe_loaded_event(&resolved, &parsed, &image));

    // Issue #103 (roadmap R11d): the helper read the guest's headers at map
    // time, so it computes the mapped image's *field map* beside the parse
    // it already performed — the `{name, offset, size}` descriptors, the
    // x86 layout's own offsets and widths, since the loader parsed a PE32.
    // The `PE Image` region row joins the helper's provider store, where
    // the exit-time snapshot reads its bytes, and rides the alloc traffic
    // to the launcher, whose live region table folds it beside its own.
    let field_map = rine_runtime_core::pe::field_map::image_field_map(&parsed.pe, parsed.format);
    dev_emit!(
        dev_bridge,
        rine_channel::DevEvent::MemoryAllocated {
            address: image.base().as_usize() as u64,
            size: image.size() as u64,
            source: "PE Image".to_owned(),
            region: None,
            field_map: field_map.clone(),
        }
    );
    rine_dev_bridge::track_alloc(
        image.base().as_usize() as u64,
        image.size() as u64,
        "PE Image",
        None,
        field_map,
    );

    let report = match resolver::resolve_imports(&image, &parsed.pe, parsed.format, &registry) {
        Ok(report) => report,
        Err(ResolverError::UnimplementedImports { imports, report }) => {
            emit_registry_metrics(&registry);
            dev_emit!(dev_bridge, imports_resolved_event(&report));
            return Err(Run32Error::Resolver(ResolverError::UnimplementedImports {
                imports,
                report,
            }));
        }
        Err(e) => return Err(Run32Error::Resolver(e)),
    };
    info!(
        resolved = report.total_resolved,
        stubbed = report.total_stubbed,
        "imports resolved"
    );

    // The delay-import directory binds at this same load: the helper runtime
    // parses the directory itself and fills its IAT slots before entry, so
    // the guest's first call reads a function address, not the delay-load
    // helper stub the exe would carry on Windows (issue #22). The delay DLLs
    // join the ordinary imports in the resolution summary.
    let delay_report =
        resolver::resolve_delay_imports(&image, &parsed.pe, parsed.format, &registry)
            .map_err(Run32Error::Resolver)?;
    let mut report = report;
    report.merge(delay_report);

    dev_emit!(dev_bridge, imports_resolved_event(&report));
    emit_registry_metrics(&registry);

    image.protect(&parsed.pe)?;

    unsafe { init_teb_for_pe32(dev_bridge.as_ref()).map_err(|_| Run32Error::TebInit)? };

    // Emit synthetic primary-thread lifecycle telemetry for apps that never
    // call CreateThread but still run on an implicit main thread.
    let main_tid = current_thread_id();
    let main_entry = image.base().as_usize() as u64 + parsed.pe.entry as u64;
    rine_types::dev_notify!(on_thread_created(-2, main_tid, main_entry));

    // The run's hang budget (issue #53) arms at this exec seam, exactly as
    // the launcher arms it: the budget arrives in the same config file the
    // launcher forwarded (or the per-app config it read), and an x86 guest
    // stopped on its budget leaves through the helper's failure exit, the
    // way the launcher propagates that code.
    let hang_budget =
        rine_types::hang_budget::HangBudget::arm(app_config.runtime.hang_budget_secs, |secs| {
            eprintln!("{}", rine_types::hang_budget::stop_diagnostic(secs));
            std::process::exit(rine_types::hang_budget::LAUNCHER_FAILURE_EXIT_CODE);
        });
    let exit_code = rine_common_kernel32::process::run_with_unhandled_exception_filter(|| {
        entry::execute(&image, &parsed)
    })?;
    if let Some(budget) = hang_budget {
        budget.cancel();
    }
    rine_types::dev_notify!(on_thread_exited(main_tid, exit_code as u32));
    // ProcessExited + channel close live here for guests that return from
    // their entry point.  The exit()-style guest is covered by the
    // `on_process_exiting` hook, which reaches this bridge through the
    // provider hook install.
    if let Some(bridge) = &dev_bridge {
        dev_emit!(Some(bridge), DevEvent::ProcessExited { exit_code });
        bridge.shutdown();
    }
    Ok(exit_code)
}

/// Stages the provenance this runtime stamps: what build ran, what bytes
/// executed, and what configuration identity the run consumed. The loader has
/// not mapped yet; [`run_record::stage_mapped_image`] fills `loaded` in when
/// the map lands, and a run that fails before then keeps it null.
///
/// Owner: the x86 helper runtime, in the process that loaded the guest image.
/// The record writes once, at the exit call that ends the run, under the same
/// schema the launcher stages (issue #13).
fn stage_run_provenance(
    exe_path: &Path,
    parsed: &ParsedPe,
    destination: run_record::Destination,
    app_config: &AppConfig,
    config_file: &Path,
) {
    run_record::stage_run_record(
        run_record::RunRecord {
            rine: run_record::RineBuild {
                version: CRATE_VERSION.to_owned(),
                build_hash: BUILD_REVISION.to_owned(),
                // The i686 triple names this runtime as the one that served
                // the run, which is what a consumer of a mixed-arch capture
                // lane reads it for.
                host_triple: HOST_TRIPLE.to_owned(),
            },
            guest: run_record::GuestRun {
                path: exe_path.display().to_string(),
                // The digest covers the bytes the loader read, not a path: a
                // renamed guest is the same guest.
                sha256: run_record::sha256_hex(parsed.file_bytes()),
                // This helper loads i386 images only — `NotPe32` answers a
                // machine it cannot load — and COFF names 0x014c `i386`.
                machine: "i386".to_owned(),
            },
            // The identity names the file the run actually read: the
            // forwarded `--config` file when the launcher named one
            // (issue #49).
            config: run_record::config_identity(config_file, app_config),
            loaded: None,
        },
        destination,
    );
}

fn init_version_from_config(ver: WindowsVersion) {
    let (major, minor, build) = ver.version_triple();

    let (sp_major, sp_minor, csd) = match ver {
        WindowsVersion::WinXP => (3, 0, "Service Pack 3"),
        WindowsVersion::Win7 => (1, 0, "Service Pack 1"),
        WindowsVersion::Win10 | WindowsVersion::Win11 => (0, 0, ""),
    };

    set_version(VersionInfo {
        major,
        minor,
        build,
        service_pack_major: sp_major,
        service_pack_minor: sp_minor,
        csd_version: csd.into(),
    });
}

// The fake TEB/PEB install site's block sizes and the x86 layout's own
// offset constants (issue #103, roadmap R11d): the same constants that
// spell the install site's writes also spell the fake TEB's field map,
// each field sized to the x86 pointer width (`u32`) the site writes.
const TEB_SIZE: usize = 0x1000;
const PEB_SIZE: usize = 0x1000;
const TEB_STACK_BASE: usize = 0x04;
const TEB_STACK_LIMIT: usize = 0x08;
const TEB_SELF: usize = 0x18;
const TEB_PEB: usize = 0x30;

/// The fake TEB's *field map* (issue #103, roadmap R11d): the four fields
/// the install site writes, each one x86 pointer wide, offsets region-
/// relative beside the TEB base. The zeroed PEB block keeps a region row
/// beside them but no map — the site writes no field there.
fn fake_teb_field_map() -> Vec<rine_types::dev_hooks::FieldMapDescriptor> {
    let pointer_width = core::mem::size_of::<u32>() as u64;
    [
        ("StackBase", TEB_STACK_BASE),
        ("StackLimit", TEB_STACK_LIMIT),
        ("SelfPointer", TEB_SELF),
        ("PebPointer", TEB_PEB),
    ]
    .map(|(name, offset)| rine_types::dev_hooks::FieldMapDescriptor {
        name: name.to_owned(),
        offset: offset as u64,
        size: pointer_width,
    })
    .to_vec()
}

unsafe fn init_teb_for_pe32(dev_bridge: Option<&DevBridge>) -> Result<(), ()> {
    // Allocate a fake TEB and PEB for CRT reads during startup.
    let teb_layout = std::alloc::Layout::from_size_align(TEB_SIZE, 16).map_err(|_| ())?;
    let peb_layout = std::alloc::Layout::from_size_align(PEB_SIZE, 16).map_err(|_| ())?;

    let teb = unsafe { std::alloc::alloc_zeroed(teb_layout) };
    if teb.is_null() {
        return Err(());
    }

    let peb = unsafe { std::alloc::alloc_zeroed(peb_layout) };
    if peb.is_null() {
        return Err(());
    }

    #[cfg(target_arch = "x86")]
    {
        let stack_base: u32;
        unsafe {
            core::arch::asm!("mov {}, esp", out(reg) stack_base);
        }
        let stack_base = stack_base.saturating_add(0x100000) & !0xFFF;
        let stack_limit = stack_base.saturating_sub(0x200000);

        unsafe {
            std::ptr::write(teb.add(TEB_STACK_BASE) as *mut u32, stack_base);
            std::ptr::write(teb.add(TEB_STACK_LIMIT) as *mut u32, stack_limit);
            std::ptr::write(teb.add(TEB_SELF) as *mut u32, teb as u32);
            std::ptr::write(teb.add(TEB_PEB) as *mut u32, peb as u32);
        }

        let mut user_desc = UserDesc {
            entry_number: u32::MAX,
            base_addr: teb as u32,
            limit: 0xFFFFF,
            flags: USER_DESC_SEG_32BIT | USER_DESC_LIMIT_IN_PAGES | USER_DESC_USEABLE,
        };

        let ret = unsafe {
            libc::syscall(
                libc::SYS_set_thread_area,
                &mut user_desc as *mut UserDesc as *mut libc::c_void,
            )
        };
        if ret != 0 {
            return Err(());
        }

        let selector = ((user_desc.entry_number << 3) | 0x3) as u16;
        unsafe {
            core::arch::asm!("mov fs, ax", in("ax") selector, options(nostack, preserves_flags));
        }

        // Issue #77 (roadmap R8f): the fake TEB/PEB query answers the scalars
        // of the blocks this install site just installed — the bases the
        // guest's segment-based reads land on. The helper process records
        // them beside its own provider store, where its bridge answers.
        rine_dev_bridge::track_fake_blocks(teb as u64, peb as u64);

        // Issue #103 (roadmap R11d): the site grows `Fake TEB` and `Fake PEB`
        // region rows beside the record — the four fields written here ride
        // the TEB row at the x86 pointer width that wrote them — so the
        // blocks' bytes join the exit-time snapshot the helper's store
        // writes. The rows ride the alloc traffic to the launcher as well:
        // the relay keeps their layout on its own lane, so the launcher's
        // live region-map answer shows the helper's blocks beside its own.
        let field_map = fake_teb_field_map();
        rine_dev_bridge::track_alloc(
            teb as u64,
            TEB_SIZE as u64,
            "Fake TEB",
            None,
            field_map.clone(),
        );
        rine_dev_bridge::track_alloc(peb as u64, PEB_SIZE as u64, "Fake PEB", None, Vec::new());
        if let Some(bridge) = dev_bridge {
            bridge.send(&DevEvent::MemoryAllocated {
                address: teb as u64,
                size: TEB_SIZE as u64,
                source: "Fake TEB".to_owned(),
                region: None,
                field_map,
            });
            bridge.send(&DevEvent::MemoryAllocated {
                address: peb as u64,
                size: PEB_SIZE as u64,
                source: "Fake PEB".to_owned(),
                region: None,
                field_map: Vec::new(),
            });
        }

        return Ok(());
    }

    #[allow(unreachable_code)]
    Err(())
}

fn resolve_exe_path(path: &Path) -> PathBuf {
    if !path.exists() && path.extension().is_none() {
        path.with_extension("exe")
    } else {
        path.to_path_buf()
    }
}

fn ensure_pe32(path: &Path) -> Result<(), Run32Error> {
    let bytes = std::fs::read(path).map_err(|source| Run32Error::Io {
        source,
        path: path.to_path_buf(),
    })?;

    let pe = match Object::parse(&bytes).map_err(|source| Run32Error::Parse {
        source,
        path: path.to_path_buf(),
    })? {
        Object::PE(pe) => pe,
        _ => {
            return Err(Run32Error::NotPe {
                path: path.to_path_buf(),
            });
        }
    };

    let machine = pe.header.coff_header.machine;
    if machine != IMAGE_FILE_MACHINE_I386 {
        return Err(Run32Error::NotPe32 {
            path: path.to_path_buf(),
            machine,
        });
    }

    Ok(())
}

fn show_config(exe_path: &Path) -> ExitCode {
    let cfg = match rine_types::config::load_config(exe_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };

    let path = rine_types::config::config_path(exe_path);
    if !path.exists()
        && let Err(e) = rine_types::config::save_config(exe_path, &cfg)
    {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }

    let abs_exe = exe_path
        .canonicalize()
        .unwrap_or_else(|_| exe_path.to_path_buf());

    let config_bin = std::env::current_exe()
        .ok()
        .and_then(|p| {
            let sibling = p.with_file_name("rine-config");
            sibling.is_file().then_some(sibling)
        })
        .unwrap_or_else(|| PathBuf::from("rine-config"));

    info!(
        "launching {} for {}",
        config_bin.display(),
        abs_exe.display()
    );

    match std::process::Command::new(&config_bin)
        .arg(abs_exe.as_os_str())
        .spawn()
    {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!(
                "failed to launch rine-config ({}): {e}\n\
                 hint: make sure rine-config is built (`cargo build -p rine-config`)",
                config_bin.display()
            );
            ExitCode::FAILURE
        }
    }
}

fn apply_dialog_policy_env(cfg: &AppConfig) {
    let desktop = detect_desktop();
    let native_backend = resolve_native_backend(cfg.dialogs.native_backend, desktop);
    let windows_theme = resolve_emulated_theme(cfg.windows_version);

    set_var_if_absent("RINE_DIALOG_THEME", dialog_theme_env(cfg.dialogs.theme));
    set_var_if_absent(
        "RINE_DIALOG_NATIVE_BACKEND",
        native_backend_env(native_backend),
    );
    set_var_if_absent(
        "RINE_DIALOG_EMULATED_THEME",
        windows_theme_env(windows_theme),
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DesktopEnvironment {
    Gnome,
    Kde,
    Other,
}

fn detect_desktop() -> DesktopEnvironment {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
        .or_else(|_| std::env::var("DESKTOP_SESSION"))
        .unwrap_or_default()
        .to_ascii_lowercase();

    if desktop.contains("gnome") {
        return DesktopEnvironment::Gnome;
    }
    if desktop.contains("kde") || std::env::var_os("KDE_FULL_SESSION").is_some() {
        return DesktopEnvironment::Kde;
    }
    DesktopEnvironment::Other
}

fn resolve_native_backend(
    backend: NativeDialogBackend,
    desktop: DesktopEnvironment,
) -> NativeDialogBackend {
    match backend {
        NativeDialogBackend::Auto => match desktop {
            DesktopEnvironment::Gnome | DesktopEnvironment::Kde | DesktopEnvironment::Other => {
                NativeDialogBackend::Portal
            }
        },
        explicit => explicit,
    }
}

fn resolve_emulated_theme(windows_version: WindowsVersion) -> EmulatedDialogTheme {
    match windows_version {
        WindowsVersion::WinXP => EmulatedDialogTheme::Xp,
        WindowsVersion::Win7 => EmulatedDialogTheme::Win7,
        WindowsVersion::Win10 => EmulatedDialogTheme::Win10,
        WindowsVersion::Win11 => EmulatedDialogTheme::Win11,
    }
}

fn dialog_theme_env(theme: DialogTheme) -> &'static str {
    match theme {
        DialogTheme::Native => "native",
        DialogTheme::Windows => "windows",
    }
}

fn native_backend_env(backend: NativeDialogBackend) -> &'static str {
    match backend {
        NativeDialogBackend::Auto => "auto",
        NativeDialogBackend::Portal => "portal",
        NativeDialogBackend::Gtk => "gtk",
        NativeDialogBackend::Kde => "kde",
    }
}

fn windows_theme_env(theme: EmulatedDialogTheme) -> &'static str {
    match theme {
        EmulatedDialogTheme::Auto => "auto",
        EmulatedDialogTheme::Xp => "xp",
        EmulatedDialogTheme::Win7 => "win7",
        EmulatedDialogTheme::Win10 => "win10",
        EmulatedDialogTheme::WindowsVersion => "windows_version",
        EmulatedDialogTheme::Win11 => "win11",
    }
}

fn set_var_if_absent(key: &str, value: &str) {
    if std::env::var_os(key).is_none() {
        // SAFETY: invoked before PE execution while runtime is single-threaded.
        unsafe { std::env::set_var(key, value) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fake_teb_field_map_pins_the_written_fields_to_the_x86_layout() {
        // Issue #103 (roadmap R11d): the descriptors spell the four fields
        // the install site writes, each one x86 pointer wide — the x86
        // spelling of StackBase 0x04, StackLimit 0x08, the self-pointer at
        // 0x18, and the PEB pointer at 0x30.
        assert_eq!(
            fake_teb_field_map()
                .iter()
                .map(|field| (field.name.as_str(), field.offset, field.size))
                .collect::<Vec<_>>(),
            vec![
                ("StackBase", 0x04u64, 4u64),
                ("StackLimit", 0x08u64, 4u64),
                ("SelfPointer", 0x18u64, 4u64),
                ("PebPointer", 0x30u64, 4u64),
            ],
            "the four written fields, each one pointer wide, in layout order"
        );
    }
}
