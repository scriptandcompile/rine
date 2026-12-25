use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, OsStr};
use std::panic::{UnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use rine_dlls::{DllRegistry, LookupResult, WinApiFunc};
use rine_runtime_core::loader::memory::LoadedImage;
use rine_runtime_core::loader::resolver::{self, ImportedFunction};
use rine_runtime_core::pe::exports::{self, ExportEntry};
use rine_runtime_core::pe::parser::{ParsedPe, PeFormat};
use rine_types::errors::{
    BOOL, ERROR_BAD_FORMAT, ERROR_CALL_NOT_IMPLEMENTED, ERROR_INVALID_HANDLE,
    ERROR_INVALID_PARAMETER, ERROR_MOD_NOT_FOUND, ERROR_PROC_NOT_FOUND,
};
use rine_types::handles::{
    HANDLE, HandleEntry, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, handle_table,
};
use rine_types::os::{ProcessInformation, StartupInfoA, StartupInfoW};
use rine_types::threading::{ProcessWaitable, STILL_ACTIVE};

use tracing::{debug, info, warn};

/// Cached command-line strings, built once from the guest's own argv.
pub struct CmdLineCache {
    pub ansi: CString,
    pub wide: Vec<u16>,
}

impl CmdLineCache {
    fn build() -> Self {
        // Reconstruct a single command-line string from argv, quoting args
        // that contain spaces (matches Windows convention loosely).
        let args: Vec<String> = rine_types::guest_argv::guest_argv();
        let joined = args
            .iter()
            .map(|a| {
                if a.contains(' ') {
                    format!("\"{a}\"")
                } else {
                    a.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" ");

        let ansi = CString::new(joined.clone()).unwrap_or_default();
        let mut wide: Vec<u16> = joined.encode_utf16().collect();
        wide.push(0); // null-terminate

        CmdLineCache { ansi, wide }
    }
}

// Owner: the process module's command-line cache, the `GetCommandLine*`
// pair. Addresses no handle space: cached strings. The run's session state
// bundle owns the cache (issue #92, roadmap R10e); see [`cached_cmd_line`].
// Owner: the guest's `SetUnhandledExceptionFilter` cell, the chain hook for
// this process's one fault dispatcher. Stays process-wide: one dispatcher
// per process carries the harness crash path (the exit-133 contract); the
// slot holds one function address, no handle space.
static UNHANDLED_EXCEPTION_FILTER: AtomicUsize = AtomicUsize::new(0);
// Owner: the fault dispatcher's install guard, pairing with the claim
// beside it. Stays process-wide with the single dispatcher.
static FAULT_HANDLER_GUARD: Mutex<()> = Mutex::new(());

const UNHANDLED_EXCEPTION_FILTER_ENV: &[u8] = b"RINE_UNHANDLED_EXCEPTION_FILTER_PTR\0";
const STARTF_USESHOWWINDOW: u32 = 0x0000_0001;
const STARTF_USESTDHANDLES: u32 = 0x0000_0100;
const SW_SHOWNORMAL: u16 = 1;

const FATAL_SIGNALS: [i32; 6] = [
    libc::SIGSEGV,
    libc::SIGBUS,
    libc::SIGILL,
    libc::SIGFPE,
    libc::SIGABRT,
    libc::SIGTRAP,
];

// The last-error value lives in [`rine_types::last_error`] so that every DLL
// image — this one, user32, gdi32 — reports the failure the guest sees
// (issue #5).

pub fn cached_cmd_line() -> &'static CmdLineCache {
    rine_types::session_state::state_cell(CmdLineCache::build)
}

/// Get startup information for the current process (ANSI).
///
/// # Arguments
/// * `startup_info` - Pointer to a `STARTUPINFOA` structure to receive startup
///   information.
///
/// # Safety
/// `startup_info` must be null or point to writable memory for one
/// `StartupInfoA` value.
///
/// # Return
/// This function does not return a value.
///
/// # Notes
/// The structure is zero-initialized and `cb` is set to the structure size.
/// Standard input/output/error handles are populated when available and
/// `STARTF_USESTDHANDLES` is set.
/// Additional startup semantics (desktop/title/show-window propagation) are not
/// currently modeled.
pub unsafe fn get_startup_info_a(startup_info: *mut StartupInfoA) {
    if startup_info.is_null() {
        return;
    }

    let std_input = unsafe { crate::console::get_std_handle(STD_INPUT_HANDLE) };
    let std_output = unsafe { crate::console::get_std_handle(STD_OUTPUT_HANDLE) };
    let std_error = unsafe { crate::console::get_std_handle(STD_ERROR_HANDLE) };

    unsafe {
        std::ptr::write_bytes(startup_info, 0, 1);
        (*startup_info).cb = std::mem::size_of::<StartupInfoA>() as u32;
        // Give WinMain-compatible startup code a visible default nCmdShow.
        (*startup_info).flags |= STARTF_USESHOWWINDOW;
        (*startup_info).show_window = SW_SHOWNORMAL;

        if std_input.is_valid() && std_output.is_valid() && std_error.is_valid() {
            (*startup_info).flags |= STARTF_USESTDHANDLES;
            (*startup_info).std_input = std_input;
            (*startup_info).std_output = std_output;
            (*startup_info).std_error = std_error;
        }
    }
}

/// Get startup information for the current process (wide).
///
/// # Arguments
/// * `startup_info` - Pointer to a `STARTUPINFOW` structure to receive startup
///   information.
///
/// # Safety
/// `startup_info` must be null or point to writable memory for one
/// `StartupInfoW` value.
///
/// # Return
/// This function does not return a value.
///
/// # Notes
/// The structure is zero-initialized and `cb` is set to the structure size.
/// Standard input/output/error handles are populated when available and
/// `STARTF_USESTDHANDLES` is set.
/// Additional startup semantics (desktop/title/show-window propagation) are not
/// currently modeled.
pub unsafe fn get_startup_info_w(startup_info: *mut StartupInfoW) {
    if startup_info.is_null() {
        return;
    }

    let std_input = unsafe { crate::console::get_std_handle(STD_INPUT_HANDLE) };
    let std_output = unsafe { crate::console::get_std_handle(STD_OUTPUT_HANDLE) };
    let std_error = unsafe { crate::console::get_std_handle(STD_ERROR_HANDLE) };

    unsafe {
        std::ptr::write_bytes(startup_info, 0, 1);
        (*startup_info).cb = std::mem::size_of::<StartupInfoW>() as u32;
        // Give WinMain-compatible startup code a visible default nCmdShow.
        (*startup_info).flags |= STARTF_USESHOWWINDOW;
        (*startup_info).show_window = SW_SHOWNORMAL;

        if std_input.is_valid() && std_output.is_valid() && std_error.is_valid() {
            (*startup_info).flags |= STARTF_USESTDHANDLES;
            (*startup_info).std_input = std_input;
            (*startup_info).std_output = std_output;
            (*startup_info).std_error = std_error;
        }
    }
}

/// Create a child process.
///
/// # Arguments
/// - `exe_path`: the executable path to run (first arg).
/// - `args`: additional command-line arguments (excluding the executable).
/// - `env`: optional environment variables (None to inherit from parent).
/// - `proc_info`: output parameter for process information (can be null).
///
/// # Safety
/// `proc_info` must be null or point to valid memory for a ProcessInformation struct.
/// The caller must ensure that the returned process and thread handles are eventually closed.
///
/// # Returns
/// BOOL::TRUE on success, BOOL::FALSE on failure (e.g. if the executable is not found or fails to launch).
///
/// # Notes
/// This implementation is intentionally incomplete in a few areas:
/// - It does not model Windows `SECURITY_ATTRIBUTES` for process/thread objects.
/// - Handle inheritance controls are not implemented (`_inherit_handles` is ignored).
/// - `dwCreationFlags` behavior is not implemented (for example: suspended start,
///   process group/new console behavior, priority/debug flags).
/// - `STARTUPINFOA/W` semantics are not implemented (for example std handle
///   routing, show-window flags, desktop/title fields).
/// - `lpCurrentDirectory` is ignored.
/// - The returned "thread handle" is a process waitable placeholder and not a
///   distinct primary-thread object/ID.
/// - It launches through the host `rine` runtime path rather than executing a
///   native Windows image directly.
/// - It does not currently map all failure modes to precise Win32
///   `GetLastError` values.
pub unsafe fn create_process(
    exe_path: &str,
    args: &[String],
    env: Option<HashMap<String, String>>,
    proc_info: *mut ProcessInformation,
) -> BOOL {
    if exe_path.is_empty() {
        warn!("CreateProcess: empty executable path");
        return BOOL::FALSE;
    }

    let rine = rine_exe();
    debug!(rine = %rine.display(), exe = exe_path, ?args, "CreateProcess → spawning child");

    let mut cmd = Command::new(&rine);
    cmd.arg(exe_path);
    if !args.is_empty() {
        cmd.args(args);
    }

    if let Some(ref env) = env {
        cmd.env_clear();
        for (k, v) in env {
            cmd.env(OsStr::new(k), OsStr::new(v));
        }
        // Pass through essential Linux env vars if not already set.
        for key in &["PATH", "HOME", "USER", "LANG", "TERM", "DISPLAY"] {
            if !env.contains_key(*key)
                && let Ok(val) = std::env::var(key)
            {
                cmd.env(key, val);
            }
        }
    }

    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            warn!(error = %e, "CreateProcess: spawn failed");
            return BOOL::FALSE;
        }
    };

    let pid = child.id();
    let exit_code = Arc::new(AtomicU32::new(STILL_ACTIVE));
    let completed = Arc::new((Mutex::new(false), Condvar::new()));

    let waitable = ProcessWaitable {
        exit_code: exit_code.clone(),
        completed: completed.clone(),
        pid,
    };

    // Waiter thread to reap the child.
    {
        let exit_code = exit_code.clone();
        let completed = completed.clone();
        std::thread::spawn(move || {
            reap_child(child, exit_code, completed);
        });
    }

    let proc_handle = handle_table().insert(HandleEntry::Process(waitable.clone()));
    let thread_handle = handle_table().insert(HandleEntry::Process(waitable));

    rine_types::dev_notify!(on_handle_created(
        proc_handle.as_raw() as i64,
        "Process",
        &format!("pid={pid}, exe={exe_path}")
    ));
    rine_types::dev_notify!(on_handle_created(
        thread_handle.as_raw() as i64,
        "Process",
        &format!("pid={pid}, primary thread handle")
    ));

    if !proc_info.is_null() {
        unsafe {
            (*proc_info).process = proc_handle;
            (*proc_info).thread = thread_handle;
            (*proc_info).process_id = pid;
            (*proc_info).thread_id = pid; // no separate thread id
        }
    }

    debug!(pid, proc_handle = ?proc_handle, "child process created");
    BOOL::TRUE
}

/// Gets the process ID of the calling process.
///
/// # Returns
/// The process ID of the calling process.
/// This value is a non-negative integer that uniquely identifies the process within the system.
/// The process ID can be used in various API calls that require a process identifier, such as
/// `OpenProcess` or `WaitForSingleObject`.
///
/// # Note
/// Process IDs can be reused by the system after a process terminates, so they should not
/// be assumed to be unique over time.
pub fn get_current_process_id() -> u32 {
    std::process::id()
}

/// Find the path to the running `rine` binary.
pub fn rine_exe() -> std::path::PathBuf {
    std::env::current_exe().unwrap_or_else(|_| "rine".into())
}

/// Wait for a child to exit and store the result.
///
/// # Arguments
/// * `child` - The child process to wait on. This should be a `std::process::Child` representing the spawned process.
/// * `exit_code` - An `Arc<AtomicU32>` where the exit code of the child process will be stored once it exits.
///   The exit code will be set to the actual exit code of the child process if it terminates normally,
///   or 1 if there is an error while waiting for the child process.
/// * `completed` - An `Arc<(Mutex<bool>, Condvar)>` used to signal when the child process has exited and the exit code has been stored.
///   The mutex protects a boolean flag indicating whether the child process has completed, and the condition variable is used to
///   notify any waiting threads that the child process has exited and the exit code is available.
///
/// # Notes
/// This function will block until the child process exits.
/// It should be run in a separate thread to avoid blocking the main thread of execution.
pub fn reap_child(
    mut child: std::process::Child,
    exit_code: Arc<AtomicU32>,
    completed: Arc<(Mutex<bool>, Condvar)>,
) {
    let pid = child.id();
    let code = match child.wait() {
        Ok(s) => s.code().unwrap_or(1) as u32,
        Err(e) => {
            warn!(error = %e, "failed to reap child process");
            1
        }
    };
    exit_code.store(code, Ordering::Release);
    // The state provider's children rows carry the child's host pid from the
    // CreateProcess handle traffic: this names the same pid beside the exit
    // code, so the fold stamps the rows as soon as the child has one
    // (issue #75, roadmap R8d).
    rine_types::dev_notify!(on_child_exited(pid, code));
    let (lock, cvar) = &*completed;
    let mut done = lock.lock().unwrap();
    *done = true;
    cvar.notify_all();
}

/// A DLL module the process holds: one the loader mapped into the guest's
/// address space, or one an implemented DLL plugin already carries in the
/// process.
pub struct MappedModule {
    /// The module's guest-visible image base: the value Win32 hands back as
    /// an `HMODULE`, and the address the guest reads exports at. A
    /// plugin-backed module has no image base — its handle is a marker
    /// address no PE image stands at (see [`plugin_module_handle`]).
    pub base: usize,
    /// Size of the mapped region in bytes; zero for a plugin-backed module,
    /// which has no mapped region.
    pub size: usize,
    /// Module name, lowercased (Windows module names are case-insensitive)
    /// and extension-qualified like the name the guest passed.
    pub name: String,
    /// LoadLibrary's reference count: every successful load of the module
    /// names shares this record, and `FreeLibrary` decrements one of its
    /// references at a time, detaching and dropping the record at zero.
    pub reference_count: usize,
    /// True when the module is answered from its DLL plugin's export table
    /// rather than a mapped image: `GetProcAddress` reads the registry, not
    /// an image base, and the loader never mapped, protected, or ran
    /// `DllMain` on anything for it.
    pub plugin_backed: bool,
    /// The image's entry-point RVA as the loader read it — `DllMain`'s
    /// address in `base` units — the address the attach and, for a module a
    /// zero-flag load attached, the detach notification both call.
    pub entry_rva: u32,
    /// `Some` only when the module reached the process by a zero-flag load,
    /// which runs the attach notification: the matching detach, at the last
    /// reference, calls the same entry through the same callout. `None`
    /// answers that no notification runs: a plugin-backed module has no
    /// entry to call, and a `DONT_RESOLVE_DLL_REFERENCES` mapping answers
    /// neither attach nor detach.
    pub format: Option<PeFormat>,
    /// The mapping the record owns, when this loader mapped the module; a
    /// plugin-backed module has none. Dropping the record at `FreeLibrary`'s
    /// last reference drops `LoadedImage` with it, which unmaps the image —
    /// after the detach notification ran inside it.
    pub image: Option<LoadedImage>,
    /// The file-parsed metadata the loader read at this module's load: the
    /// import directory and section records a re-patch pass reads to find
    /// the slots it is rewriting (issue #62). A module whose mapping no
    /// loader parsed (a unit test's fabricated table record) has none.
    pub parsed_pe: Option<Arc<ParsedPe>>,
}

/// The table of DLL modules the run's loader mapped, answered through
/// `module_table` from the run's session state bundle.
///
/// # Handle space
///
/// Module handles form a handle space whose records this table keeps. Its
/// base: handles are guest-visible image base addresses, allocated by the
/// loader's image mapping — Win32's `HMODULE` contract is the module's base
/// address, so unlike most rine handle spaces the handle value is the
/// allocation's address, not a counter id. A plugin-backed module has no
/// image: its handle is the address of a leaked copy of its name (see
/// [`plugin_module_handle`]), an allocation no guest image or host shared
/// object can collide with. Its owner: the loader, which maps the module,
/// registers it here, and owns the mapping through the record: `FreeLibrary`
/// drops both once the module's last load reference has run its detach
/// notification (issue #19).
///
/// The rows live in the run's session state bundle (issue #88, roadmap
/// R10b); the fallback where no host accessor resolves is spelled out in
/// [`rine_types::session_state::state_cell`]. The session lanes name the
/// rows through this table to pin what a run answers.
pub fn module_table() -> &'static Mutex<Vec<MappedModule>> {
    rine_types::session_state::state_cell(|| Mutex::new(Vec::new()))
}

/// The name the module table keys on: file name portion, lowercased, with
/// the extension the guest left off restored the way the loader appends it.
fn module_name(file_name: &str) -> String {
    let path = Path::new(file_name);
    let mut name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| file_name.to_string());
    if path.extension().is_none() {
        name.push_str(".dll");
    }
    name.make_ascii_lowercase();
    name
}

const DONT_RESOLVE_DLL_REFERENCES: u32 = 0x0000_0001;

/// `GetModuleHandleExW`'s `GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS`: the
/// query names an address, not a module name, and the answer is the module
/// that address belongs to.
pub const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 0x0000_0004;

/// `GetModuleHandleExW`'s `GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT`:
/// the query takes no reference. No rine module lookup does: the reference
/// count is exactly the loads a module has answered under, and
/// `FreeLibrary` decrements them one at a time (issue #19 pins this).
pub const GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT: u32 = 0x0000_0002;

/// `GetModuleHandleExW`'s `GET_MODULE_HANDLE_EX_FLAG_PIN`: pinning has no
/// effect in rine, because unloading stays rine's decision and no guest can
/// force one.
pub const GET_MODULE_HANDLE_EX_FLAG_PIN: u32 = 0x0000_0001;

