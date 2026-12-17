use std::collections::HashMap;
use std::ffi::{CStr, CString, OsStr};
use std::panic::{UnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, OnceLock};

use rine_runtime_core::loader::memory::LoadedImage;
use rine_runtime_core::pe::exports::{self, ExportEntry};
use rine_runtime_core::pe::parser::ParsedPe;
use rine_types::errors::{
    BOOL, ERROR_BAD_FORMAT, ERROR_CALL_NOT_IMPLEMENTED, ERROR_MOD_NOT_FOUND, ERROR_PROC_NOT_FOUND,
};
use rine_types::handles::{
    HANDLE, HandleEntry, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, handle_table,
};
use rine_types::os::{ProcessInformation, StartupInfoA, StartupInfoW};
use rine_types::threading::{ProcessWaitable, STILL_ACTIVE};

use tracing::{debug, warn};

/// Cached command-line strings, built once from `std::env::args`.
pub struct CmdLineCache {
    pub ansi: CString,
    pub wide: Vec<u16>,
}

static CMD_LINE: OnceLock<CmdLineCache> = OnceLock::new();
static UNHANDLED_EXCEPTION_FILTER: AtomicUsize = AtomicUsize::new(0);
static FAULT_HANDLER_GUARD: Mutex<()> = Mutex::new(());

const UNHANDLED_EXCEPTION_FILTER_ENV: &[u8] = b"RINE_UNHANDLED_EXCEPTION_FILTER_PTR\0";
const STARTF_USESHOWWINDOW: u32 = 0x0000_0001;
const STARTF_USESTDHANDLES: u32 = 0x0000_0100;
const SW_SHOWNORMAL: u16 = 1;

const FATAL_SIGNALS: [i32; 5] = [
    libc::SIGSEGV,
    libc::SIGBUS,
    libc::SIGILL,
    libc::SIGFPE,
    libc::SIGABRT,
];

// The last-error value lives in [`rine_types::last_error`] so that every DLL
// image — this one, user32, gdi32 — reports the failure the guest sees
// (issue #5).

pub fn cached_cmd_line() -> &'static CmdLineCache {
    CMD_LINE.get_or_init(|| {
        // Reconstruct a single command-line string from argv, quoting args
        // that contain spaces (matches Windows convention loosely).
        let args: Vec<String> = std::env::args().collect();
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
    })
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
    let code = match child.wait() {
        Ok(s) => s.code().unwrap_or(1) as u32,
        Err(e) => {
            warn!(error = %e, "failed to reap child process");
            1
        }
    };
    exit_code.store(code, Ordering::Release);
    let (lock, cvar) = &*completed;
    let mut done = lock.lock().unwrap();
    *done = true;
    cvar.notify_all();
}

/// A DLL module the loader mapped into the guest's address space.
pub struct MappedModule {
    /// The module's guest-visible image base: the value Win32 hands back as
    /// an `HMODULE`, and the address the guest reads exports at.
    pub base: usize,
    /// Size of the mapped region in bytes.
    pub size: usize,
    /// Module name, lowercased (Windows module names are case-insensitive)
    /// and extension-qualified like the name the guest passed.
    pub name: String,
}

/// The process-wide table of DLL modules rine mapped itself.
///
/// # Handle space
///
/// Module handles form a handle space whose records this table keeps. Its
/// base: handles are guest-visible image base addresses, allocated by the
/// loader's image mapping — Win32's `HMODULE` contract is the module's base
/// address, so unlike most rine handle spaces the handle value is the
/// allocation's address, not a counter id. Its owner: the loader, which
/// maps the module, registers it here, and keeps the mapping alive for the
/// process lifetime until `FreeLibrary` reference counting can unload it.
static MODULE_TABLE: LazyLock<Mutex<Vec<MappedModule>>> = LazyLock::new(|| Mutex::new(Vec::new()));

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

/// The base of the module the table already holds under `file_name`.
fn find_mapped_module(file_name: &str) -> Option<usize> {
    let name = module_name(file_name);
    let table = MODULE_TABLE.lock().unwrap();
    table
        .iter()
        .find(|module| module.name == name)
        .map(|module| module.base)
}