/// True when every bit `flags` sets names behavior rine's
/// `GetModuleHandleExW` implements; false, with `ERROR_INVALID_PARAMETER`
/// set, when `flags` carries a bit it does not.
pub fn module_handle_flags_supported(flags: u32) -> bool {
    const SUPPORTED: u32 = GET_MODULE_HANDLE_EX_FLAG_PIN
        | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT
        | GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS;
    if flags & !SUPPORTED != 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return false;
    }
    true
}

/// Recursion allowance for the preload of dependent DLLs: a chain deeper
/// than this is refused as missing. An import cycle shares the refusal;
/// rine does not yet track which chain each load is walking.
const LOAD_LIBRARY_MAX_DEPTH: usize = 16;

/// `DllMain`'s reason for the moment a module was just mapped by an
/// ordinary (zero-flag) load.
const DLL_PROCESS_ATTACH: u32 = 1;

/// `DllMain`'s reason for the moment `FreeLibrary`'s last reference drops
/// the module: Windows names it zero, and unlike the attach it runs from
/// inside the module's own image, just before the loader unmaps it.
const DLL_PROCESS_DETACH: u32 = 0;

/// The bitness half of a DLL load: building and calling function pointers
/// belongs to the bitness crate that calls into this shared loader core,
/// because the common crate never transmutes function pointers itself.
/// Each plugin builds one for the ABIs its guests call through.
pub struct LoaderAbi {
    /// Wraps a guest-visible address in the function pointer the resolver
    /// writes into the DLL's import table.
    pub func_for_address: fn(usize) -> WinApiFunc,
    /// Runs a PE32+ DLL's entry point as its `DllMain`.
    pub call_pe32plus_dllmain: fn(entry: usize, module_base: usize, reason: u32),
    /// Runs a PE32 DLL's entry point as its `DllMain`.
    pub call_pe32_dllmain: fn(entry: usize, module_base: usize, reason: u32),
}

/// The kernel32 plugin's view of the DLL registry: its own exports, as
/// providers of the DLL names the plugin covers. The launcher registered
/// this shared object when it dlopen'd the plugin at startup. Now the
/// plugin asks the dynamic linker which file hosts its code, and registers
/// that file as a dynamic provider: guest DLL imports of the provided
/// names then resolve to the plugin's own exports.
// Owner: the loader, which registers plugin-backed DLLs and answers
// guest imports from them; the plugin DLL handles name the module
// table's handle space. The rows ride the run's session state bundle
// (issue #88, roadmap R10b): the installed bundle's rows while a session
// owns the run, and this image's private bundle's rows where none is
// installed — unit tests, statically linked tools, and the x86 helper's
// provider images keep today's process-static behavior.
fn dll_plugins() -> &'static DllRegistry {
    dll_plugins_cell().registry.get_or_init(build_dll_plugins)
}

/// The run's plugin image registry and the install-count baseline the
/// re-patch pass compares against ride one cell: the registry is built
/// at the first consult, and the counter is that registry's baseline
/// from the build.
#[derive(Default)]
struct DllPluginsCell {
    registry: OnceLock<DllRegistry>,
    repatched_installs: AtomicUsize,
}

/// The run's plugin image registry cell, answered from the session state
/// bundle (issue #88, roadmap R10b).
fn dll_plugins_cell() -> &'static DllPluginsCell {
    rine_types::session_state::state_cell(DllPluginsCell::default)
}

fn build_dll_plugins() -> DllRegistry {
    let mut registry = DllRegistry::new_lazy();
    // The launcher installs the run's config-file providers into this image
    // when it opens the plugin (issue #59). Providers the run's search order
    // leaves unnamed stack under the built-ins beside them; the gated
    // providers win the slots they name. A guest's runtime `GetProcAddress`
    // and `LoadLibrary` now answer the same providers, and their per-export
    // override entries, that the launcher's loader bound into the import
    // table.
    let dll_providers = rine_types::dll_providers::installed_dll_provider_config();
    if let Some(config) = dll_providers {
        // A DLL the run's config file forces to stub answers the fallback
        // stub in this image too: neither this image's provider libraries
        // nor a built-in plugin supplies its slots, and a call into the
        // slot obeys the disposition the config file's runtime section
        // names (issue #61).
        registry.apply_force_stub(config);
        registry.register_extending_config_providers(config);
    }
    // One plugin image sits beside this crate today, and it is the kernel32
    // one; a second plugin would carry its own names through a sibling
    // registry like this one.
    if let Some(path) = plugin_library_path() {
        registry.register_dynamic_provider_library(&["kernel32.dll"], path.clone());

        // A zero-flag load maps fixture DLLs whose own imports the plugin
        // resolves through the launcher's DLL plugins (msvcrt's mem
        // functions among them). The plugin registers the sibling files
        // that live beside it, naming each after its crate:
        // `librine64_msvcrt.so` answers `msvcrt.dll`.
        let prefix = plugin_prefix(&path).unwrap_or_default();
        if let Some(dir) = path.parent()
            && let Ok(entries) = std::fs::read_dir(dir)
        {
            for entry in entries.flatten() {
                let file = entry.path();
                let Some(name) = file.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let Some(stem) = name
                    .strip_prefix(prefix.as_str())
                    .and_then(|rest| rest.strip_suffix(".so"))
                else {
                    continue;
                };
                if stem == "kernel32" {
                    continue;
                }
                let dll_name: &'static str = Box::leak(format!("{stem}.dll").into_boxed_str());
                registry.register_dynamic_provider_library(&[dll_name], file);
            }
        }
    }
    if let Some(config) = dll_providers {
        registry.register_stacking_config_providers(config);
    }
    // Providers the config file registered land in this image after the
    // launcher bound the guest's imports. Every image already bound — the
    // main exe the launcher resolved, and every module an earlier load
    // mapped — takes one more import pass with the providers this image
    // installed, so the guest's next call through a slot reaches the
    // provider that registered after the bind (issue #62).
    repatch_bound_images(&registry);
    // A provider the registry opens lazily on a later lookup installs after
    // this point; the baseline is the counter the next consult compares
    // against.
    dll_plugins_cell()
        .repatched_installs
        .store(registry.metrics().providers_installed, Ordering::Relaxed);
    registry
}

/// A provider the launcher never registered can still stand in this image:
/// the run's plugin directory names it, and the registry opens it on the
/// first lookup its DLL answers. When such an install landed since the last
/// pass, every bound image — the main exe and the modules the loader mapped
/// — takes one more import pass, so the guest's next call through a slot
/// the launcher bound lands on the late provider (issue #62).
///
/// The baseline counter sits in the run's plugin registry cell (issue #88,
/// roadmap R10b): a lazy provider opens on the first lookup that names its
/// DLL, and the count moves there, not at plugin-directory registration
/// (issue #62).
fn repatch_if_late_providers_arrived() {
    let cell = dll_plugins_cell();
    let registry = cell.registry.get_or_init(build_dll_plugins);
    let installed = registry.metrics().providers_installed;
    if installed == 0 || installed == cell.repatched_installs.load(Ordering::Relaxed) {
        return;
    }
    cell.repatched_installs.store(installed, Ordering::Relaxed);
    repatch_bound_images(registry);
}

/// Re-patch every image bound before the providers `registry` just installed
/// reached this image: the main exe the launcher mapped, and the module
/// images the loader mapped in an earlier `LoadLibrary`. The pass rewrites
/// every slot the fresh lookup answers, counting the same totals the
/// load-time pass counts.
///
/// An import whose lookup lands only on the fallback stub lands there, as it
/// would have at load time: the pass names those imports in the log and
/// still rewrites the other slots of every image (issue #62).
fn repatch_bound_images(registry: &DllRegistry) {
    // The main exe: the launcher owns its mapping and published its base,
    // size, and path for this pass. The plugin reads through a borrowed
    // handle, so dropping it never unmaps the launcher's image.
    let (base, size) = main_image_region();
    let main_path = std::env::var("RINE_MAIN_IMAGE_PATH")
        .map(PathBuf::from)
        .ok();
    if base != 0
        && size != 0
        && let Some(path) = main_path
    {
        match ParsedPe::load(&path) {
            Ok(parsed) => {
                // SAFETY: the launcher mapped [base, base + size) as a
                // PE image and keeps it mapped for the run.
                let image = unsafe { LoadedImage::borrowed_mapping(base, size) };
                repatch_one_bound_image(&image, &parsed, registry, "main image");
            }
            Err(e) => {
                warn!(
                    path = %path.display(),
                    error = %e,
                    "main image path unreadable for the late-provider re-patch"
                );
            }
        }
    }

    // The module images: records the loader mapped earlier in this run,
    // still holding their own file-parsed import metadata.
    let table = module_table().lock().unwrap();
    for module in table.iter() {
        let (Some(image), Some(parsed)) = (module.image.as_ref(), module.parsed_pe.as_ref()) else {
            continue;
        };
        repatch_one_bound_image(image, parsed, registry, &module.name);
    }
}

/// One image's re-patch pass through the providers `registry` answers.
fn repatch_one_bound_image(
    image: &LoadedImage,
    parsed: &ParsedPe,
    registry: &DllRegistry,
    image_name: &str,
) {
    match resolver::repatch_bound_image_imports(
        image,
        &parsed.pe,
        parsed.format,
        &mut |dll_name, function| match function {
            ImportedFunction::Name(name) => registry.resolve_by_name(dll_name, name),
            ImportedFunction::Ordinal(ordinal) => registry.resolve_by_ordinal(dll_name, ordinal),
        },
    ) {
        Ok(report) => {
            if report.total_resolved > 0 {
                info!(
                    image = image_name,
                    resolved = report.total_resolved,
                    "late provider repatched bound imports"
                );
            }
        }
        Err(resolver::ResolverError::UnimplementedImports { imports, .. }) => {
            // The rewrite happened for every slot the lookup answered, and
            // these imports landed on the fallback stub the load-time pass
            // would have bound them on.
            warn!(
                image = image_name,
                imports = ?imports,
                "late provider re-patch bound fallback stubs for some imports"
            );
        }
        Err(e) => {
            warn!(
                image = image_name,
                error = %e,
                "late-provider import re-patch failed"
            );
        }
    }
}

/// The name prefix the plugin's sibling libraries share: `librine64_` for
/// `librine64_kernel32.so`, the 64-bit marker and an underscore.
fn plugin_prefix(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let rest = name.strip_prefix("librine")?;
    let underscore = rest.find('_')?;
    Some(name[..("librine".len() + underscore + 1)].to_owned())
}

/// The file of the shared object that runs this code: the dynamic linker
/// answers from the address of a function in this crate, letting the plugin
/// re-register its exports by their own path.
fn plugin_library_path() -> Option<PathBuf> {
    extern "C" fn this_image_probe() {}

    let mut info = libc::Dl_info {
        dli_fname: std::ptr::null_mut(),
        dli_fbase: std::ptr::null_mut(),
        dli_sname: std::ptr::null_mut(),
        dli_saddr: std::ptr::null_mut(),
    };
    // SAFETY: dladdr writes the name of the shared object hosting
    // this_image_probe through info, which lives on the caller's stack.
    let found = unsafe { libc::dladdr(this_image_probe as *const _, &mut info) };
    if found == 0 || info.dli_fname.is_null() {
        return None;
    }
    // SAFETY: dladdr filled dli_fname with a NUL-terminated path that
    // lives as long as the shared object stays mapped.
    let name = unsafe { CStr::from_ptr(info.dli_fname) };
    Some(PathBuf::from(name.to_str().ok()?))
}

/// Names a DLL load can try, in search order: the app directory (the
/// directory of the guest exe, seeded by the launcher) first, then the
/// current directory, then the name as given. An extension-less name gains
/// the ".dll" suffix Windows appends.
fn library_search_candidates(file_name: &str) -> Vec<PathBuf> {
    let path = Path::new(file_name);
    if path.is_absolute() {
        let mut candidates = vec![path.to_path_buf()];
        if path.extension().is_none() {
            candidates.push(path.with_extension("dll"));
        }
        return candidates;
    }

    let mut names = vec![file_name.to_string()];
    if path.extension().is_none() {
        names.push(format!("{file_name}.dll"));
    }

    let mut candidates = Vec::new();
    if let Some(dir) = std::env::var_os("RINE_APP_DIRECTORY") {
        for name in &names {
            candidates.push(Path::new(&dir).join(name));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for name in &names {
            candidates.push(cwd.join(name));
        }
    }
    for name in names {
        candidates.push(PathBuf::from(name));
    }
    candidates
}

/// The handle of the module the table already holds under the normalized
/// `name`, with its reference count bumped for the calling load.
fn take_module_reference(name: &str) -> Option<usize> {
    let name = module_name(name);
    let mut table = module_table().lock().unwrap();
    let module = table.iter_mut().find(|module| module.name == name)?;
    module.reference_count += 1;
    Some(module.base)
}

/// The handle a plugin-backed module answers with: the address of a leaked
/// copy of the module's name. No guest image stands at this address: guest
/// images arrive at the base their compiler stamps in, and host shared
/// objects map in the mmap region far above the heap this copy lives on.
fn plugin_module_handle(name: &str) -> usize {
    let marker: &mut String = Box::leak(Box::new(name.to_owned()));
    marker as *const String as usize
}

/// The module table record for a DLL name the plugin registry covers: one
/// handle answers every spelling of the name, and one record carries every
/// load's reference. A load shares the record's reference count with its
/// own load; a `GetModuleHandle` lookup takes none, and a record an earlier
/// lookup registered still takes the load's reference.
fn register_plugin_module(name: &str, takes_load_reference: bool) -> usize {
    let mut table = module_table().lock().unwrap();
    if let Some(module) = table.iter_mut().find(|module| module.name == name) {
        if takes_load_reference {
            module.reference_count += 1;
        }
        return module.base;
    }
    let base = plugin_module_handle(name);
    table.push(MappedModule {
        base,
        size: 0,
        name: name.to_owned(),
        reference_count: takes_load_reference as usize,
        plugin_backed: true,
        entry_rva: 0,
        format: None,
        image: None,
        parsed_pe: None,
    });
    base
}

/// The image base and size of `dll_name` when the module table already
/// holds a module the loader mapped, and whether that record is a plugin-
/// backed marker rather than a mapping. The tuple is copied while the table
/// lock is held, so no borrow outlives the guard.
fn find_loaded_dll(dll_name: &str) -> Option<(usize, usize, bool)> {
    let name = module_name(dll_name);
    let table = module_table().lock().unwrap();
    table
        .iter()
        .find(|module| module.name == name)
        .map(|module| (module.base, module.size, module.plugin_backed))
}

/// Load a DLL with `LoadLibraryExW`'s flags: zero flags run the ordinary
/// load — map the image, resolve its imports, and call its `DllMain` with
/// `DLL_PROCESS_ATTACH` — while `DONT_RESOLVE_DLL_REFERENCES` is the escape
/// hatch that maps the DLL and applies base relocations only.
///
/// # Arguments
/// * `file_name` - The name of the DLL to map, searched in the app
///   directory first.
/// * `flags` - The `LoadLibraryExW` flags; zero and
///   `DONT_RESOLVE_DLL_REFERENCES` have loader support.
/// * `abi` - The bitness half of the loader, built by the plugin crate
///   whose guests this load answers.
///
/// # Safety
/// This function is unsafe because it maps a DLL into the guest's address
/// space while the guest runs. The `file_name` must name a DLL whose image
/// stays mapped while the table answers its handle: the record owns the
/// mapping, and `FreeLibrary` unloads it at the last reference (see
/// the module table's handle-space notes).
///
/// # Returns
/// The module handle (its guest-visible image base), or 0 on failure, with
/// `GetLastError` set.
///
/// # Notes
/// Missing implementation features:
/// - No flag has loader semantics beyond zero and
///   `DONT_RESOLVE_DLL_REFERENCES`.
/// - The search order consults the DLL plugin registry first, for names the
///   implemented plugins cover, then the app directory, then the current
///   directory: the system directories and PATH are not consulted. The
///   registry consult reads the module name, not a path: a path-qualified
///   load of an implemented DLL name answers the plugin too.
/// - A DLL already loaded under the same name returns its existing handle
///   and bumps its reference count; `FreeLibrary` decrements one reference
///   at a time and the handle answers while the count is above zero.
/// - A plugin-backed module takes its handle answer under every flag: the
///   plugin attached at plugin start, so no flag maps or binds anything.
/// - A DLL already mapped by `DONT_RESOLVE_DLL_REFERENCES` shares its handle
///   with a later zero-flag load, but the earlier mapping keeps its imports
///   unbound and its `DllMain` unrun: Windows would upgrade the module,
///   rine does not yet.
pub unsafe fn load_library_exw(file_name: &str, flags: u32, abi: &LoaderAbi) -> usize {
    if flags != 0 && flags != DONT_RESOLVE_DLL_REFERENCES {
        warn!(
            api = "LoadLibraryExW",
            flags, "only zero flags and DONT_RESOLVE_DLL_REFERENCES have loader support"
        );
        set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
        return 0;
    }

    let mut pending = Vec::new();
    let base = unsafe { load_module(file_name, flags, LOAD_LIBRARY_MAX_DEPTH, abi, &mut pending) };
    if base != 0 {
        unsafe { run_pending_attach(&pending, abi) };
    }
    base
}

/// Runs the attach notifications an ordinary load queued, deepest
/// dependency first — the load that mapped them has bound every import.
///
/// # Safety
/// Each queued base names a mapped, protected DLL image.
unsafe fn run_pending_attach(pending: &[PendingAttach], abi: &LoaderAbi) {
    for module in pending {
        unsafe { run_dll_process_attach(module, abi) };
    }
}

/// Load a DLL the ordinary way: `LoadLibraryA`/`LoadLibraryW` are zero-flag
/// `LoadLibraryExW` calls.
///
/// # Safety
/// See [`load_library_exw`]: the mapping stays in the guest's address space
/// for the process lifetime.
///
/// # Returns
/// The module handle (its guest-visible image base), or 0 on failure, with
/// `GetLastError` set.
pub unsafe fn load_library(file_name: &str, abi: &LoaderAbi) -> usize {
    let mut pending = Vec::new();
    let base = unsafe { load_module(file_name, 0, LOAD_LIBRARY_MAX_DEPTH, abi, &mut pending) };
    if base != 0 {
        unsafe { run_pending_attach(&pending, abi) };
    }
    base
}

/// A mapped DLL whose attach notification has not run yet. Windows binds
/// every module's imports before any module's entry point runs, so an
/// ordinary load queues notifications and runs them after the root load's
/// imports have bound, deepest dependency first.
struct PendingAttach {
    base: usize,
    size: usize,
    entry_rva: u32,
    format: PeFormat,
}

/// The load both entry points share. `flags` names the mapping behavior
/// (zero: ordinary; `DONT_RESOLVE_DLL_REFERENCES`: map only); `depth` is the
/// recursion allowance left for the imports of dependent DLLs this load
/// pulls in; `pending` collects queued attach notifications for the load
/// that started the walk.
///
/// # Safety
/// See [`load_library_exw`].
unsafe fn load_module(
    file_name: &str,
    flags: u32,
    depth: usize,
    abi: &LoaderAbi,
    pending: &mut Vec<PendingAttach>,
) -> usize {
    // A module already in the process shares one handle and reference
    // count: every load after the first takes a reference, and the attach
    // notification belongs to the load that mapped it.
    if let Some(base) = take_module_reference(file_name) {
        return base;
    }

    // A DLL name an implemented DLL plugin covers answers from the registry
    // before the file search order: the plugin wins the load even when a
    // file of that name sits beside the exe, and rine never reads the file.
    // The plugin's module is already attached: nothing maps, binds, or runs
    // DllMain for it under any flag. A forced DLL answers the load too, and
    // its probe runs first: the config file never lets a forced DLL reach a
    // provider or built-in answer, and a PE file of that name beside the
    // exe never maps (issue #61).
    let dll_name = module_name(file_name);
    if dll_plugins().is_forced_stub_dll(&dll_name) {
        debug!(
            api = "LoadLibraryExW",
            file_name, "plugin-backed module answers a DLL name the config file forces to stub"
        );
        return register_plugin_module(&dll_name, true);
    }
    if dll_plugins().has_dll(&dll_name) {
        debug!(
            api = "LoadLibraryExW",
            file_name, "plugin-backed module answers a DLL name an implemented plugin covers"
        );
        return register_plugin_module(&dll_name, true);
    }

    let Some(path) = library_search_candidates(file_name)
        .into_iter()
        .find(|path| path.is_file())
    else {
        debug!(
            api = "LoadLibraryExW",
            file_name, "DLL not found in the search order"
        );
        set_last_error(ERROR_MOD_NOT_FOUND);
        return 0;
    };

    let parsed = match ParsedPe::load_library(&path) {
        Ok(parsed) => Arc::new(parsed),
        Err(e) => {
            warn!(
                api = "LoadLibraryExW",
                path = %path.display(),
                error = %e,
                "failed to parse DLL"
            );
            set_last_error(ERROR_BAD_FORMAT);
            return 0;
        }
    };

    let image = match LoadedImage::load(&parsed) {
        Ok(image) => image,
        Err(e) => {
            warn!(api = "LoadLibraryExW", path = %path.display(), error = %e, "failed to map DLL");
            set_last_error(ERROR_BAD_FORMAT);
            return 0;
        }
    };

    // An ordinary load binds the DLL's imports while its memory is still
    // writable, before the sections reach their final protections. A failed
    // resolution drops the mapping (the LoadedImage unmaps as it leaves).
    if flags == 0
        && let Err(error_code) = unsafe { bind_dll_imports(&image, &parsed, depth, abi, pending) }
    {
        set_last_error(error_code);
        return 0;
    }

    if let Err(e) = image.protect(&parsed.pe) {
        warn!(api = "LoadLibraryExW", path = %path.display(), error = %e, "failed to protect DLL sections");
        set_last_error(ERROR_BAD_FORMAT);
        return 0;
    }

    let base = image.base().as_usize();
    let size = image.size();

    // The record owns the mapping until `FreeLibrary` drops it at the last
    // reference (issue #19).
    module_table().lock().unwrap().push(MappedModule {
        base,
        size,
        name: dll_name,
        reference_count: 1,
        plugin_backed: false,
        entry_rva: parsed.pe.entry,
        // Only an ordinary load runs attach, so only one detaches: a
        // `DONT_RESOLVE_DLL_REFERENCES` mapping answers no notification.
        format: (flags == 0).then_some(parsed.format),
        image: Some(image),
        parsed_pe: Some(parsed.clone()),
    });

    // The image enters the region table beside the module record, so a
    // `VirtualQuery` inside it answers an image region (issue #27).
    crate::memory::map_image_region(base, size);

    debug!(
        api = "LoadLibraryExW",
        path = %path.display(),
        base = format_args!("{base:#x}"),
        "mapped DLL"
    );

    if flags == 0 {
        pending.push(PendingAttach {
            base,
            size,
            entry_rva: parsed.pe.entry,
            format: parsed.format,
        });
    }
    base
}

/// Bind the DLL's imports, loading the dependent DLLs beside the exe first.
/// `image`'s memory is writable here: the loader patches the IAT before
/// protections land. Returns the Win32 last-error value to report on failure.
///
/// # Safety
/// `image` names a mapped DLL whose imports the loader patches.
unsafe fn bind_dll_imports(
    image: &LoadedImage,
    parsed: &ParsedPe,
    depth: usize,
    abi: &LoaderAbi,
    pending: &mut Vec<PendingAttach>,
) -> Result<(), u32> {
    let Some(import_data) = parsed.pe.import_data.as_ref() else {
        return Ok(());
    };

    // An imported DLL the process does not hold yet loads recursively as a
    // dependent module: its imports bind before the importer's, and its
    // attach notification runs before the importing module's.
    for entry in &import_data.import_data {
        let dll_name = entry.name;
        if find_loaded_dll(dll_name).is_some()
            || dll_plugins().is_forced_stub_dll(dll_name)
            || dll_plugins().has_dll(dll_name)
        {
            continue;
        }
        if depth == 0 {
            warn!(
                api = "LoadLibraryExW",
                dll = dll_name,
                "DLL import chain too deep"
            );
            return Err(ERROR_MOD_NOT_FOUND);
        }
        if unsafe { load_module(dll_name, 0, depth - 1, abi, pending) } == 0 {
            debug!(
                api = "LoadLibraryExW",
                dll = dll_name,
                "imported DLL neither in the process nor beside the exe"
            );
            return Err(ERROR_MOD_NOT_FOUND);
        }
    }

    let outcome = match resolver::resolve_imports_with_lookup(
        image,
        &parsed.pe,
        parsed.format,
        &mut |dll_name, function| resolve_mapped_import(dll_name, function, abi),
    ) {
        Ok(report) => {
            debug!(
                api = "LoadLibraryExW",
                resolved = report.total_resolved,
                "DLL imports bound"
            );
            Ok(())
        }
        Err(resolver::ResolverError::UnimplementedImports { imports, .. }) => {
            warn!(
                api = "LoadLibraryExW",
                imports = ?imports, "DLL imports an unimplemented procedure"
            );
            Err(ERROR_PROC_NOT_FOUND)
        }
        Err(e) => {
            warn!(api = "LoadLibraryExW", error = %e, "failed to bind DLL imports");
            Err(ERROR_BAD_FORMAT)
        }
    };
    // This bind's lookups named a DLL whose provider the registry opened
    // lazily: if that install passed the images bound earlier, this is the
    // first consult that sees it. The guest's next call through an older
    // image's bound imports reaches the provider without waiting for a later
    // `GetProcAddress` (issue #62). The image bound just above answers the
    // fresh provider through its own pass, and its record joins the module
    // table only after this bind, so the pass never walks an image mid-write.
    repatch_if_late_providers_arrived();
    outcome
}

/// Resolve one import slot: through the export table if `dll_name` names a
/// mapped module (the guest DLLs the loader registered), through rine's DLL
/// plugins otherwise.
fn resolve_mapped_import(
    dll_name: &str,
    function: ImportedFunction<'_>,
    abi: &LoaderAbi,
) -> LookupResult {
    // A plugin-backed record names no mapping to read exports from, and an
    // unregistered DLL has no record at all: either way the registry answers
    // the name or the number.
    let mapped = find_loaded_dll(dll_name).and_then(|(base, size, plugin_backed)| {
        // A plugin-backed record names a marker, not a mapping: its handle
        // has no image bytes to read exports from.
        if plugin_backed {
            None
        } else {
            Some((base, size))
        }
    });
    if let Some((base, size)) = mapped {
        // SAFETY: the module table answers only mappings the loader owns
        // until they free (see the module table's handle-space notes).
        let image = unsafe { std::slice::from_raw_parts(base as *const u8, size) };
        let exported = match function {
            // The number counts off the mapped DLL's own ordinal base into
            // its function table, so an export whose name table never names
            // it still answers by number alone (issue #21).
            ImportedFunction::Ordinal(ordinal) => exports::find_export_by_ordinal(image, ordinal),
            ImportedFunction::Name(name) => exports::find_export(image, name),
        };
        if let Ok(Some(ExportEntry::Address(address))) = exported {
            return LookupResult::Found((abi.func_for_address)(address));
        }
    }

    // The DLL is not mapped, or its export table carries neither the name
    // nor the number: the plugin lookup answers unimplemented, and the load
    // fails with ERROR_PROC_NOT_FOUND.
    match function {
        ImportedFunction::Name(name) => dll_plugins().resolve_by_name(dll_name, name),
        ImportedFunction::Ordinal(ordinal) => dll_plugins().resolve_by_ordinal(dll_name, ordinal),
    }
}

/// The one `DllMain` call the loader makes for a mapped DLL: it guards the
/// entry point the loader read from the image, then calls it through the
/// plugin's bitness convention callback with `reason`. `api` and
/// `notification` fill the log lines that report a DLL whose entry point
/// is missing or outside the image bounds.
///
/// # Safety
/// `base` names a mapped, protected DLL image; `size` bounds its image;
/// `entry_rva` names its entry point or bounds-checks away. The image
/// stays mapped for the duration of the call: the caller's record outlives
/// it.
#[allow(clippy::too_many_arguments)]
unsafe fn run_dllmain(
    api: &str,
    notification: &str,
    base: usize,
    size: usize,
    entry_rva: u32,
    format: PeFormat,
    reason: u32,
    abi: &LoaderAbi,
) {
    if entry_rva == 0 {
        debug!(
            api = api,
            "DLL has no entry point: no {notification} notification"
        );
        return;
    }
    if entry_rva as usize >= size {
        warn!(
            api = api,
            rva = format_args!("{entry_rva:#x}"),
            "DLL entry point outside the image: skipping {notification} notification"
        );
        return;
    }

    match format {
        PeFormat::Pe32Plus => {
            // The plugin crate owns the transmute and call through its
            // own DllMain convention; the entry point is bounds-checked.
            (abi.call_pe32plus_dllmain)(base + entry_rva as usize, base, reason);
        }
        PeFormat::Pe32 => {
            // As above; the plugin decides whether a PE32 entry point can
            // run in this plugin's bitness.
            (abi.call_pe32_dllmain)(base + entry_rva as usize, base, reason);
        }
    }
}

/// The attach notification of one queued module: the loader calls the
/// mapped DLL's entry point as Windows' loader does,
/// `DllMain(hinst, DLL_PROCESS_ATTACH, reserved)`. The guest fixtures'
/// traces (issue #16) show this notification running before the guest's
/// first call into the module.
///
/// # Safety
/// `module.base` names a mapped, protected DLL image; `module.size` bounds
/// its image.
unsafe fn run_dll_process_attach(module: &PendingAttach, abi: &LoaderAbi) {
    run_dllmain(
        "LoadLibraryExW",
        "attach",
        module.base,
        module.size,
        module.entry_rva,
        module.format,
        DLL_PROCESS_ATTACH,
        abi,
    )
}

/// The detach notification of a module whose last load reference dropped:
/// the loader calls the mapped DLL's entry point as Windows' loader does,
/// `DllMain(hinst, DLL_PROCESS_DETACH, reserved)`, from inside the image the
/// record is about to unmap. Only a module an ordinary load attached reaches
/// this call (see `MappedModule`'s `format`), and a detach that loads a
/// DLL name again answers a fresh record from then on.
///
/// # Safety
/// `record.base` names a mapped, protected DLL image; `record.size` bounds
/// its image. The image stays mapped for the duration of the call: the
/// record outlives it.
unsafe fn run_dll_process_detach(record: &MappedModule, abi: &LoaderAbi) {
    // A module that ran no attach runs no detach: a plugin-backed module
    // has no entry point to call, and a DONT_RESOLVE_DLL_REFERENCES
    // mapping attached nothing to detach (see `MappedModule`'s `format`).
    let Some(format) = record.format else {
        return;
    };
    run_dllmain(
        "FreeLibrary",
        "detach",
        record.base,
        record.size,
        record.entry_rva,
        format,
        DLL_PROCESS_DETACH,
        abi,
    )
}

/// What a `GetProcAddress` call names: the export's name, or the ordinal
/// number a `MAKEINTRESOURCE`-style integer argument carries.
#[derive(Debug, Clone, Copy)]
enum ProcName<'a> {
    /// The export's name, as the module's export table spells it.
    Name(&'a str),
    /// The export's ordinal number, counted off the module's own base.
    Ordinal(u16),
}

impl std::fmt::Display for ProcName<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProcName::Name(name) => formatter.write_str(name),
            // The `#N` spelling a log line reads beside names, the one a
            // guest types when it names an ordinal.
            ProcName::Ordinal(ordinal) => write!(formatter, "#{ordinal}"),
        }
    }
}

/// Retrieve the address of an exported function or variable from a loaded
/// DLL module.
///
/// # Arguments
/// * `module` - The module handle returned by `LoadLibraryExW`.
/// * `proc_name` - The exported name to look up in the module's export table.
///
/// # Safety
/// This function is unsafe because it reads the module's mapped image from
/// raw memory. The `module` handle must come from `LoadLibraryExW` and name
/// a mapping the table still answers: `FreeLibrary` drops the record before
/// it unmaps, so an answered handle names a mapped image (see
/// the module table's handle-space notes).
///
/// # Returns
/// The export's guest-visible address, or 0 with `GetLastError` set when
/// the module or the export is not found. A forwarded export answers the
/// address its chain resolves to; an incomplete chain answers 0 with
/// `ERROR_PROC_NOT_FOUND`, never a stub address.
///
/// # Notes
/// Missing implementation features:
/// - No module-handle validation beyond the module-table lookup.
/// - A plugin-backed module's data exports are not answered yet: the
///   registry carries functions and ordinals, and the lookup reports only
///   those.
pub unsafe fn get_proc_address(module: usize, proc_name: &str) -> usize {
    unsafe { lookup_proc_address(module, ProcName::Name(proc_name)) }
}

/// Retrieve the address of the export an ordinal number names in a loaded
/// DLL module: the answer to a `GetProcAddress` call whose `proc_name`
/// argument is a `MAKEINTRESOURCE`-style integer.
///
/// # Arguments
/// * `module` - The module handle returned by `LoadLibraryExW`.
/// * `ordinal` - The ordinal number to look up, counted off the module's
///   own export-table base.
///
/// # Safety
/// As for [`get_proc_address`]: the handle must name a mapping the module
/// table still answers.
///
/// # Returns
/// The export's guest-visible address, or 0 with `GetLastError` set to
/// `ERROR_PROC_NOT_FOUND` when the module carries no such ordinal. A plugin
/// that declares no such ordinal answers nothing, never the stub address its
/// unimplemented answer names.
pub unsafe fn get_proc_address_by_ordinal(module: usize, ordinal: u16) -> usize {
    unsafe { lookup_proc_address(module, ProcName::Ordinal(ordinal)) }
}