/// Load a DLL with `LoadLibraryExW`'s `DONT_RESOLVE_DLL_REFERENCES`: map
/// the image and apply base relocations, without resolving its imports and
/// without running its `DllMain`, and register the module's handle.
///
/// # Arguments
/// * `file_name` - The name of the DLL to map, searched in the app
///   directory first.
/// * `flags` - The `LoadLibraryExW` flags; only `DONT_RESOLVE_DLL_REFERENCES`
///   has loader support.
///
/// # Safety
/// This function is unsafe because it maps a DLL into the guest's address
/// space while the guest runs. The `file_name` must name a DLL whose image
/// stays mapped for as long as the guest can call through it: the loader
/// forgets the mapping rather than unloading it (see `MODULE_TABLE`'s
/// handle-space notes).
///
/// # Returns
/// The module handle (its guest-visible image base), or 0 on failure, with
/// `GetLastError` set.
///
/// # Notes
/// Missing implementation features:
/// - No flag has loader semantics beyond `DONT_RESOLVE_DLL_REFERENCES`.
/// - The search order is the app directory, then the current directory:
///   rine's DLL plugins, the system directories, and PATH are not consulted.
/// - A DLL already mapped under the same name returns its existing handle;
///   reference counting is not implemented, so `FreeLibrary` never unmaps.
pub unsafe fn load_library_exw(file_name: &str, flags: u32) -> usize {
    if flags != DONT_RESOLVE_DLL_REFERENCES {
        warn!(
            api = "LoadLibraryExW",
            flags, "only DONT_RESOLVE_DLL_REFERENCES has loader support"
        );
        set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
        return 0;
    }

    if let Some(base) = find_mapped_module(file_name) {
        return base;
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
        Ok(parsed) => parsed,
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

    // The spike never resolves the module's imports, so the sections reach
    // their final protections straight after mapping.
    if let Err(e) = image.protect(&parsed.pe) {
        warn!(api = "LoadLibraryExW", path = %path.display(), error = %e, "failed to protect DLL sections");
        set_last_error(ERROR_BAD_FORMAT);
        return 0;
    }

    let base = image.base().as_usize();
    let size = image.size();

    // The loader owns the mapping for the process lifetime: `FreeLibrary`
    // reference counting unloads later (issue #15 family).
    std::mem::forget(image);
    MODULE_TABLE.lock().unwrap().push(MappedModule {
        base,
        size,
        name: module_name(file_name),
    });

    debug!(
        api = "LoadLibraryExW",
        path = %path.display(),
        base = format_args!("{base:#x}"),
        "mapped DLL with DONT_RESOLVE_DLL_REFERENCES"
    );
    base
}

/// Load a DLL into the process's address space.
///
/// # Arguments
/// * `_file_name` - A string slice specifying the name of the DLL to load.
///   If the string does not specify an absolute path, the system searches for the DLL in a specific order of directories.
///   If the function fails to find the DLL, it returns NULL (0).
///
/// # Safety
/// This function is unsafe because it involves raw pointer parameters that must be used correctly by the caller.
/// The caller must ensure that the `library_name` parameter is either null or points to a valid null-terminated
/// ANSI string representing the name of the library to load.
/// Additionally, the caller must handle the returned handle correctly, as it is a raw pointer that may need to
/// be closed with `FreeLibrary` when it is no longer needed. Misuse of the returned handle can lead to resource
/// leaks or other unintended consequences.
///
/// # Returns
/// A handle to the loaded DLL module, or NULL (0) if the function fails to find the DLL.
/// The returned handle can be used in subsequent calls to `GetProcAddress` and `FreeLibrary`.
///
/// # Notes
/// Missing implementation features:
/// - No DLL search-path resolution or module loading is performed.
/// - No module handle/reference-count tracking is maintained.
/// - No integration with loader notifications (`DllMain` process/thread attach)
///   exists.
/// - Failure paths do not set Win32-accurate `GetLastError` values.
pub unsafe fn load_library(_file_name: &str) -> u32 {
    0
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
/// a mapping the loader still holds; no rine code unmaps a module while the
/// guest can call through it (see [`MODULE_TABLE`]'s handle space notes).
///
/// # Returns
/// The export's guest-visible address, or 0 with `GetLastError` set when the
/// module or the export is not found.
///
/// # Notes
/// Missing implementation features:
/// - No module-handle validation beyond the module-table lookup.
/// - No export lookup by ordinal is implemented.
/// - Forwarded-export resolution is not implemented.
pub unsafe fn get_proc_address(module: usize, proc_name: &str) -> usize {
    let Some(size) = MODULE_TABLE
        .lock()
        .unwrap()
        .iter()
        .find(|mapped| mapped.base == module)
        .map(|mapped| mapped.size)
    else {
        set_last_error(ERROR_MOD_NOT_FOUND);
        return 0;
    };

    // SAFETY: the loader registered this mapping and forgets the
    // LoadedImage so it stays mapped for the process lifetime (see
    // MODULE_TABLE's handle space notes).
    let image = unsafe { std::slice::from_raw_parts(module as *const u8, size) };
    match exports::find_export(image, proc_name) {
        Ok(Some(ExportEntry::Address(address))) => {
            debug!(api = "GetProcAddress", proc_name, "export found");
            address
        }
        Ok(Some(ExportEntry::Forwarder(forwarder))) => {
            warn!(
                api = "GetProcAddress",
                forwarder = %forwarder,
                "forwarded exports are not resolved yet"
            );
            set_last_error(ERROR_PROC_NOT_FOUND);
            0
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

/// Free a loaded DLL module.
///
/// # Arguments
/// * `_module` - A handle to the loaded DLL module to be freed.
///   This handle must have been returned by a previous call to `LoadLibraryA` or `LoadLibraryW`.
///
/// # Safety
/// This function is unsafe because it involves raw pointer parameters that must be used correctly by the caller.
/// The caller must ensure that the `module` parameter is a valid handle returned by a previous call
/// to `LoadLibraryA` or `LoadLibraryW`, and that it has not already been freed.
/// Additionally, the caller must handle the return value correctly, as it indicates whether the operation succeeded or failed.
/// Misuse of the returned value can lead to incorrect assumptions about the state of the loaded module and
/// potential resource leaks if the module is not properly freed when it is no longer needed.
///
/// # Returns
/// If the function succeeds, the return value is `BOOL::TRUE`.
/// If the function fails, the return value is `BOOL::FALSE`.
/// To get extended error information, call `GetLastError`.
///
/// # Notes
/// Missing implementation features:
/// - No module-handle validation is performed.
/// - No module reference-count decrement/unload is implemented.
/// - No detach notifications (`DllMain` process/thread detach) are issued.
/// - Failure paths do not set Win32-accurate `GetLastError` values.
pub fn free_library(_module: u32) -> BOOL {
    tracing::warn!(
        api = "FreeLibrary",
        dll = "kernel32",
        "FreeLibrary stub called"
    );
    BOOL::FALSE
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
/// callback returns. `extern "system"` is ABI-correct on Windows and x86-64
/// Linux; on i586 Linux it is cdecl, so there the pointer carries the
/// `stdcall` ABI instead.
#[cfg(all(target_arch = "x86", target_pointer_width = "32"))]
pub type TopLevelExceptionFilter = unsafe extern "stdcall" fn(usize) -> i32;
#[cfg(not(all(target_arch = "x86", target_pointer_width = "32")))]
pub type TopLevelExceptionFilter = unsafe extern "system" fn(usize) -> i32;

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
            let _ = invoke_unhandled_exception_filter(0);
            resume_unwind(payload)
        }
    }
}

extern "C" fn top_level_fault_signal_handler(signal: i32) {
    let _ = invoke_unhandled_exception_filter(0);
    // A guest that faults leaves by `libc::_exit`, which skips every atexit
    // handler where a clean run drops its record. The handler writes the
    // record first, naming the exit code the process terminates with; the
    // idempotence guard leaves a run that already wrote its record alone.
    let exit_code = 128 + signal;
    rine_types::run_record::write_run_record_from_fault_handler(exit_code);
    unsafe {
        libc::_exit(exit_code);
    }
}

fn install_fault_signal_handlers() -> [libc::sighandler_t; FATAL_SIGNALS.len()] {
    let mut previous = [libc::SIG_DFL; FATAL_SIGNALS.len()];

    for (index, signal) in FATAL_SIGNALS.iter().copied().enumerate() {
        let handler = top_level_fault_signal_handler as *const () as usize as libc::sighandler_t;
        let prior = unsafe { libc::signal(signal, handler) };
        previous[index] = prior;
    }

    previous
}

fn restore_fault_signal_handlers(previous: &[libc::sighandler_t; FATAL_SIGNALS.len()]) {
    for (index, signal) in FATAL_SIGNALS.iter().copied().enumerate() {
        unsafe {
            libc::signal(signal, previous[index]);
        }
    }
}

/// Get a module handle by name. Currently only supports NULL (main executable) and returns 0 as a placeholder.
///
/// When `module_name` is NULL, returns the base address of the main
/// executable. For now we return NULL (0) as a placeholder — the loader
/// will need to provide the real image base once entry-point execution
/// is wired up.
///
/// # Arguments
/// * `module_name` - A pointer to a null-terminated ANSI string specifying the module name.
///
/// # Safety
/// `module_name` must be null or a valid null-terminated ANSI string.
///
/// # Returns
/// If `module_name` is NULL, returns 0 as a placeholder for the main executable.
/// For non-NULL `module_name`, also returns 0 as a placeholder since module lookup is not yet implemented.
///
/// # Notes
/// Missing implementation features:
/// - `NULL` input does not yet return the actual main image base.
/// - Name-based module lookup is not implemented.
/// - Case-insensitive Windows module-name matching is not implemented.
/// - No module table integration/reference tracking is performed.
/// - Failure paths do not set Win32-accurate `GetLastError` values.
pub unsafe fn get_module_handle(_module_name: &str) -> usize {
    0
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

    #[cfg(all(target_arch = "x86", target_pointer_width = "32"))]
    unsafe extern "stdcall" fn test_top_level_filter(exception_ptr: usize) -> i32 {
        record_filter_call(exception_ptr)
    }

    #[cfg(not(all(target_arch = "x86", target_pointer_width = "32")))]
    unsafe extern "system" fn test_top_level_filter(exception_ptr: usize) -> i32 {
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

    #[test]
    fn load_library_exw_rejects_unsupported_flags() {
        // Flags other than DONT_RESOLVE_DLL_REFERENCES (including 0, which
        // would run the module's DllMain) map nothing and say so.
        assert_eq!(unsafe { load_library_exw("none.dll", 0) }, 0);
        assert_eq!(get_last_error(), ERROR_CALL_NOT_IMPLEMENTED);
    }

    #[test]
    fn load_library_exw_reports_a_missing_dll() {
        assert_eq!(
            unsafe { load_library_exw("rine_no_such_dll.dll", DONT_RESOLVE_DLL_REFERENCES) },
            0
        );
        assert_eq!(get_last_error(), ERROR_MOD_NOT_FOUND);
    }

    #[test]
    fn mapping_a_module_name_twice_returns_one_handle() {
        // The table answer, no file mapped: a name already registered hands
        // back its handle instead of mapping the DLL a second time.
        MODULE_TABLE.lock().unwrap().push(MappedModule {
            base: 0x1000_0000,
            size: 0x1000,
            name: "table_backed_module.dll".to_owned(),
        });
        assert_eq!(
            unsafe { load_library_exw("table_backed_module.dll", DONT_RESOLVE_DLL_REFERENCES) },
            0x1000_0000
        );
    }

    #[test]
    fn get_proc_address_reports_an_unmapped_module() {
        assert_eq!(unsafe { get_proc_address(usize::MAX, "any_export") }, 0);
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
}