/// The lookup both spellings share: the module table says whether the
/// handle names a mapped image or a plugin-backed module, and the export
/// table — the image's or the plugin's — answers the name or the number.
///
/// # Safety
/// `module` must name a mapping the module table still answers, or a
/// plugin-backed handle the table registered: an answered handle owns a
/// mapped image the lookup reads its export table from (see
/// the module table's handle-space notes).
unsafe fn lookup_proc_address(module: usize, proc_name: ProcName<'_>) -> usize {
    // A plugin-backed module reads the DLL plugin's export table, not an
    // image base: the handle named no mapping to read exports from.
    let plugin_dll = module_table()
        .lock()
        .unwrap()
        .iter()
        .find(|mapped| mapped.base == module)
        .filter(|mapped| mapped.plugin_backed)
        .map(|mapped| mapped.name.clone());
    if let Some(dll_name) = plugin_dll {
        return unsafe { registry_get_proc_address(&dll_name, proc_name) };
    }

    let Some(size) = module_table()
        .lock()
        .unwrap()
        .iter()
        .find(|mapped| mapped.base == module)
        .map(|mapped| mapped.size)
    else {
        set_last_error(ERROR_MOD_NOT_FOUND);
        return 0;
    };

    // SAFETY: the record holds the mapping it answers, so an answered
    // handle names a mapped image (see the module table's handle-space notes).
    let image = unsafe { std::slice::from_raw_parts(module as *const u8, size) };
    let found = match proc_name {
        ProcName::Name(name) => exports::find_export(image, name),
        ProcName::Ordinal(ordinal) => exports::find_export_by_ordinal(image, ordinal),
    };
    match found {
        Ok(Some(ExportEntry::Address(address))) => {
            debug!(api = "GetProcAddress", proc_name = %proc_name, "export found");
            address
        }
        Ok(Some(ExportEntry::Forwarder(forwarder))) => {
            // A forwarder names another module's export: resolve it through
            // the module table and the DLL registry, chains included. A
            // chain rine cannot complete answers nothing — no stub address.
            match unsafe { resolve_forwarded_export(&forwarder) } {
                Some(address) => {
                    debug!(api = "GetProcAddress", proc_name = %proc_name, "forwarded export resolved");
                    address
                }
                None => {
                    set_last_error(ERROR_PROC_NOT_FOUND);
                    0
                }
            }
        }
        Ok(None) => {
            set_last_error(ERROR_PROC_NOT_FOUND);
            0
        }
        Err(e) => {
            warn!(api = "GetProcAddress", error = %e, "failed to read the export table");
            set_last_error(ERROR_PROC_NOT_FOUND);
            0
        }
    }
}

/// How deep a forwarded-export chain `GetProcAddress` follows before it
/// gives up: a forwarder table that loops — a name pointing back at itself
/// — would otherwise chase its own tail forever, never answering the guest.
const FORWARDER_MAX_CHAIN: usize = 16;

/// Split a forwarder string into the module it names and the export inside
/// that module: the `DLL!NAME` form the hand-built fixtures carry, and the
/// `DLL.NAME` form PE compilers stamp into real images.
fn forwarder_parts(forwarder: &str) -> Option<(&str, &str)> {
    let (module, export) = match forwarder.split_once('!') {
        Some(parts) => parts,
        None => forwarder.split_once('.')?,
    };
    if module.is_empty() || export.is_empty() {
        return None;
    }
    Some((module, export))
}

/// Resolve a forwarded export to the address of the export it forwards to.
/// `forwarder` names an export of another module: the process' mapped image
/// answers when the loader mapped that module, and the DLL registry answers
/// when an implemented DLL plugin carries its name. A target that forwards
/// again continues the chain, bounded by `FORWARDER_MAX_CHAIN`. A chain that
/// names a module rine cannot load answers nowhere, so the lookup never
/// hands out a stub address.
///
/// # Safety
/// Reads guest memory: every mapped record of the module table names an
/// image readable for its recorded size while its record lives (see
/// the module table's handle-space notes). A record whose image was
/// unmapped would hand this function dangling reads.
unsafe fn resolve_forwarded_export(forwarder: &str) -> Option<usize> {
    let mut forwarder = forwarder.to_owned();
    for _ in 0..FORWARDER_MAX_CHAIN {
        let (module, export) = forwarder_parts(&forwarder)?;
        let dll_name = module_name(module);

        // The module table says what answers the target: a mapped image for
        // a module the loader mapped, its DLL plugin's export table for a
        // plugin-backed module. The triple is copied while the table lock
        // is held, so no borrow outlives the guard.
        let record = module_table()
            .lock()
            .unwrap()
            .iter()
            .find(|mapped| mapped.name == dll_name)
            .map(|mapped| (mapped.base, mapped.size, mapped.plugin_backed));

        // A DLL plugin answers the export table for both plugin-backed
        // records and names the table never carried; the registry reports
        // the export's maturity tag on its log line.
        let answers_plugin = match record {
            Some((_, _, plugin_backed)) => plugin_backed,
            None => dll_plugins().is_forced_stub_dll(&dll_name) || dll_plugins().has_dll(&dll_name),
        };
        if answers_plugin {
            let address = unsafe { registry_get_proc_address(&dll_name, ProcName::Name(export)) };
            return (address != 0).then_some(address);
        }
        let Some((base, size, false)) = record else {
            debug!(
                api = "GetProcAddress",
                dll = %dll_name,
                "forwarder chain names a module rine cannot load"
            );
            return None;
        };
        // The module the loader mapped: read its export table.
        // SAFETY: the record names a mapping the table answers.
        let image = unsafe { std::slice::from_raw_parts(base as *const u8, size) };
        match exports::find_export(image, export) {
            Ok(Some(ExportEntry::Address(address))) => return Some(address),
            // The target forwards again: follow the chain.
            Ok(Some(ExportEntry::Forwarder(next))) => forwarder = next.into_owned(),
            Ok(None) => {
                debug!(
                    api = "GetProcAddress",
                    dll = %dll_name,
                    export,
                    "forwarded name missing from the target module's export table"
                );
                return None;
            }
            Err(e) => {
                warn!(
                    api = "GetProcAddress",
                    dll = %dll_name,
                    error = %e,
                    "forwarder could not read the target module's export table"
                );
                return None;
            }
        }
    }

    warn!(
        api = "GetProcAddress",
        forwarder = %forwarder,
        "forwarded-export chain too deep"
    );
    None
}

/// `GetProcAddress`'s answer from a DLL plugin's export table: the maturity
/// tag the export carries — implemented, partial, or stubbed — decides the
/// log line the lookup leaves, mirroring the import resolver's report. An
/// export the plugin lacks fails the lookup, so no disk file of the same
/// name is ever searched.
unsafe fn registry_get_proc_address(dll_name: &str, proc_name: ProcName<'_>) -> usize {
    let lookup = match proc_name {
        ProcName::Name(name) => dll_plugins().resolve_by_name(dll_name, name),
        ProcName::Ordinal(ordinal) => dll_plugins().resolve_by_ordinal(dll_name, ordinal),
    };
    // The lookup named a DLL whose providers the registry opened lazily: a
    // late install lands on the images the guest already bound before this
    // answer reaches the guest's own import (issue #62).
    repatch_if_late_providers_arrived();
    match lookup {
        LookupResult::Found(func) => {
            debug!(
                api = "GetProcAddress",
                dll = dll_name,
                proc_name = %proc_name,
                "plugin export answers by address"
            );
            func as usize
        }
        LookupResult::Partial(func) => {
            warn!(
                api = "GetProcAddress",
                dll = dll_name,
                proc_name = %proc_name,
                "partial plugin export answers by address"
            );
            func as usize
        }
        LookupResult::Stub(func) => {
            warn!(
                api = "GetProcAddress",
                dll = dll_name,
                proc_name = %proc_name,
                "stub plugin export answers by address"
            );
            func as usize
        }
        LookupResult::Unimplemented(_) => {
            debug!(
                api = "GetProcAddress",
                dll = dll_name,
                proc_name = %proc_name,
                "no plugin export answers the lookup"
            );
            set_last_error(ERROR_PROC_NOT_FOUND);
            0
        }
    }
}

/// Free a loaded DLL module: drop one of the module's load references, and
/// at zero references drop the module from the process.
///
/// # Arguments
/// * `module` - The module handle a previous load answered: the value
///   `LoadLibraryA`/`LoadLibraryW`/`LoadLibraryExW` returned, matched
///   against the module table by that handle.
/// * `abi` - The bitness half of the loader, built by the plugin whose
///   guest frees this module: the detach notification at zero references
///   calls the module's entry point through its callbacks.
///
/// # Safety
/// A guest freeing a handle must stop calling through it and through
/// anything it answered (export addresses, dependent imports) when this
/// call returns: the detach notification runs from inside the module's own
/// image, then the record and its mapping are gone. A detach that loads the
/// same DLL name again maps a fresh record at its own handle.
///
/// # Returns
/// `BOOL::TRUE` when the handle answered a module and its reference count
/// dropped; `BOOL::FALSE` with `GetLastError` set when the handle answered
/// no module — an already detached module, the main image, a bogus handle —
/// and no live module's count changed.
///
/// # Notes
/// Missing implementation features:
/// - Thread notifications (`DLL_THREAD_ATTACH`/`DLL_THREAD_DETACH`) never
///   run: rine models no per-thread module attach and detach yet.
/// - Only loads count references: a module another mapped module imports
///   statically carries no reference of its own for the importer, so
///   freeing its last load reference detaches and unmaps an image an
///   importer's bound import table may still call. Windows pins those
///   references; rine does not yet.
/// - The loader unmaps as soon as the detach returns, not deferring the
///   unload as Windows does: a `FreeLibrary` issued from code inside the
///   module being freed would return into unmapped memory.
pub unsafe fn free_library(module: usize, abi: &LoaderAbi) -> BOOL {
    let mut table = module_table().lock().unwrap();
    let index = match table.iter().position(|record| record.base == module) {
        Some(index) => index,
        None => {
            debug!(
                api = "FreeLibrary",
                handle = format_args!("{module:#x}"),
                "no module answers the handle"
            );
            set_last_error(ERROR_MOD_NOT_FOUND);
            return BOOL::FALSE;
        }
    };

    if table[index].reference_count > 1 {
        table[index].reference_count -= 1;
        return BOOL::TRUE;
    }

    // The last reference: the record leaves the table before the detach
    // runs, so name and address lookups answer the module no longer and a
    // detach that loads the name again starts a fresh record.
    let record = table.remove(index);
    drop(table);

    // The image's region record leaves the table with the module record, so
    // `VirtualQuery` past the unmapped image answers a free range (issue #27).
    crate::memory::unmap_image_region(record.base);

    if record.plugin_backed {
        // The reverse export index may still map this module's registered
        // export addresses to its dropped handle: forget the name so the
        // next address query refills the index, and drop the stale entries.
        let mut addresses = plugin_export_addresses().lock().unwrap();
        let mut indexed = plugin_indexed_dlls().lock().unwrap();
        addresses.retain(|_, handle| *handle != record.base);
        indexed.remove(record.name.as_str());
    }

    // SAFETY: the record holds the image it names; it outlives the call.
    // A module that ran no attach — a plugin-backed module or a mapping
    // with no `format` — runs no detach, only the drop below.
    unsafe { run_dll_process_detach(&record, abi) };
    // Dropping `record` here drops its `LoadedImage`, unmapping the image
    // the detach notification just left.
    BOOL::TRUE
}

/// Gets the pseudo-handle for the current process, which is currently always -1 in our implementation.
///
/// # Safety
/// This function is unsafe because it returns a raw handle value that must be used correctly by the caller.
/// The caller must ensure that the returned handle is not misused, as it is a sentinel value representing
/// the current process and not a real handle that can be manipulated or closed.
///
/// # Returns
/// The pseudo-handle for the current process, which is currently always -1.
///
/// # Notes
/// Missing implementation features:
/// - The pseudo-handle is not currently mapped to a concrete process entry in
///   the internal handle table.
/// - APIs expecting a queryable process handle may still reject this pseudo-
///   handle instead of treating it as `GetCurrentProcess()`.
pub fn get_current_process() -> HANDLE {
    HANDLE::from_raw(-1)
}

/// Gets the exit code of a process handle.
///
/// # Arguments
/// * `process_handle` - A handle to the process.
///   This handle must have the `PROCESS_QUERY_INFORMATION` or `PROCESS_QUERY_LIMITED_INFORMATION` access right.
/// * `exit_code` - A pointer to a variable that receives the process's exit code.
///   If the function succeeds, the exit code is stored in the variable pointed to by `exit_code`.
///   If the function fails, the contents of the variable pointed to by `exit_code` are undefined.
///   A process that is still active returns the `STILL_ACTIVE` (259) exit code.
///
/// # Safety
/// The caller must ensure that the `process` handle is valid and has the appropriate access rights to query
/// information about the process.
/// The caller must also ensure that the `exit_code` pointer is valid and points to a writable memory location.
///
/// # Returns
/// If the function succeeds, the return value is nonzero `BOOL::TRUE`.
/// If the function fails, the return value is zero `BOOL::FALSE`.
///
/// # Notes
/// We do not currently handle the error case where the handle does not have the
/// PROCESS_QUERY_INFORMATION or PROCESS_QUERY_LIMITED_INFORMATION access right, and instead just
/// return `BOOL::FALSE` with ERROR_INVALID_HANDLE.
///
/// We also do not currently distinguish all invalid-handle sub-cases with
/// finer-grained Win32 error codes.
///
/// Additional missing features:
/// - No explicit access-right checks are enforced against per-handle granted
///   permissions.
/// - Pseudo-handle semantics (`GetCurrentProcess`) are not normalized here.
pub fn get_exit_code_process(process_handle: HANDLE) -> Option<u32> {
    if let Some(rine_types::threading::Waitable::Process(p)) =
        handle_table().get_waitable(process_handle)
    {
        return Some(p.exit_code.load(Ordering::Acquire));
    }

    warn!(handle = ?process_handle, "GetExitCodeProcess: invalid handle");
    None
}

/// Get the last error code for the current thread.
///
/// # Returns
/// The calling thread's last-error value, shared with the other DLL images.
pub fn get_last_error() -> u32 {
    rine_types::last_error::get_last_error()
}

/// Set the last error code for the current thread.
///
/// # Arguments
/// * `error_code` - The Win32 error code to store as the current thread's
///   last-error value.
pub fn set_last_error(error_code: u32) {
    rine_types::last_error::set_last_error(error_code);
}

/// The run's process error-mode bits, read and written by `SetErrorMode`.
fn error_mode_cell() -> &'static AtomicU32 {
    rine_types::session_state::state_cell(|| AtomicU32::new(0))
}

/// Set the process error mode, answering with the previous mode.
///
/// # Arguments
/// * `mode` - The new error mode: any combination of
///   `SEM_FAILCRITICALERRORS` (0x0001), `SEM_NOGPFAULTERRORBOX` (0x0002),
///   and `SEM_NOALIGNMENTFAULTEXCEPT` (0x0004).
///
/// # Safety
/// The flag value carries no guest-memory contract.
///
/// # Returns
/// The previous mode, the bits the run held before this call.
///
/// # Notes
/// Missing implementation features:
/// - The mode is stored, not honored: the fault dialogues the bits should
///   silence never ask for a dialogue at all.
pub fn set_error_mode(mode: u32) -> u32 {
    error_mode_cell().swap(mode, Ordering::Relaxed)
}

/// Read the process error mode `SetErrorMode` last stored.
///
/// # Returns
/// The mode bits the run holds.
///
/// # Safety
/// The read carries no guest-memory contract.
pub fn get_error_mode() -> u32 {
    error_mode_cell().load(Ordering::Relaxed)
}

/// Duplicate a handle into another process of the run.
///
/// # Arguments
/// * `source_process` - The process the source handle names; only the run's
///   own process answers.
/// * `source_handle` - The handle to duplicate.
/// * `target_process` - The process receiving the new handle; only the
///   run's own process answers.
/// * `target_handle` - Receives the duplicated handle.
/// * `_access` - The access rights for the new handle, ignored.
/// * `_inherit` - Whether a child inherits the handle, ignored.
/// * `options` - `DUPLICATE_CLOSE_SOURCE` (0x00000001) and
///   `DUPLICATE_SAME_ACCESS` (0x00000002).
///
/// # Safety
/// `target_handle` must be a writable `HANDLE` slot, and the source handle
/// must name a row of the kernel handle space.
///
/// # Returns
/// `BOOL::TRUE` with the duplicated handle written; `BOOL::FALSE` with
/// `ERROR_INVALID_HANDLE` when the source names no row, or when either
/// process argument names a process other than the run's own.
///
/// # Notes
/// Missing implementation features:
/// - Duplication into another process is not modeled: the new handle keeps
///   the source handle's value rather than a fresh row of a second handle
///   space.
/// - `DUPLICATE_CLOSE_SOURCE` lands no close of the source, and the access
///   mask and inheritance flag are ignored.
pub fn duplicate_handle(
    source_process: HANDLE,
    source_handle: HANDLE,
    target_process: HANDLE,
    target_handle: Option<&mut HANDLE>,
    _access: u32,
    _inherit: bool,
    options: u32,
) -> BOOL {
    let current = get_current_process();
    if source_process != current || target_process != current {
        set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    }
    let Some(target_handle) = target_handle else {
        set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    };

    // The run answers one handle space, so a duplicated handle keeps the
    // source's value. The call still answers false for a source naming no
    // row of it, the process and thread pseudo-handles excepted.
    let source_names_a_row = source_handle == current
        || source_handle == crate::thread::current_thread()
        || handle_table().get_waitable(source_handle).is_some()
        || handle_table().get_fd(source_handle).is_some();
    if !source_names_a_row {
        set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    }

    *target_handle = source_handle;
    let _ = options;
    BOOL::TRUE
}

/// Read the process id a process handle names.
///
/// # Arguments
/// * `process` - Handle of the process to read, or the `GetCurrentProcess`
///   pseudo-handle.
///
/// # Safety
/// `process` must name a process of the run.
///
/// # Returns
/// The process id for the run's own process; `0` with
/// `ERROR_INVALID_PARAMETER` for a handle naming no process the run can
/// identify.
///
/// # Notes
/// Missing implementation features:
/// - A child process row of the kernel handle space carries no id of its
///   own yet, so a child handle answers failure rather than the pid the
///   `CreateProcessA` call could read back.
pub fn get_process_id(process: HANDLE) -> u32 {
    if process == get_current_process() {
        get_current_process_id()
    } else {
        set_last_error(ERROR_INVALID_PARAMETER);
        0
    }
}

/// Install a top-level exception filter.
///
/// # Arguments
/// * `_filter` - A pointer to a function that will be called when an unhandled exception occurs in the process.
///   The function should match the `LPTOP_LEVEL_EXCEPTION_FILTER` type, which takes a pointer to an `EXCEPTION_POINTERS`
///   structure and returns a `LONG` value indicating how the exception should be handled.
///
/// # Safety
/// This function is unsafe because it involves raw pointer parameters that must be used correctly by the caller.
///
/// # Returns
/// The SetUnhandledExceptionFilter function returns the address of the previous exception filter established with the function.
/// A NULL return value means that there is no current top-level exception handler.
///
/// # Notes
/// Missing implementation features:
/// - No process-wide top-level exception filter is stored.
/// - The previous filter is not tracked/returned.
/// - No integration with structured exception handling dispatch exists.
pub fn set_unhandled_exception_filter(_filter: usize, // LPTOP_LEVEL_EXCEPTION_FILTER
) -> usize {
    let previous = read_shared_unhandled_exception_filter()
        .unwrap_or_else(|| UNHANDLED_EXCEPTION_FILTER.load(Ordering::Acquire));

    UNHANDLED_EXCEPTION_FILTER.store(_filter, Ordering::Release);
    write_shared_unhandled_exception_filter(_filter);
    previous
}

/// Call the currently installed top-level exception filter, if one exists.
///
/// A Windows `LPTOP_LEVEL_EXCEPTION_FILTER` is `WINAPI` (stdcall). On a
/// 32-bit Linux host the callee pops its own argument, so calling the stored
/// filter through a cdecl (`extern "C"`/`extern "system"`) signature pops the
/// argument a second time and corrupts the caller's frame right after the
/// callback returns. The 64-bit guest speaks the Microsoft x64 ABI, so the
/// callback carries the `win64` ABI there — `extern "system"` on a Linux
/// host is SysV, which would hand the filter the argument in the wrong
/// register (`rdi` where the guest reads `rcx`). On i586 Linux `system` is
/// cdecl, so there the pointer carries the `stdcall` ABI instead.
#[cfg(all(target_arch = "x86", target_pointer_width = "32"))]
pub type TopLevelExceptionFilter = unsafe extern "stdcall" fn(usize) -> i32;
#[cfg(not(all(target_arch = "x86", target_pointer_width = "32")))]
pub type TopLevelExceptionFilter = unsafe extern "win64" fn(usize) -> i32;

/// Call the currently installed top-level exception filter, if one exists.
///
/// # Arguments
/// * `exception_pointers` - Placeholder pointer to exception context.
///
/// # Returns
/// `Some(filter_return_value)` if a filter is installed, otherwise `None`.
pub fn invoke_unhandled_exception_filter(exception_pointers: usize) -> Option<i32> {
    let filter = read_shared_unhandled_exception_filter()
        .unwrap_or_else(|| UNHANDLED_EXCEPTION_FILTER.load(Ordering::Acquire));
    if filter == 0 {
        return None;
    }

    let callback: TopLevelExceptionFilter = unsafe { std::mem::transmute(filter) };
    Some(unsafe { callback(exception_pointers) })
}

fn read_shared_unhandled_exception_filter() -> Option<usize> {
    let value = unsafe { libc::getenv(UNHANDLED_EXCEPTION_FILTER_ENV.as_ptr().cast()) };
    if value.is_null() {
        return None;
    }

    let raw = unsafe { CStr::from_ptr(value) };
    let text = raw.to_str().ok()?;
    text.parse::<usize>().ok()
}

fn write_shared_unhandled_exception_filter(filter: usize) {
    if filter == 0 {
        unsafe {
            libc::unsetenv(UNHANDLED_EXCEPTION_FILTER_ENV.as_ptr().cast());
        }
        return;
    }

    let value = filter.to_string();
    let Ok(c_value) = CString::new(value) else {
        return;
    };

    unsafe {
        libc::setenv(
            UNHANDLED_EXCEPTION_FILTER_ENV.as_ptr().cast(),
            c_value.as_ptr(),
            1,
        );
    }
}

/// The exit-code stage (ADR-0001): writes the staged run record, then ends
/// the run through `libc::_exit`. Like Windows terminating a process, this
/// skips the exit handlers (`atexit`) through which a clean run stamps its
/// record, so that clean-record stamp never runs here.
///
/// A caller on the fault path runs on a signal stack, where another thread
/// may hold the C library's stdio lock in `printf`. There the record write
/// skips the stdout flush a normal exit seam would do, so it cannot block
/// on that lock.
fn terminate_self(exit_code: i32) -> ! {
    // `top_level_fault_signal_handler` owns this claim: while it is set,
    // this call runs from the fault path's signal stack (see above).
    if FAULT_DISPATCHER_CLAIMED.load(Ordering::Acquire) != 0 {
        rine_types::run_record::write_run_record_from_fault_handler(exit_code);
    } else {
        rine_types::run_record::write_run_record(exit_code);
    }
    unsafe { libc::_exit(exit_code) }
}

/// The launcher's exit-code stage as a plain C-ABI function pointer, for
/// the launcher to publish to every DLL plugin's copy of this module (see
/// `rine_types::process_exit_hook`). A `TerminateProcess` a guest calls
/// into plugin code leaves the run through the copy that holds the staged
/// run record and the dispatcher's claim on the fault path.
pub extern "C" fn host_exit_code_stage(exit_code: i32) -> ! {
    terminate_self(exit_code)
}

/// The chain head a `raise` disposition enters (issue #32): the call
/// arrives as a synthesized fault record naming the DLL, the export, and
/// the registry maturity tag of the slot that served it.
///
/// The filter stage behaves like the dispatcher's for a signal fault: a
/// real `EXCEPTION_POINTERS` naming the synthesized code goes to the
/// installed filter, the disposition completes with the filter's answer
/// or the search value when no filter is installed, and the record
/// streams once on the dev socket.
///
/// The filter's answer decides what happens next (ADR-0001): a filter
/// that resumes the run with `EXCEPTION_CONTINUE_EXECUTION` gets that
/// answer back — the stubbed call has no faulting instruction to re-run,
/// so resuming lands at the slot, which answers zero. Every other answer
/// drives the exit-code stage.
///
/// The exit-code stage names the same code the crash path always names for
/// an aborting run: a fallback slot never ran guest code, so no host
/// signal exists to name a fault of its own. A filter that calls
/// `TerminateProcess` already ended the run inside its own call, so this
/// stage runs only when the filter returns.
pub extern "C" fn unimplemented_export_fault(
    record: &rine_types::fault_record::FaultRecord,
) -> i32 {
    let exception_information = ExceptionRecord::with_fault(record.exception_code, 0);
    let pointers = ExceptionPointers {
        exception_record: &raw const exception_information as *mut ExceptionRecord,
        context_record: std::ptr::null_mut(),
    };
    let disposition = invoke_unhandled_exception_filter(&raw const pointers as usize)
        .unwrap_or(rine_types::fault_record::EXCEPTION_CONTINUE_SEARCH);

    let mut record = record.clone();
    record.disposition = disposition;
    rine_types::dev_notify!(on_fault_record(&record));

    if disposition == rine_types::fault_record::EXCEPTION_CONTINUE_EXECUTION {
        return rine_types::fault_record::EXCEPTION_CONTINUE_EXECUTION;
    }

    // The exit-code stage (ADR-0001): no host signal belongs to a
    // synthesized fault, so the code named is the crash path's own for an
    // aborting run — 128 + SIGABRT.
    terminate_self(128 + libc::SIGABRT)
}

/// TerminateProcess — ends the process with the exit code the caller names.
///
/// The current-process handle (or null) drives the exit-code stage (issue
/// #30): the staged run record is written, and the run leaves through
/// `libc::_exit` with the caller's own code, not the host-signal arithmetic
/// the dispatcher names for an unfiltered crash. A guest's filter that
/// terminates this way leaves the run with the guest's chosen code.
///
/// # Arguments
/// * `process_handle` - The process to end. The current-process pseudo-handle
///   or null ends this process; any other handle names a process rine does
///   not terminate today.
/// * `exit_code` - The code the process leaves with. It reaches the
///   harness exactly as given: the run leaves through `libc::_exit`, which
///   like Windows terminating a process does not cut the code down to the
///   8 bits a shell wait status would carry.
///
/// # Returns
/// `BOOL::TRUE` only when the process ends: the current-process path never
/// returns. `BOOL::FALSE` with the warning `NtTerminateProcess` answers
/// today when another process is handed in.
pub fn terminate_process(process_handle: HANDLE, exit_code: u32) -> BOOL {
    if process_handle.is_null() || process_handle.is_invalid() {
        // The copy a DLL plugin carries hands its process exit to the host
        // copy: the staged run record and the dispatcher's claim on the
        // fault path are the host's, never this module's second copy.
        if let Some(host_stage) = rine_types::process_exit_hook::installed_process_exit_hook() {
            unsafe { host_stage(exit_code as i32) };
        }
        terminate_self(exit_code as i32);
    }

    warn!(
        handle = process_handle.as_raw(),
        "TerminateProcess: terminating other processes not implemented"
    );
    BOOL::FALSE
}

/// Run a top-level execution boundary and invoke the installed unhandled
/// exception filter when execution unwinds due to a panic.
///
/// This models the runtime behavior where a process-level boundary catches an
/// otherwise-unhandled fault and dispatches to `SetUnhandledExceptionFilter`.
///
/// # Panics
/// Re-throws the original panic after invoking the filter.
pub fn run_with_unhandled_exception_filter<F, R>(f: F) -> R
where
    F: FnOnce() -> R + UnwindSafe,
{
    let _signal_guard = FAULT_HANDLER_GUARD.lock().unwrap();
    let previous_handlers = install_fault_signal_handlers();

    match catch_unwind(f) {
        Ok(value) => {
            restore_fault_signal_handlers(&previous_handlers);
            value
        }
        Err(payload) => {
            restore_fault_signal_handlers(&previous_handlers);
            // A boundary panic is a host unwind, not a host signal: the
            // fault dispatcher never ran and no fault record exists, so the
            // filter is called with the null placeholder it carried before
            // the fault record, and only rine's own tests exercise it.
            let _ = invoke_unhandled_exception_filter(0);
            resume_unwind(payload)
        }
    }
}

/// The `si_code` spellings the ADR-0001 intake table names, from the Linux
/// UAPI headers: the `libc` crate carries the signals themselves and the
/// `BUS_*` codes, but none of the `SEGV_*`, `ILL_*`, or `FPE_*` spellings.
/// For `SIGTRAP` the kernel reports its own x86 trap number in `si_code`;
/// `SI_KERNEL` is the kernel's spelling for the faults it raises itself.
mod si_code_names {
    // The spellings the intake reads and the spellings the tests drive the
    // ADR table with: both sides read these same numbers, so the two cannot
    // drift apart. The ones only the tests read are marked so the lib-only
    // lint builds don't call them dead code.
    #[cfg_attr(not(test), allow(dead_code))]
    pub const SEGV_MAPERR: i32 = 1;
    #[cfg_attr(not(test), allow(dead_code))]
    pub const SEGV_ACCERR: i32 = 2;
    /// The kernel's own spelling for the faults it raises itself: `int
    /// 1`'s INT1 trap arriving as `SIGSEGV`, and `int 3`'s INT3 trap
    /// arriving as `SIGTRAP`.
    pub const SI_KERNEL: i32 = 0x80;
    /// The kernel's own spelling for a breakpoint debug trap: the trap
    /// number the 0xF1 ICEBP probe arrives as, the kernel reading it as a
    /// hardware breakpoint (issue #31).
    pub const TRAP_BRKPT: i32 = 1;
    /// The kernel's own spelling for the hardware single-step: the step
    /// bit armed in the guest's own flags (issue #31).
    pub const TRAP_TRACE: i32 = 2;
    #[cfg_attr(not(test), allow(dead_code))]
    pub const ILL_ILLOPC: i32 = 1;
    #[cfg_attr(not(test), allow(dead_code))]
    pub const ILL_ILLOPN: i32 = 2;
    #[cfg_attr(not(test), allow(dead_code))]
    pub const ILL_ILLADR: i32 = 3;
    pub const ILL_PRVOPC: i32 = 5;
    pub const FPE_INTDIV: i32 = 1;
    pub const FPE_INTOVF: i32 = 2;
    pub const FPE_FLTDIV: i32 = 3;
    pub const FPE_FLTOVF: i32 = 4;
    pub const FPE_FLTUND: i32 = 5;
    pub const FPE_FLTRES: i32 = 6;
    pub const FPE_FLTINV: i32 = 7;
    pub const FPE_FLTSUB: i32 = 8;
}

/// The fault stage's intake (ADR-0001): the host fatal signal named by its
/// `si_code` becomes a Windows exception code. `None` names a fault the
/// dispatcher leaves unnamed — a host `abort()` has no Windows exception
/// code — and the record schema's synthesized code (issue #32) reserves the
/// slot no host signal reaches.
///
/// The INT1/ICEBP lanes (issue #31): `SIGTRAP` joins rine's fatal signals,
/// so the breakpoint traps reach the dispatcher rather than default-killing
/// the run.
///
/// The kernel spells each probe with its own trap: the `int 1` INT1 trap
/// arrives as a `SIGSEGV` spelled `SI_KERNEL`, since no debug register can
/// attribute it — the spelling issue #30 reserved for this lane. The 0xF1
/// ICEBP probe and the hardware single-step arrive as `SIGTRAP` carrying
/// the kernel's x86 trap number. The two Windows records travel the path
/// every other intake answer follows.
fn exception_code_for_signal(signal: i32, si_code: i32) -> Option<u32> {
    use rine_types::fault_record;
    match signal {
        // The INT1 trap: the fault an INT1 break raises, which issue #30
        // reserved, specialized to the single-step code it named then.
        libc::SIGSEGV if si_code == si_code_names::SI_KERNEL => {
            Some(fault_record::STATUS_SINGLE_STEP)
        }
        libc::SIGSEGV => Some(fault_record::EXCEPTION_ACCESS_VIOLATION),
        libc::SIGTRAP => Some(match si_code {
            // The hardware single-step: TF armed in the guest's own flags.
            si_code_names::TRAP_TRACE => fault_record::STATUS_SINGLE_STEP,
            // The 0xF1 ICEBP debug trap and the kernel's own INT3
            // spelling…
            si_code_names::TRAP_BRKPT | si_code_names::SI_KERNEL => fault_record::STATUS_BREAKPOINT,
            // …and traps the kernel sends with no trap number at all — a
            // `kill()` trap, say — answer the breakpoint code.
            _ => fault_record::STATUS_BREAKPOINT,
        }),
        libc::SIGBUS => Some(if si_code == libc::BUS_ADRALN {
            fault_record::STATUS_DATATYPE_MISALIGNMENT
        } else {
            fault_record::EXCEPTION_ACCESS_VIOLATION
        }),
        libc::SIGILL => Some(match si_code {
            si_code_names::ILL_PRVOPC => fault_record::STATUS_PRIVILEGED_INSTRUCTION,
            _ => fault_record::STATUS_ILLEGAL_INSTRUCTION,
        }),
        libc::SIGFPE => Some(match si_code {
            si_code_names::FPE_INTDIV => fault_record::STATUS_INTEGER_DIVIDE_BY_ZERO,
            si_code_names::FPE_INTOVF => fault_record::STATUS_INTEGER_OVERFLOW,
            si_code_names::FPE_FLTDIV => fault_record::STATUS_FLOAT_DIVIDE_BY_ZERO,
            si_code_names::FPE_FLTOVF => fault_record::STATUS_FLOAT_OVERFLOW,
            si_code_names::FPE_FLTUND => fault_record::STATUS_FLOAT_UNDERFLOW,
            si_code_names::FPE_FLTRES => fault_record::STATUS_FLOAT_INEXACT_RESULT,
            si_code_names::FPE_FLTINV | si_code_names::FPE_FLTSUB => {
                fault_record::STATUS_FLOAT_INVALID_OPERATION
            }
            // The ADR table spells no default. An `si_code` the ADR leaves
            // unnamed keeps the divide code rather than leaving the fault
            // with no record at all.
            _ => fault_record::STATUS_INTEGER_DIVIDE_BY_ZERO,
        }),
        // `SIGABRT` travels the crash path it travels today but names no
        // record.
        _ => None,
    }
}

/// The fault address the record names: `si_addr` for a memory fault, 0 for
/// the faults whose intake answers carry no address — the `SIGTRAP` lanes
/// included, where the kernel hands along the probe's own instruction
/// pointer, which names no guest store.
fn fault_address_for_signal(signal: i32, si_code: i32, si_addr: usize) -> u64 {
    match signal {
        // The SIGSEGV spelled SI_KERNEL answers the INT1 debug trap, not
        // an access: whatever address the kernel hands along names no
        // guest store, so the record stays at its null marker.
        libc::SIGSEGV if si_code == si_code_names::SI_KERNEL => 0,
        libc::SIGSEGV | libc::SIGBUS => si_addr as u64,
        _ => 0,
    }
}

/// Reads the fault address out of the `siginfo_t` payload. The `libc` crate
/// leaves that payload an opaque padding array; the kernel's fault address
/// follows the three leading `c_int` fields, and `repr(C)` aligns the read
/// to the pointer boundary the kernel uses on both host arches.
///
/// # Safety
///
/// `info` points at the `siginfo_t` the signal runtime hands the handler.
unsafe fn fault_address(info: *const libc::siginfo_t) -> usize {
    #[repr(C)]
    struct SigInfoPayload {
        _signo: libc::c_int,
        _errno: libc::c_int,
        _code: libc::c_int,
        si_addr: usize,
    }
    unsafe { (*info.cast::<SigInfoPayload>()).si_addr }
}

/// How many parameter slots Windows' `EXCEPTION_RECORD` reserves, from
/// `EXCEPTION_MAXIMUM_PARAMETERS`.
const EXCEPTION_MAXIMUM_PARAMETERS: usize = 15;

/// The `EXCEPTION_RECORD` the dispatcher synthesizes for the filter stage:
/// what Windows names for the fault it dispatches — code, address, and for
/// an access violation the two parameters Windows documents (write bit then
/// faulting address).
#[repr(C)]
struct ExceptionRecord {
    exception_code: u32,
    exception_flags: u32,
    exception_record: *mut ExceptionRecord,
    exception_address: usize,
    number_parameters: u32,
    parameter_information: [usize; EXCEPTION_MAXIMUM_PARAMETERS],
}

impl ExceptionRecord {
    fn with_fault(exception_code: u32, fault_address: usize) -> Self {
        let (number_parameters, parameter_information) =
            if exception_code == rine_types::fault_record::EXCEPTION_ACCESS_VIOLATION {
                (
                    2u32,
                    [1usize, fault_address, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                )
            } else {
                (0u32, [0usize; EXCEPTION_MAXIMUM_PARAMETERS])
            };
        ExceptionRecord {
            exception_code,
            exception_flags: 0,
            exception_record: std::ptr::null_mut(),
            exception_address: fault_address,
            number_parameters,
            parameter_information,
        }
    }
}

/// The `EXCEPTION_POINTERS` the filter stage hands the installed filter.
/// The context record stays null: the dispatcher cannot name guest CPU
/// state through the host signal frame, and today's filters read the
/// exception record only.
#[repr(C)]
struct ExceptionPointers {
    exception_record: *mut ExceptionRecord,
    context_record: *mut u8,
}

/// The claim on the fault dispatcher: set once the first fault enters it,
/// and cleared only when the process leaves through `libc::_exit`. A guest
/// C runtime that chains the fault back through the host signal runtime
/// (mingw's exception filter calls the previous `signal` handler it chained
/// to) re-enters the dispatcher below; the outer claim on the stack already
/// names the record and will end the run, so the re-entry just answers the
/// chain and returns.
// Owner: the kernel32 fault dispatcher, claiming the one fault frame this
// process can host. Stays process-wide with the single dispatcher; the
// claim holds a frame identity, no handle space.
static FAULT_DISPATCHER_CLAIMED: AtomicUsize = AtomicUsize::new(0);

/// The dispatcher (ADR-0001): a host fatal signal reaching it names the
/// fault record at the fault stage, runs the guest's filter, completes the
/// record with the filter's disposition, and streams it on the dev socket.
extern "C" fn top_level_fault_signal_handler(
    signal: i32,
    info: *mut libc::siginfo_t,
    _sig_frame: *mut std::ffi::c_void,
) {
    if FAULT_DISPATCHER_CLAIMED
        .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        // A chain-raise from a filter the dispatcher already ran: this call
        // answers the chain only, and the outer run streams the record.
        return;
    }
    let (si_code, si_addr) = if info.is_null() {
        (0, 0)
    } else {
        // SAFETY: the signal runtime hands the handler its own siginfo
        // payload alongside the handler arguments.
        unsafe { ((*info).si_code, fault_address(info)) }
    };
    // The fault stage names the record; the disposition still reads the
    // search value the ADR fixes when no filter answers. A fault the intake
    // leaves unnamed (a host `abort()`) claims no record at all.
    let fault_address = fault_address_for_signal(signal, si_code, si_addr);
    let named = exception_code_for_signal(signal, si_code).map(|exception_code| {
        rine_types::fault_record::FaultRecord {
            exception_code,
            fault_address,
            disposition: rine_types::fault_record::EXCEPTION_CONTINUE_SEARCH,
            dll: None,
            function: None,
            maturity: None,
        }
    });

    // The filter stage: the guest's own filter, stored through the global
    // plus environment handoff. A guest's C runtime installs its own
    // top-level filter at startup before rine sees the call, so a fault can
    // reach that CRT filter as the installed one — and like the real OS, we
    // must hand the filter a real EXCEPTION_POINTERS, because a filter that
    // reads its argument and is given null faults the dispatcher out. The
    // synthesized record names the fault stage's own exception code and
    // address; the guest code that raised the fault cannot be named, so the
    // record names the address only.
    let exception_information = ExceptionRecord::with_fault(
        named
            .as_ref()
            .map(|record| record.exception_code)
            .unwrap_or(0),
        fault_address as usize,
    );
    let pointers = ExceptionPointers {
        exception_record: &raw const exception_information as *mut ExceptionRecord,
        context_record: std::ptr::null_mut(),
    };
    let disposition = invoke_unhandled_exception_filter(&raw const pointers as usize)
        .unwrap_or(rine_types::fault_record::EXCEPTION_CONTINUE_SEARCH);

    // The disposition completes the record, which streams once on the dev
    // socket before the exit-code stage.
    if let Some(mut record) = named {
        record.disposition = disposition;
        rine_types::dev_notify!(on_fault_record(&record));
    }

    // The exit-code stage (ADR-0001): the same record-and-leave path the
    // kernel32 `TerminateProcess` export drives, naming 128 + signal as
    // the code the crash lane always left an unfiltered fault with. A
    // filter that calls `TerminateProcess` itself already ended the run
    // inside its own call, so this runs only when the filter returns.
    terminate_self(128 + signal);
}

fn install_fault_signal_handlers() -> [libc::sigaction; FATAL_SIGNALS.len()] {
    // `SA_SIGINFO` hands the dispatcher the siginfo payload: the fault
    // address and the `si_code` the intake names. A zeroed `sigaction` is
    // the all-default disposition the kernel hands back for a signal no
    // boundary installed.
    //
    // # Safety
    //
    // `std::mem::zeroed` builds the all-zero `sigaction` the kernel accepts
    // as the default disposition, and `sa_sigaction` stores the 3-argument
    // handler under the `SA_SIGINFO` flag, which says the runtime reads the
    // handler as `sa_sigaction`, not `sa_handler`.
    let mut previous: [libc::sigaction; FATAL_SIGNALS.len()] = unsafe { std::mem::zeroed() };
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction =
        top_level_fault_signal_handler as *const () as usize as libc::sighandler_t;
    action.sa_flags = libc::SA_SIGINFO;

    for (index, signal) in FATAL_SIGNALS.iter().copied().enumerate() {
        unsafe { libc::sigaction(signal, &action, &mut previous[index]) };
    }

    previous
}

fn restore_fault_signal_handlers(previous: &[libc::sigaction; FATAL_SIGNALS.len()]) {
    // # Safety
    //
    // Each entry was filled by `sigaction` as the prior disposition, so
    // handing it back is the kernel's own restore path.
    for (index, signal) in FATAL_SIGNALS.iter().copied().enumerate() {
        unsafe { libc::sigaction(signal, &previous[index], std::ptr::null_mut()) };
    }
}

/// Get a handle to a module already in the process, by name: the match is
/// case-insensitive and the `.dll` extension the guest left off is restored
/// the way the loader appends it (see [`module_name`]). A DLL the loader
/// mapped answers with its image base; a DLL name an implemented plugin
/// covers answers with the plugin-backed handle, registered without a load
/// side effect: no file is mapped, and no load reference is taken.
///
/// # Arguments
/// * `spelling` - The module name to find, as the guest spelled it.
///
/// # Returns
/// The module's handle, or 0 with `GetLastError` set when no module of that
/// name is in the process.
///
/// # Notes
/// Missing implementation features:
/// - The main image does not answer by its file name yet: only
///   [`main_image_handle`] yields its handle, and no module-table record
///   names it.
/// - Modules a side-by-side manifest loaded are not in the table at all.
pub fn get_module_handle(spelling: &str) -> usize {
    let name = module_name(spelling);
    let found = module_table()
        .lock()
        .unwrap()
        .iter()
        .find(|module| module.name == name)
        .map(|module| module.base);
    if let Some(base) = found {
        return base;
    }

    // Asking the registry does not load: a name the plugin covers gains a
    // plugin-backed record at its first asking, and every later load and
    // lookup of that name answers the same handle. A forced DLL answers
    // the same way: its exports read the fallback stub, never a file
    // (issue #61).
    if dll_plugins().is_forced_stub_dll(&name) || dll_plugins().has_dll(&name) {
        return register_plugin_module(&name, false);
    }

    debug!(
        api = "GetModuleHandle",
        spelling, "no module of that name is in the process"
    );
    set_last_error(ERROR_MOD_NOT_FOUND);
    0
}

/// The handle of the module an address belongs to — `GetModuleHandleExW`'s
/// `FROM_ADDRESS` answer (issue #18). Three kinds of module answer an
/// address. A mapped DLL stands across every address of its image; so does
/// the main image the launcher mapped. An implemented DLL plugin owns the
/// addresses of the exports its DLL registry carries, and
/// [`plugin_module_for_address`] answers those through the loader's export
/// address index.
///
/// # Returns
/// The owning module's handle, or 0 with `GetLastError` set to
/// `ERROR_MOD_NOT_FOUND` when no loaded module stands across the address.
pub fn get_module_handle_for_address(address: usize) -> usize {
    if address != 0 {
        if let Some(base) = mapped_module_handle_for_address(address) {
            return base;
        }
        let base = main_image_base();
        if base != 0 && address >= base && address < base + main_image_size() {
            return base;
        }
        if let Some(handle) = plugin_module_for_address(address) {
            return handle;
        }
    }
    debug!(
        api = "GetModuleHandleExW",
        address = format_args!("{address:#x}"),
        "no loaded module stands across the address"
    );
    set_last_error(ERROR_MOD_NOT_FOUND);
    0
}

/// The handle of the module-table record whose mapped image stands across
/// `address`, or `None` when the table holds no such record. A
/// plugin-backed record names no image to stand across anything.
fn mapped_module_handle_for_address(address: usize) -> Option<usize> {
    module_table()
        .lock()
        .unwrap()
        .iter()
        .find(|module| {
            !module.plugin_backed && address >= module.base && address < module.base + module.size
        })
        .map(|module| module.base)
}

/// The loader's reverse index from registered export addresses to their
/// module: a DLL plugin hands out its exports as host addresses inside the
/// provider library that implements them, and the guest passes those same
/// addresses back to `GetModuleHandleExW(FROM_ADDRESS)`. The index maps
/// every registered export address of every plugin-backed module in the
/// table to that module's handle, filled once per DLL name at the first
/// address query that needs it.
// Owner: the loader's `GetModuleHandleExW(FROM_ADDRESS)` lane — every
// registered export address of every plugin-backed module maps to its
// module handle, a row of the module table's handle space. The rows ride
// the run's session state bundle (issue #88, roadmap R10b).
fn plugin_export_addresses() -> &'static Mutex<HashMap<usize, usize>> {
    rine_types::session_state::state_cell(|| Mutex::new(HashMap::new()))
}

/// The DLL names whose registered export addresses the index already
/// carries: a later query asks the DLL registry once per name.
///
/// Owner: the same `GetModuleHandleExW(FROM_ADDRESS)` index bookkeeping —
/// which DLL names it has filled. It addresses no handle space of its own;
/// the rows ride the run's session state bundle (issue #88, roadmap R10b).
fn plugin_indexed_dlls() -> &'static Mutex<HashSet<String>> {
    rine_types::session_state::state_cell(|| Mutex::new(HashSet::new()))
}

/// The handle of the plugin-backed module whose DLL registry registered an
/// export at `address`. The module table records a plugin-backed module at
/// the name's first load or lookup, and the index fills itself from the DLL
/// registry once per such name: a later query answers from the index
/// instead of reading the registry again.
fn plugin_module_for_address(address: usize) -> Option<usize> {
    let plugin_backed: Vec<(String, usize)> = module_table()
        .lock()
        .unwrap()
        .iter()
        .filter(|module| module.plugin_backed)
        .map(|module| (module.name.clone(), module.base))
        .collect();

    let mut index = plugin_export_addresses().lock().unwrap();
    let mut indexed = plugin_indexed_dlls().lock().unwrap();
    for (dll_name, handle) in plugin_backed {
        if !indexed.contains(dll_name.as_str()) {
            for export_address in dll_plugins().export_addresses(&dll_name) {
                index.insert(export_address, handle);
            }
            indexed.insert(dll_name);
        }
    }
    index.get(&address).copied()
}

/// The handle of the main image: the exe the launcher mapped. The launcher
/// publishes its base in the environment the plugin's copy of the loader
/// reads: this copy never sees the launcher's `LoadedImage`.
///
/// # Returns
/// The main image's handle (its guest-visible base), or 0 with
/// `GetLastError` set when the launcher published no base.
pub fn main_image_handle() -> usize {
    let base = main_image_base();
    if base == 0 {
        set_last_error(ERROR_MOD_NOT_FOUND);
    }
    base
}

/// The main image's guest-visible base, read once from the launcher's
/// published environment.
fn main_image_base() -> usize {
    // Owner: the launcher's published environment channel. Stays
    // process-wide: it names this process's own main image, one image per
    // process; the cell holds a base address, no handle space.
    static MAIN_IMAGE: OnceLock<usize> = OnceLock::new();
    *MAIN_IMAGE.get_or_init(|| {
        std::env::var("RINE_MAIN_IMAGE_BASE")
            .ok()
            .unwrap_or_default()
            .parse::<usize>()
            .unwrap_or_else(|e| {
                warn!(api = "GetModuleHandle", error = %e, "the launcher published no readable main image base");
                0
            })
    })
}

/// The main image's mapped range: its guest-visible base and its size, both
/// zero when the launcher published neither. The region table reads this to
/// seed the image's record, so a probe inside the image answers an image
/// region.
pub fn main_image_region() -> (usize, usize) {
    (main_image_base(), main_image_size())
}

/// The main image's mapped size in bytes, read once from the environment
/// the launcher publishes beside the base. An address belongs to the image
/// only inside both bounds (issue #18).
fn main_image_size() -> usize {
    // Owner: the launcher's published environment channel, beside the
    // base; stays process-wide. A size, no handle space.
    static MAIN_IMAGE_SIZE: OnceLock<usize> = OnceLock::new();
    *MAIN_IMAGE_SIZE.get_or_init(|| {
        std::env::var("RINE_MAIN_IMAGE_SIZE")
            .ok()
            .unwrap_or_default()
            .parse::<usize>()
            .unwrap_or_else(|e| {
                warn!(api = "GetModuleHandleExW", error = %e, "the launcher published no readable main image size");
                0
            })
    })
}

// ---------------------------------------------------------------------------
// CreateProcess helpers
// ---------------------------------------------------------------------------

/// Split a command line respecting double-quote grouping (simplified
/// Windows `CommandLineToArgvW` rules).
pub fn split_cmd_line(s: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;

    for c in s.chars() {
        match c {
            '"' => in_quotes = !in_quotes,
            ' ' | '\t' if !in_quotes => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(c),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

/// Parse a Windows ANSI environment block (null-separated, double-null
/// terminated) into key→value pairs.
///
/// # Arguments
/// * `ptr` - Pointer to the start of the environment block.
///   Must be null or point to a valid block of memory containing
///   null-separated "KEY=VALUE" strings, terminated by an additional null
///   character (i.e. two consecutive nulls at the end).
///
/// # Safety
/// * `ptr` must be null or point to a valid environment block as described above.
/// * The caller must ensure that the memory pointed to by `ptr` remains valid for
///   the duration of the call and that it is properly null-terminated to avoid reading out of bounds.
pub unsafe fn parse_env_block(ptr: *const u8) -> HashMap<String, String> {
    let mut env = HashMap::new();
    if ptr.is_null() {
        return env;
    }
    let mut offset = 0usize;
    loop {
        let start = offset;

        while unsafe { *ptr.add(offset) } != 0 {
            offset += 1;
        }

        if offset == start {
            break;
        }

        let bytes = unsafe { std::slice::from_raw_parts(ptr.add(start), offset - start) };
        if let Ok(s) = std::str::from_utf8(bytes)
            && let Some(eq) = s.find('=')
        {
            let (k, v) = s.split_at(eq);
            env.insert(k.to_string(), v[1..].to_string());
        }
        offset += 1;
    }
    env
}

/// Parse a wide (UTF-16LE) Windows environment block.
///
/// # Arguments
/// * `ptr` - Pointer to the start of the environment block.
///   Must be null or point to a valid block of memory containing
///   null-separated "KEY=VALUE" strings, terminated by an additional null
///   character (i.e. two consecutive nulls at the end).
///
/// # Safety
/// * `ptr` must be null or point to a valid environment block as described above.
/// * The caller must ensure that the memory pointed to by `ptr` remains valid for
///   the duration of the call and that it is properly null-terminated to avoid reading out of bounds.
pub unsafe fn parse_env_block_wide(ptr: *const u16) -> HashMap<String, String> {
    let mut env = HashMap::new();
    if ptr.is_null() {
        return env;
    }
    let mut offset = 0usize;
    loop {
        let start = offset;
        while unsafe { *ptr.add(offset) } != 0 {
            offset += 1;
        }
        if offset == start {
            break;
        }
        let slice = unsafe { std::slice::from_raw_parts(ptr.add(start), offset - start) };
        let s = String::from_utf16_lossy(slice);
        if let Some(eq) = s.find('=') {
            let (k, v) = s.split_at(eq);
            env.insert(k.to_string(), v[1..].to_string());
        }
        offset += 1;
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEST_GUARD: Mutex<()> = Mutex::new(());
    static FILTER_CALL_COUNT: AtomicUsize = AtomicUsize::new(0);
    static LAST_EXCEPTION_PTR: AtomicUsize = AtomicUsize::new(usize::MAX);

    fn record_filter_call(exception_ptr: usize) -> i32 {
        LAST_EXCEPTION_PTR.store(exception_ptr, Ordering::SeqCst);
        FILTER_CALL_COUNT.fetch_add(1, Ordering::SeqCst);
        1
    }

    #[test]
    fn terminate_process_answers_foreign_process_handles_as_ntdll_does_today() {
        // The warning branch of ADR-0001: a handed-in handle naming some
        // other process terminates nothing, and the caller gets FALSE with
        // the warning `NtTerminateProcess` answers today.
        assert_eq!(terminate_process(HANDLE::from_raw(0x1234), 7), BOOL::FALSE);
    }

    #[cfg(all(target_arch = "x86", target_pointer_width = "32"))]
    unsafe extern "stdcall" fn test_top_level_filter(exception_ptr: usize) -> i32 {
        record_filter_call(exception_ptr)
    }

    #[cfg(not(all(target_arch = "x86", target_pointer_width = "32")))]
    unsafe extern "win64" fn test_top_level_filter(exception_ptr: usize) -> i32 {
        record_filter_call(exception_ptr)
    }

    // ── split_cmd_line ───────────────────────────────────────────

    #[test]
    fn split_simple() {
        assert_eq!(split_cmd_line("foo bar baz"), vec!["foo", "bar", "baz"]);
    }

    #[test]
    fn split_empty() {
        assert!(split_cmd_line("").is_empty());
    }

    #[test]
    fn split_quoted_spaces() {
        assert_eq!(
            split_cmd_line(r#""C:\Program Files\app.exe" --flag"#),
            vec![r"C:\Program Files\app.exe", "--flag"]
        );
    }

    #[test]
    fn split_multiple_spaces() {
        assert_eq!(split_cmd_line("a   b\tc"), vec!["a", "b", "c"]);
    }

    // ── parse_env_block ─────────────────────────────────────────

    #[test]
    fn env_block_null() {
        let env = unsafe { parse_env_block(std::ptr::null()) };
        assert!(env.is_empty());
    }

    #[test]
    fn env_block_single() {
        let block = b"FOO=bar\0\0";
        let env = unsafe { parse_env_block(block.as_ptr()) };
        assert_eq!(env.get("FOO").unwrap(), "bar");
        assert_eq!(env.len(), 1);
    }

    #[test]
    fn env_block_multiple() {
        let block = b"A=1\0B=2\0C=hello\0\0";
        let env = unsafe { parse_env_block(block.as_ptr()) };
        assert_eq!(env.len(), 3);
        assert_eq!(env["A"], "1");
        assert_eq!(env["B"], "2");
        assert_eq!(env["C"], "hello");
    }

    // ── parse_env_block_wide ────────────────────────────────────

    #[test]
    fn env_block_wide_null() {
        let env = unsafe { parse_env_block_wide(std::ptr::null()) };
        assert!(env.is_empty());
    }

    #[test]
    fn env_block_wide_single() {
        let block: Vec<u16> = "KEY=val\0\0".encode_utf16().collect();
        let env = unsafe { parse_env_block_wide(block.as_ptr()) };
        assert_eq!(env.get("KEY").unwrap(), "val");
    }

    // ── load_library_exw and get_proc_address ───────────────────

    fn address_dllmain(address: usize) -> WinApiFunc {
        // A test stand-in: never calls through the address.
        unsafe { std::mem::transmute::<usize, WinApiFunc>(address) }
    }

    fn dummy_dllmain(_entry: usize, _module_base: usize, _reason: u32) {}

    static TEST_ABI: LoaderAbi = LoaderAbi {
        func_for_address: address_dllmain,
        call_pe32plus_dllmain: dummy_dllmain,
        call_pe32_dllmain: dummy_dllmain,
    };

    static LAST_DLLMAIN_REASON: AtomicUsize = AtomicUsize::new(usize::MAX);

    fn record_dllmain(_entry: usize, _module_base: usize, reason: u32) {
        LAST_DLLMAIN_REASON.store(reason as usize, Ordering::SeqCst);
    }

    static RECORD_ABI: LoaderAbi = LoaderAbi {
        func_for_address: address_dllmain,
        call_pe32plus_dllmain: record_dllmain,
        call_pe32_dllmain: record_dllmain,
    };

    fn pushed_mapped_module(
        name: &str,
        base: usize,
        reference_count: usize,
        format: Option<PeFormat>,
    ) {
        module_table().lock().unwrap().push(MappedModule {
            base,
            size: 0x1000,
            name: name.to_owned(),
            reference_count,
            plugin_backed: false,
            entry_rva: 0x10,
            format,
            image: None,
            parsed_pe: None,
        });
    }

    #[test]
    fn load_library_exw_rejects_unsupported_flags() {
        // A flag mix that neither zero nor `DONT_RESOLVE_DLL_REFERENCES`
        // answers for maps nothing and says so.
        assert_eq!(
            unsafe { load_library_exw("none.dll", 0x0000_0040, &TEST_ABI) },
            0
        );
        assert_eq!(get_last_error(), ERROR_CALL_NOT_IMPLEMENTED);
    }

    #[test]
    fn load_library_exw_reports_a_missing_dll() {
        assert_eq!(
            unsafe {
                load_library_exw(
                    "rine_no_such_dll.dll",
                    DONT_RESOLVE_DLL_REFERENCES,
                    &TEST_ABI,
                )
            },
            0
        );
        assert_eq!(get_last_error(), ERROR_MOD_NOT_FOUND);
    }

    #[test]
    fn mapping_a_module_name_twice_returns_one_handle() {
        // The table answer, no file mapped: a name already registered hands
        // back its handle instead of mapping the DLL a second time, and the
        // second load bumps the one reference count the handle shares.
        let _guard = TEST_GUARD.lock().unwrap();
        module_table().lock().unwrap().push(MappedModule {
            base: 0x1000_0000,
            size: 0x1000,
            name: "table_backed_module.dll".to_owned(),
            reference_count: 1,
            plugin_backed: false,
            entry_rva: 0,
            format: None,
            image: None,
            parsed_pe: None,
        });
        assert_eq!(
            unsafe { load_library("table_backed_module.dll", &TEST_ABI) },
            0x1000_0000
        );
        let table = module_table().lock().unwrap();
        let module = table
            .iter()
            .find(|module| module.name == "table_backed_module.dll")
            .expect("the module table holds the mapped module");
        assert_eq!(
            module.reference_count, 2,
            "the second load takes a reference"
        );
    }

    #[test]
    fn get_proc_address_reports_an_unmapped_module() {
        let _guard = TEST_GUARD.lock().unwrap();
        assert_eq!(unsafe { get_proc_address(usize::MAX, "any_export") }, 0);
        assert_eq!(get_last_error(), ERROR_MOD_NOT_FOUND);
    }

    // ── ordinal-number lookups ──────────────────────────────────

    /// A mapped image whose export table numbers its exports: ordinal 1
    /// names the `Named` export through the name table, and ordinal 2
    /// names a function-table slot no name table entry mentions — the
    /// ordinal-only shape a hand-built ordinal import reaches rine with.
    fn ordinal_exports_image(module: &str) -> Vec<u8> {
        const PE_SIG_OFFSET: usize = 0x80;
        const EXPORT_RVA: usize = 0x200;
        const DLL_NAME_RVA: usize = 0x230;
        const FUNCTIONS_RVA: usize = 0x400;
        const NAMES_RVA: usize = 0x420;
        const NAME_ORDINALS_RVA: usize = 0x440;
        const NAME_STRING_RVA: usize = 0x700;

        fn write_u32(image: &mut [u8], offset: usize, value: u32) {
            image[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }

        fn write_u16(image: &mut [u8], offset: usize, value: u16) {
            image[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
        }

        fn write_str(image: &mut [u8], offset: usize, value: &str) {
            image[offset..offset + value.len()].copy_from_slice(value.as_bytes());
            image[offset + value.len()] = 0;
        }

        let mut image = vec![0u8; 0x1000];
        image[0..2].copy_from_slice(b"MZ");
        write_u32(&mut image, 0x3C, PE_SIG_OFFSET as u32);
        write_u32(&mut image, PE_SIG_OFFSET, 0x0000_4550);
        write_u16(&mut image, PE_SIG_OFFSET + 20, 0xF0);

        let optional = PE_SIG_OFFSET + 24;
        write_u16(&mut image, optional, 0x20B);
        let data_directories = optional + 112;
        write_u32(&mut image, data_directories, EXPORT_RVA as u32);
        write_u32(&mut image, data_directories + 4, 0x100);

        write_u32(&mut image, EXPORT_RVA + 0x0C, DLL_NAME_RVA as u32);
        // The table's own base: ordinal 1 is function-table entry 0.
        write_u32(&mut image, EXPORT_RVA + 0x10, 1);
        write_u32(&mut image, EXPORT_RVA + 0x14, 2); // NumberOfFunctions
        write_u32(&mut image, EXPORT_RVA + 0x18, 1); // NumberOfNames
        write_u32(&mut image, EXPORT_RVA + 0x1C, FUNCTIONS_RVA as u32);
        write_u32(&mut image, EXPORT_RVA + 0x20, NAMES_RVA as u32);
        write_u32(&mut image, EXPORT_RVA + 0x24, NAME_ORDINALS_RVA as u32);
        write_str(&mut image, DLL_NAME_RVA, module);

        // Ordinal 1: named, and ordinal 2: named by number alone.
        write_u32(&mut image, FUNCTIONS_RVA, 0x600);
        write_u32(&mut image, FUNCTIONS_RVA + 4, 0x700);
        write_u32(&mut image, NAMES_RVA, NAME_STRING_RVA as u32);
        write_u16(&mut image, NAME_ORDINALS_RVA, 0);
        write_str(&mut image, NAME_STRING_RVA, "Named");

        image
    }

    #[test]
    fn get_proc_address_by_ordinal_answers_a_mapped_module() {
        // The ordinal counts off the table's own base, and a name the
        // module never names answers by number all the same.
        let _guard = TEST_GUARD.lock().unwrap();
        let image = ordinal_exports_image("dll_unit_ordinals.dll");
        let base = image.as_ptr() as usize;
        push_image_module("dll_unit_ordinals.dll", &image);

        assert_eq!(
            unsafe { get_proc_address_by_ordinal(base, 1) },
            base + 0x600,
            "the ordinal of a named export answers"
        );
        assert_eq!(
            unsafe { get_proc_address_by_ordinal(base, 2) },
            base + 0x700,
            "the ordinal of an export no name names answers too"
        );

        // Ordinal 0 sits below the table's base, ordinal 3 past its two
        // slots: neither answers, and neither hands out a stub address.
        assert_eq!(unsafe { get_proc_address_by_ordinal(base, 0) }, 0);
        assert_eq!(get_last_error(), ERROR_PROC_NOT_FOUND);
        assert_eq!(unsafe { get_proc_address_by_ordinal(base, 3) }, 0);
        assert_eq!(get_last_error(), ERROR_PROC_NOT_FOUND);
    }

    #[test]
    fn get_proc_address_by_ordinal_reports_an_unmapped_module() {
        let _guard = TEST_GUARD.lock().unwrap();
        assert_eq!(unsafe { get_proc_address_by_ordinal(usize::MAX, 1) }, 0);
        assert_eq!(get_last_error(), ERROR_MOD_NOT_FOUND);
    }

    #[test]
    fn get_proc_address_by_ordinal_refuses_a_missing_plugin_ordinal() {
        // A plugin-backed module answers the registry, and an ordinal no
        // plugin declares answers 0 with an accurate error: rine never
        // hands out the stub address the lookup names.
        let _guard = TEST_GUARD.lock().unwrap();
        module_table().lock().unwrap().push(MappedModule {
            base: 0x3100_0000,
            size: 0,
            name: "dll_unit_ordinal_plugin.dll".to_owned(),
            reference_count: 1,
            plugin_backed: true,
            entry_rva: 0,
            format: None,
            image: None,
            parsed_pe: None,
        });
        assert_eq!(unsafe { get_proc_address_by_ordinal(0x3100_0000, 7) }, 0);
        assert_eq!(get_last_error(), ERROR_PROC_NOT_FOUND);
    }

    // ── ordinal imports of a mapped DLL ─────────────────────────

    #[test]
    fn resolve_mapped_import_answers_a_mapped_dlls_ordinal_by_number() {
        // A hand-built import library names the mapped DLL's export by
        // number: the loader counts that number off the image's own ordinal
        // base into its function table, name table and no name table entry
        // included (issue #21).
        let _guard = TEST_GUARD.lock().unwrap();
        let image = ordinal_exports_image("dll_unit_import_ordinals.dll");
        let base = image.as_ptr() as usize;
        push_image_module("dll_unit_import_ordinals.dll", &image);

        // Ordinal 1 names `Named`, and ordinal 2 names a function-table slot
        // no name mentions.
        let found = resolve_mapped_import(
            "dll_unit_import_ordinals.dll",
            ImportedFunction::Ordinal(2),
            &TEST_ABI,
        );
        let address = match found {
            LookupResult::Found(func) => func as usize,
            other => panic!("the ordinal import answers the mapped image, not {other:?}"),
        };
        assert_eq!(address, base + 0x700);

        // Ordinal 5 sits past the table's two slots: nothing in the mapped
        // image answers, the plugin lookup answers unimplemented, and the
        // load fails with `ERROR_PROC_NOT_FOUND`.
        assert!(matches!(
            resolve_mapped_import(
                "dll_unit_import_ordinals.dll",
                ImportedFunction::Ordinal(5),
                &TEST_ABI
            ),
            LookupResult::Unimplemented(_)
        ));
    }

    // ── forwarded exports ───────────────────────────────────────

    #[test]
    fn forwarder_parts_answers_both_spell_forms() {
        assert_eq!(
            forwarder_parts("dll_add!dll_add"),
            Some(("dll_add", "dll_add"))
        );
        assert_eq!(
            forwarder_parts("kernel32.LocalAlloc"),
            Some(("kernel32", "LocalAlloc"))
        );
    }

    #[test]
    fn forwarder_parts_refuses_the_incomplete_forms() {
        assert_eq!(forwarder_parts("no separator"), None);
        assert_eq!(forwarder_parts("!Missing"), None);
        assert_eq!(forwarder_parts("dll!"), None);
    }

    /// A mapped image whose export table answers with forwarded exports,
    /// laid out the way a PE export reader reads one: the function-table
    /// entries pointing inside the export directory's own range name
    /// forwarders, the entries outside it name function addresses.
    fn forwarding_image(module: &str, exports: &[(&str, Option<&str>)]) -> Vec<u8> {
        const PE_SIG_OFFSET: usize = 0x80;
        const EXPORT_RVA: usize = 0x200;
        const DLL_NAME_RVA: usize = 0x230;
        const FORWARDER_STRINGS_RVA: usize = 0x250;
        const FUNCTIONS_RVA: usize = 0x400;
        const NAMES_RVA: usize = 0x420;
        const NAME_ORDINALS_RVA: usize = 0x440;
        const NAMES_STRINGS_RVA: usize = 0x700;

        fn write_u32(image: &mut [u8], offset: usize, value: u32) {
            image[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }

        fn write_u16(image: &mut [u8], offset: usize, value: u16) {
            image[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
        }

        fn write_str(image: &mut [u8], offset: usize, value: &str) {
            image[offset..offset + value.len()].copy_from_slice(value.as_bytes());
            image[offset + value.len()] = 0;
        }

        let mut image = vec![0u8; 0x1000];
        image[0..2].copy_from_slice(b"MZ");
        write_u32(&mut image, 0x3C, PE_SIG_OFFSET as u32);
        write_u32(&mut image, PE_SIG_OFFSET, 0x0000_4550);
        write_u16(&mut image, PE_SIG_OFFSET + 20, 0xF0);

        let optional = PE_SIG_OFFSET + 24;
        write_u16(&mut image, optional, 0x20B);
        let data_directories = optional + 112;
        write_u32(&mut image, data_directories, EXPORT_RVA as u32);
        // The directory's range spans the forwarder strings and nothing
        // else: a function-table entry inside it reads as a forwarder.
        write_u32(&mut image, data_directories + 4, 0x100);

        write_u32(&mut image, EXPORT_RVA + 0x0C, DLL_NAME_RVA as u32);
        write_u32(&mut image, EXPORT_RVA + 0x14, exports.len() as u32);
        write_u32(&mut image, EXPORT_RVA + 0x18, exports.len() as u32);
        write_u32(&mut image, EXPORT_RVA + 0x1C, FUNCTIONS_RVA as u32);
        write_u32(&mut image, EXPORT_RVA + 0x20, NAMES_RVA as u32);
        write_u32(&mut image, EXPORT_RVA + 0x24, NAME_ORDINALS_RVA as u32);
        write_str(&mut image, DLL_NAME_RVA, module);

        let mut forwarder_rvas = Vec::new();
        let mut cursor = FORWARDER_STRINGS_RVA;
        for item in exports {
            match item.1 {
                // Inside the directory's own range the entry is a forwarder.
                Some(forwarder) => {
                    write_str(&mut image, cursor, forwarder);
                    forwarder_rvas.push(cursor as u32);
                    cursor += forwarder.len() + 1;
                }
                // Outside it the entry names a function RVA.
                None => forwarder_rvas.push(0x600),
            }
        }
        for (which, (name, _)) in exports.iter().enumerate() {
            let name_rva = NAMES_STRINGS_RVA + which * 0x20;
            write_str(&mut image, name_rva, name);
            write_u32(&mut image, NAMES_RVA + which * 4, name_rva as u32);
            write_u32(&mut image, FUNCTIONS_RVA + which * 4, forwarder_rvas[which]);
            write_u16(&mut image, NAME_ORDINALS_RVA + which * 2, which as u16);
        }

        image
    }

    fn push_image_module(table_name: &str, image: &[u8]) {
        module_table().lock().unwrap().push(MappedModule {
            base: image.as_ptr() as usize,
            size: image.len(),
            name: table_name.to_owned(),
            reference_count: 1,
            plugin_backed: false,
            entry_rva: 0,
            format: None,
            image: None,
            parsed_pe: None,
        });
    }

    #[test]
    fn forwarded_exports_resolve_through_mapped_modules() {
        // The forward lands in the target module's export table: a plain
        // forward answers its address, a chain follows the second forwarder,
        // a forwarder naming its own export is refused at the chain limit,
        // and a chain naming a module rine cannot load answers nowhere.
        let _guard = TEST_GUARD.lock().unwrap();

        let target = forwarding_image("dll_unit_forward_target.dll", &[("Inner", None)]);
        let forwarder = forwarding_image(
            "dll_unit_forwarder.dll",
            &[
                ("Outer", Some("dll_unit_forward_target.dll!Inner")),
                ("Loop", Some("dll_unit_forwarder.dll!Loop")),
                ("Broken", Some("dll_unit_missing_target.dll!Inner")),
                ("Missing", Some("dll_unit_forward_target.dll!Absent")),
            ],
        );
        let target_base = target.as_ptr() as usize;
        push_image_module("dll_unit_forward_target.dll", &target);
        push_image_module("dll_unit_forwarder.dll", &forwarder);

        assert_eq!(
            unsafe { resolve_forwarded_export("dll_unit_forwarder.dll!Outer") },
            Some(target_base + 0x600)
        );
        assert_eq!(
            unsafe { resolve_forwarded_export("dll_unit_forwarder.dll!Broken") },
            None
        );
        assert_eq!(
            unsafe { resolve_forwarded_export("dll_unit_forwarder.dll!Loop") },
            None
        );
        assert_eq!(
            unsafe { resolve_forwarded_export("dll_unit_forwarder.dll!Missing") },
            None
        );
        assert_eq!(
            unsafe { resolve_forwarded_export("dll_unit_never_loaded.dll!Inner") },
            None
        );
    }

    #[test]
    fn get_module_handle_reports_an_unknown_name() {
        let _guard = TEST_GUARD.lock().unwrap();
        assert_eq!(get_module_handle("nothing_like_this_module.dll"), 0);
        assert_eq!(get_last_error(), ERROR_MOD_NOT_FOUND);
    }

    #[test]
    fn get_module_handle_answers_a_recorded_module_by_another_spelling() {
        let _guard = TEST_GUARD.lock().unwrap();
        module_table().lock().unwrap().push(MappedModule {
            base: 0x2000_0000,
            size: 0x1000,
            name: "recorded_spelling.dll".to_owned(),
            reference_count: 1,
            plugin_backed: false,
            entry_rva: 0,
            format: None,
            image: None,
            parsed_pe: None,
        });
        // Case and extension aside, and the path the record was keyed by
        // dropped: every spelling answers the one handle, and no load and
        // no reference ride along.
        assert_eq!(get_module_handle("RECORDED_SPELLING"), 0x2000_0000);
        assert_eq!(
            get_module_handle("sub/dir/RECORDED_SPELLING.Dll"),
            0x2000_0000
        );
        let table = module_table().lock().unwrap();
        let module = table
            .iter()
            .find(|module| module.name == "recorded_spelling.dll")
            .expect("the answered lookup added no record of its own");
        assert_eq!(module.reference_count, 1, "the lookup takes no reference");
    }

    #[test]
    fn address_inside_a_recorded_mapped_module_answers_its_handle() {
        // The FROM_ADDRESS answer (issue #18): a mapped DLL stands across
        // every address in its image, so interior addresses name its one
        // handle — the base inclusive, the size exclusive.
        let _guard = TEST_GUARD.lock().unwrap();
        module_table().lock().unwrap().push(MappedModule {
            base: 0x0410_0000,
            size: 0x2000,
            name: "address_owner.dll".to_owned(),
            reference_count: 1,
            plugin_backed: false,
            entry_rva: 0,
            format: None,
            image: None,
            parsed_pe: None,
        });
        assert_eq!(get_module_handle_for_address(0x0410_0000), 0x0410_0000);
        assert_eq!(get_module_handle_for_address(0x0410_0120), 0x0410_0000);
        assert_eq!(get_module_handle_for_address(0x0410_1fff), 0x0410_0000);
        let table = module_table().lock().unwrap();
        let record = table
            .iter()
            .find(|record| record.name == "address_owner.dll")
            .expect("the query left its own record behind");
        assert_eq!(
            record.reference_count, 1,
            "the address query takes no reference"
        );
        drop(table);
        assert_eq!(get_module_handle_for_address(0x0410_2000), 0);
        assert_eq!(get_last_error(), ERROR_MOD_NOT_FOUND);
    }

    #[test]
    fn address_outside_every_loaded_module_reports_mod_not_found() {
        // No loaded module stands across the address: FALSE with an
        // accurate last error, and a NULL address belongs to no module
        // either (issue #18).
        let _guard = TEST_GUARD.lock().unwrap();
        assert_eq!(get_module_handle_for_address(0xdead_beef), 0);
        assert_eq!(get_last_error(), ERROR_MOD_NOT_FOUND);
        assert_eq!(get_module_handle_for_address(0), 0);
        assert_eq!(get_last_error(), ERROR_MOD_NOT_FOUND);
    }

    #[test]
    fn plugin_backed_modules_answer_lookups_from_the_registry() {
        // The handle names no mapping: the lookup reads the plugin's export
        // table, and an export that table lacks fails with an accurate
        // error rather than searching the disk file of the same name.
        let _guard = TEST_GUARD.lock().unwrap();
        module_table().lock().unwrap().push(MappedModule {
            base: 0x3000_0000,
            size: 0,
            name: "plugin_backed_module.dll".to_owned(),
            reference_count: 1,
            plugin_backed: true,
            entry_rva: 0,
            format: None,
            image: None,
            parsed_pe: None,
        });
        assert_eq!(get_module_handle("plugin_backed_module"), 0x3000_0000);
        assert_eq!(unsafe { get_proc_address(0x3000_0000, "any_export") }, 0);
        assert_eq!(get_last_error(), ERROR_PROC_NOT_FOUND);
    }

    #[test]
    fn free_library_detaches_at_the_last_reference() {
        // The reference count is one record per handle: `FreeLibrary` drops
        // one load reference at a time, and the last one runs the detach
        // notification inside the image before the record — and with it the
        // name and address lookups — leave the table.
        let _guard = TEST_GUARD.lock().unwrap();
        LAST_DLLMAIN_REASON.store(usize::MAX, Ordering::SeqCst);
        pushed_mapped_module(
            "refcounted_detach.dll",
            0x5500_0000,
            2,
            Some(PeFormat::Pe32Plus),
        );

        // One reference still outstanding: no detach ran, and the module
        // answers name and address lookups as before.
        assert!(unsafe { free_library(0x5500_0000, &RECORD_ABI) } == BOOL::TRUE);
        assert_eq!(LAST_DLLMAIN_REASON.load(Ordering::SeqCst), usize::MAX);
        assert_eq!(get_module_handle("refcounted_detach"), 0x5500_0000);

        // The last reference detaches, then answers nothing.
        assert!(unsafe { free_library(0x5500_0000, &RECORD_ABI) } == BOOL::TRUE);
        assert_eq!(
            LAST_DLLMAIN_REASON.load(Ordering::SeqCst),
            DLL_PROCESS_DETACH as usize
        );
        assert_eq!(get_module_handle("refcounted_detach"), 0);
        assert_eq!(get_last_error(), ERROR_MOD_NOT_FOUND);
        assert_eq!(get_module_handle_for_address(0x5500_0000), 0);
        assert_eq!(get_last_error(), ERROR_MOD_NOT_FOUND);
        unsafe { get_proc_address(0x5500_0000, "any_export") };
        assert_eq!(get_last_error(), ERROR_MOD_NOT_FOUND);

        // Over-decrementing the freed handle fails clean, it never crashes
        // and reaches no other module (the main image answers nothing).
        assert!(unsafe { free_library(0x5500_0000, &RECORD_ABI) } == BOOL::FALSE);
        assert_eq!(get_last_error(), ERROR_MOD_NOT_FOUND);
    }

    #[test]
    fn free_library_of_an_unanswered_handle_leaves_live_modules_alone() {
        let _guard = TEST_GUARD.lock().unwrap();
        LAST_DLLMAIN_REASON.store(usize::MAX, Ordering::SeqCst);
        pushed_mapped_module(
            "live_after_bad_free.dll",
            0x5600_0000,
            1,
            Some(PeFormat::Pe32Plus),
        );

        assert!(unsafe { free_library(0xdead_beef, &RECORD_ABI) } == BOOL::FALSE);
        assert_eq!(get_last_error(), ERROR_MOD_NOT_FOUND);
        assert!(unsafe { free_library(0, &RECORD_ABI) } == BOOL::FALSE);
        assert_eq!(get_last_error(), ERROR_MOD_NOT_FOUND);

        // The live module answers as before: the refused frees touched
        // neither its count nor its entry point.
        assert_eq!(get_module_handle("live_after_bad_free"), 0x5600_0000);
        assert_eq!(get_module_handle_for_address(0x5600_0000), 0x5600_0000);
        assert_eq!(LAST_DLLMAIN_REASON.load(Ordering::SeqCst), usize::MAX);

        assert!(unsafe { free_library(0x5600_0000, &RECORD_ABI) } == BOOL::TRUE);
    }

    #[test]
    fn a_mapping_that_ran_no_attach_gets_no_detach() {
        // A `DONT_RESOLVE_DLL_REFERENCES` mapping answers no notification at
        // either end: its entry point never ran, so `FreeLibrary` unloads it
        // without calling, and the record leaves the table all the same.
        let _guard = TEST_GUARD.lock().unwrap();
        LAST_DLLMAIN_REASON.store(usize::MAX, Ordering::SeqCst);
        pushed_mapped_module("map_only_detach.dll", 0x5700_0000, 1, None);

        assert!(unsafe { free_library(0x5700_0000, &RECORD_ABI) } == BOOL::TRUE);
        assert_eq!(LAST_DLLMAIN_REASON.load(Ordering::SeqCst), usize::MAX);
        assert_eq!(get_module_handle("map_only_detach"), 0);
        assert_eq!(get_last_error(), ERROR_MOD_NOT_FOUND);
    }

    #[test]
    fn main_image_handle_without_a_launcher_answer_is_zero() {
        // The unit test binary ran no launcher: with no base published, the
        // answer is 0 with an accurate last error.
        assert_eq!(main_image_handle(), 0);
        assert_eq!(get_last_error(), ERROR_MOD_NOT_FOUND);
    }

    #[test]
    fn module_name_appends_dll_and_lowercases() {
        assert_eq!(module_name("dll_add"), "dll_add.dll");
        assert_eq!(module_name("sub/dir/DLL_A.DLL"), "dll_a.dll");
    }

    #[test]
    fn unhandled_exception_filter_invoked_when_boundary_panics() {
        let _guard = TEST_GUARD.lock().unwrap();
        FILTER_CALL_COUNT.store(0, Ordering::SeqCst);
        LAST_EXCEPTION_PTR.store(usize::MAX, Ordering::SeqCst);

        let test_filter_ptr = test_top_level_filter as *const () as usize;
        let previous = set_unhandled_exception_filter(test_filter_ptr);

        let panic_result = std::panic::catch_unwind(|| {
            run_with_unhandled_exception_filter(|| {
                panic!("simulate unhandled exception");
            });
        });

        assert!(panic_result.is_err());
        assert_eq!(FILTER_CALL_COUNT.load(Ordering::SeqCst), 1);
        assert_eq!(LAST_EXCEPTION_PTR.load(Ordering::SeqCst), 0);

        let restored_previous = set_unhandled_exception_filter(previous);
        assert_eq!(restored_previous, test_filter_ptr);
    }

    #[test]
    fn the_fault_intake_names_a_windows_exception_code_for_each_host_signal() {
        // ADR-0001's intake table. The exception codes are literals
        // straight from the ADR, and the `si_code` names the intake reads.
        // SIGSEGV answers the access violation, except where it spells a
        // fault the kernel raised itself below.
        for si_code in [si_code_names::SEGV_MAPERR, si_code_names::SEGV_ACCERR] {
            assert_eq!(
                exception_code_for_signal(libc::SIGSEGV, si_code),
                Some(0xC000_0005),
                "SIGSEGV si_code {si_code}"
            );
        }
        // The INT1 lane (issue #31): the kernel spells the `int 1` debug
        // trap a SIGSEGV arriving as SI_KERNEL, since no debug register
        // can attribute it. The dispatcher names the single-step record
        // for what once answered the access violation.
        assert_eq!(
            exception_code_for_signal(libc::SIGSEGV, si_code_names::SI_KERNEL),
            Some(0x8000_0004)
        );
        // The SIGTRAP lanes (issue #31): SIGTRAP joins the fatal signals,
        // and the hardware single-step names the single-step code…
        assert_eq!(
            exception_code_for_signal(libc::SIGTRAP, si_code_names::TRAP_TRACE),
            Some(0x8000_0004)
        );
        // …while the 0xF1 ICEBP debug trap, the kernel's own INT3
        // spelling, and traps sent with no trap number at all (a
        // `kill()` trap, say) answer the breakpoint code.
        for si_code in [si_code_names::TRAP_BRKPT, si_code_names::SI_KERNEL, 0] {
            assert_eq!(
                exception_code_for_signal(libc::SIGTRAP, si_code),
                Some(0x8000_0003),
                "SIGTRAP si_code {si_code}"
            );
        }
        // SIGBUS splits the misaligned access from the unmapped one.
        assert_eq!(
            exception_code_for_signal(libc::SIGBUS, libc::BUS_ADRALN),
            Some(0x8000_0002)
        );
        assert_eq!(
            exception_code_for_signal(libc::SIGBUS, libc::BUS_ADRERR),
            Some(0xC000_0005)
        );
        // SIGILL splits the privileged opcode from the unknown one.
        for si_code in [
            si_code_names::ILL_ILLOPC,
            si_code_names::ILL_ILLOPN,
            si_code_names::ILL_ILLADR,
        ] {
            assert_eq!(
                exception_code_for_signal(libc::SIGILL, si_code),
                Some(0xC000_001D),
                "SIGILL si_code {si_code}"
            );
        }
        assert_eq!(
            exception_code_for_signal(libc::SIGILL, si_code_names::ILL_PRVOPC),
            Some(0xC000_0096)
        );
        // SIGFPE names every arithmetic fault the table spells…
        for (si_code, code) in [
            (si_code_names::FPE_INTDIV, 0xC000_0094),
            (si_code_names::FPE_INTOVF, 0xC000_0095),
            (si_code_names::FPE_FLTDIV, 0xC000_008E),
            (si_code_names::FPE_FLTOVF, 0xC000_0091),
            (si_code_names::FPE_FLTUND, 0xC000_0093),
            (si_code_names::FPE_FLTRES, 0xC000_008F),
            (si_code_names::FPE_FLTINV, 0xC000_0090),
            (si_code_names::FPE_FLTSUB, 0xC000_0090),
        ] {
            assert_eq!(
                exception_code_for_signal(libc::SIGFPE, si_code),
                Some(code),
                "SIGFPE si_code {si_code}"
            );
        }
        // …and the divide default for an unnamed fault spelling.
        assert_eq!(
            exception_code_for_signal(libc::SIGFPE, 0),
            Some(0xC000_0094)
        );
    }

    #[test]
    fn a_host_abort_names_no_record_and_keeps_the_crash_lane() {
        // The ADR keeps SIGABRT on the crash path but names no Windows
        // exception code for it.
        assert_eq!(exception_code_for_signal(libc::SIGABRT, 0), None);
    }

    #[test]
    fn only_a_memory_fault_names_a_fault_address() {
        assert_eq!(
            fault_address_for_signal(libc::SIGSEGV, si_code_names::SEGV_MAPERR, 0xdead),
            0xdead
        );
        assert_eq!(fault_address_for_signal(libc::SIGBUS, 0, 0xdead), 0xdead);
        // The faults whose intake answers carry no address answer 0, the
        // schema's null marker for the run that cannot name one.
        assert_eq!(fault_address_for_signal(libc::SIGILL, 0, 0xdead), 0);
        assert_eq!(fault_address_for_signal(libc::SIGFPE, 0, 0xdead), 0);
        // The SIGTRAP lanes (issue #31): the kernel hands along the
        // probe's own instruction pointer, which names no guest address.
        assert_eq!(fault_address_for_signal(libc::SIGTRAP, 2, 0xdead), 0);
        // The INT1 lane (issue #31): the SI_KERNEL-spelled SIGSEGV
        // answers the debug trap, not an access, so its address stays 0.
        assert_eq!(
            fault_address_for_signal(libc::SIGSEGV, si_code_names::SI_KERNEL, 0xdead),
            0
        );
    }
}
