//! kernel32 process functions: ExitProcess, CreateProcessA/W,
//! GetCommandLineA/W, GetModuleHandleA/W, GetModuleHandleExW,
//! GetCurrentProcessId, GetExitCodeProcess, LoadLibraryExW,
//! GetProcAddress.

use std::ffi::c_void;

use rine_common_kernel32 as common;
use rine_dlls::WinApiFunc;
use rine_types::errors::{
    BOOL, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_MOD_NOT_FOUND, ERROR_PROC_NOT_FOUND,
};
use rine_types::handles::HANDLE;
use rine_types::os::{ProcessInformation, StartupInfoA, StartupInfoW};
use rine_types::strings::{LPCSTR, LPCWSTR};
use text::{read_cstr, read_wstr};

use tracing::warn;

/// Wraps a guest-visible address in the function pointer the resolver
/// writes into a mapped DLL's import table.
fn func_for_address(address: usize) -> WinApiFunc {
    // SAFETY: `address` names an export the loader read from a mapped DLL;
    // the loader keeps that mapping for the process lifetime, so calling
    // through the pointer answers while the module stays loaded. The common
    // loader core never transmutes function pointers itself.
    unsafe { std::mem::transmute::<usize, WinApiFunc>(address) }
}

/// Runs a PE32+ DLL's entry point as its `DllMain`: this plugin's guests
/// are 64-bit, so a mapped DLL's entry point answers the 64-bit
/// convention.
fn call_dllmain(entry: usize, module_base: usize, reason: u32) {
    // SAFETY: the loader bounds-checked `entry` inside a mapped, protected
    // DLL image, and the image reaches its final protections before the
    // call.
    unsafe {
        let dll_main: unsafe extern "win64" fn(usize, u32, usize) -> i32 =
            std::mem::transmute(entry);
        dll_main(module_base, reason, 0);
    }
}

/// The loader half this bitness owns: building function pointers and
/// calling entry points, which the shared loader core delegates here.
static LOADER_ABI: common::process::LoaderAbi = common::process::LoaderAbi {
    func_for_address,
    call_pe32plus_dllmain: call_dllmain,
    // A 64-bit plugin is handed no PE32 DLL's entry point: no 64-bit
    // guest image imports from one, so this arm only answers for maps.
    call_pe32_dllmain: |_entry, _module_base, _reason| {
        warn!(
            api = "LoadLibraryExW",
            "cannot run DLL_PROCESS_ATTACH for a PE32 DLL under a 64-bit plugin"
        );
    },
};

/// Load a DLL into the process's address space: the ordinary load, like
/// calling `LoadLibraryExW` with zero flags.
///
/// # Arguments
/// * `file_name` - A pointer to a null-terminated ANSI string specifying the name of the DLL to load.
///   If the string does not specify an absolute path, the loader searches for the DLL in a specific order of directories.
///
/// # Safety
/// This function is unsafe because it involves raw pointer parameters that must be used correctly by the caller.
/// The caller must ensure that the `file_name` parameter is either null or points to a valid null-terminated
/// ANSI string representing the name of the library to load.
/// The module handle the loader returns names the mapped DLL's guest-visible
/// image base; it stays valid until a later `FreeLibrary` unmaps the module.
///
/// # Returns
/// A handle to the loaded DLL module (its guest-visible image base), or NULL
/// (0) if the function fails, with `GetLastError` set. The returned handle
/// can be used in subsequent calls to `GetProcAddress` and `FreeLibrary`.
///
/// # Notes
/// Missing implementation features:
/// - The search order asks the DLL plugin registry first: a DLL name an
///   implemented plugin covers answers a plugin-backed handle before any
///   file is read (by the module name: a path-qualified load of one of
///   these names answers the plugin too). Then the app directory (the guest
///   executable's directory) and the current directory: the system
///   directories and PATH are not consulted yet.
/// - Dedup reads the name, not the file: two spellings of one path load the
///   DLL twice.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LoadLibraryA(file_name: LPCSTR) -> usize {
    let file_name = if file_name.is_null() {
        common::process::set_last_error(ERROR_MOD_NOT_FOUND);
        return 0;
    } else {
        unsafe { file_name.read_string().unwrap_or_default() }
    };

    // SAFETY: the loader keeps the mapped DLL named by `file_name` for the
    // process lifetime (see the module table's handle-space notes).
    unsafe { common::process::load_library(&file_name, &LOADER_ABI) }
}

/// Load a DLL into the process's address space: the ordinary load, like
/// calling `LoadLibraryExW` with zero flags.
///
/// # Arguments
/// * `file_name` - A pointer to a null-terminated UTF-16LE string specifying the name of the DLL to load.
///   If the string does not specify an absolute path, the loader searches for the DLL in a specific order of directories.
///
/// # Safety
/// This function is unsafe because it involves raw pointer parameters that must be used correctly by the caller.
/// The caller must ensure that the `file_name` parameter is either null or points to a valid null-terminated
/// UTF-16LE string representing the name of the library to load.
/// The module handle the loader returns names the mapped DLL's guest-visible
/// image base; it stays valid until a later `FreeLibrary` unmaps the module.
///
/// # Returns
/// A handle to the loaded DLL module (its guest-visible image base), or NULL
/// (0) if the function fails, with `GetLastError` set. The returned handle
/// can be used in subsequent calls to `GetProcAddress` and `FreeLibrary`.
///
/// # Notes
/// Missing implementation features:
/// - The search order asks the DLL plugin registry first: a DLL name an
///   implemented plugin covers answers a plugin-backed handle before any
///   file is read (by the module name: a path-qualified load of one of
///   these names answers the plugin too). Then the app directory (the guest
///   executable's directory) and the current directory: the system
///   directories and PATH are not consulted yet.
/// - Dedup reads the name, not the file: two spellings of one path load the
///   DLL twice.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LoadLibraryW(file_name: LPCWSTR) -> usize {
    let file_name = if file_name.is_null() {
        common::process::set_last_error(ERROR_MOD_NOT_FOUND);
        return 0;
    } else {
        unsafe { file_name.read_string().unwrap_or_default() }
    };

    // SAFETY: as with `LoadLibraryA`: the mapping outlives the guest call.
    unsafe { common::process::load_library(&file_name, &LOADER_ABI) }
}

/// Load a DLL with `LoadLibraryExW`'s flags: zero flags run the ordinary
/// load, mapping the image, resolving its imports, and running its
/// `DllMain` with `DLL_PROCESS_ATTACH`; `DONT_RESOLVE_DLL_REFERENCES` is
/// the escape hatch that maps the DLL and applies base relocations only,
/// letting `GetProcAddress` read its exports without the module's `DllMain`
/// running.
///
/// # Arguments
/// * `lib_file_name` - A pointer to a null-terminated UTF-16LE string specifying the name of the DLL to map.
///   If the string does not specify an absolute path, the loader searches for the DLL in a specific order of directories.
/// * `file_handle` - A reserved parameter; must be `NULL`.
/// * `flags` - Controls how the loader maps the DLL: zero for the ordinary
///   load, or `DONT_RESOLVE_DLL_REFERENCES` for the map-only spike.
///
/// # Safety
/// This function is unsafe because it involves raw pointer parameters that must be used correctly by the caller.
/// The caller must ensure that the `lib_file_name` parameter is either null or points to a valid null-terminated
/// UTF-16LE string representing the name of the DLL to map.
/// The returned module handle names the mapping: rine keeps the module mapped for the
/// process lifetime, so the handle stays usable until a later `FreeLibrary`
/// unmaps it.
///
/// # Returns
/// A handle to the mapped DLL module (its guest-visible image base), or NULL (0) if the function fails to find the
/// DLL. The returned handle can be used in subsequent calls to `GetProcAddress` and `FreeLibrary`.
///
/// # Notes
/// Missing implementation features:
/// - Only zero flags and `DONT_RESOLVE_DLL_REFERENCES` have loader
///   semantics; other flags answer `GetLastError`
///   `ERROR_CALL_NOT_IMPLEMENTED` and map nothing.
/// - The search order asks the DLL plugin registry first: a DLL name an implemented plugin covers answers a
///   plugin-backed handle before any file is read (by the module name: a path-qualified load of one of these
///   names answers the plugin too). Then the app directory (the guest executable's directory) and the current
///   directory: the system directories and PATH are not consulted yet.
/// - Dedup reads the name, not the file: two spellings of one path load the DLL twice.
/// - A module an earlier `DONT_RESOLVE_DLL_REFERENCES` load mapped shares its handle with a zero-flag
///   load, but keeps its imports unbound and its `DllMain` unrun; Windows would upgrade the module.
/// - `FreeLibrary`'s reference-count decrement is not implemented yet; a loaded DLL's handle answers
///   for every load of that name.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LoadLibraryExW(
    lib_file_name: LPCWSTR,
    _file_handle: *const c_void,
    flags: u32,
) -> usize {
    let file_name = match unsafe { lib_file_name.read_string() } {
        Some(file_name) => file_name,
        None => {
            common::process::set_last_error(ERROR_MOD_NOT_FOUND);
            return 0;
        }
    };

    unsafe { common::process::load_library_exw(&file_name, flags, &LOADER_ABI) }
}

/// Retrieve the address of an exported function or variable from a loaded
/// DLL module.
///
/// # Arguments
/// * `module` - A handle to the loaded DLL module that contains the function or variable.
///   This handle must have been returned by a previous call to `LoadLibraryExW`.
/// * `proc_name` - A pointer to a null-terminated ANSI string specifying the name of the function or variable to retrieve.
///   An integer argument, in the form `MAKEINTRESOURCE(ordinal)`, names the export by its ordinal number instead:
///   the number counts off the module's own export-table base into its function table.
///
/// # Safety
/// This function is unsafe because it involves raw pointer parameters that must be used correctly by the caller.
/// The caller must ensure that the `module` parameter is a valid handle returned by a previous call to
/// `LoadLibraryExW`, and that it has not already been freed.
/// The caller must also ensure that the `proc_name` parameter is a valid null-terminated ANSI string naming
/// the function or variable to retrieve, or an ordinal number carried by the argument itself.
///
/// # Returns
/// If the function succeeds, the return value is the address of the specified function or variable.
/// If the function fails, the return value is NULL (0). To get extended error information, call `GetLastError`.
///
/// # Notes
/// Missing implementation features:
/// - No module-handle validation beyond the module-table lookup.
/// - A plugin-backed module's data exports are not answered yet: the
///   registry carries functions and ordinals, and the lookup reports only
///   those.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetProcAddress(module: *const c_void, proc_name: LPCSTR) -> usize {
    // A `MAKEINTRESOURCE` argument carries the ordinal number in the
    // pointer-sized argument itself: the low 16 bits hold the number, and
    // the export table's own base counts it into the function table.
    if proc_name.is_int_resource() {
        return unsafe {
            common::process::get_proc_address_by_ordinal(
                module as usize,
                proc_name.to_int_resource(),
            )
        };
    }

    let proc_name = match unsafe { proc_name.read_string() } {
        Some(proc_name) => proc_name,
        None => {
            common::process::set_last_error(ERROR_PROC_NOT_FOUND);
            return 0;
        }
    };

    unsafe { common::process::get_proc_address(module as usize, &proc_name) }
}

/// ExitProcess — terminate the current process.
///
/// # Arguments
/// * `exit_code` - The exit code for the process. This value is returned to the operating system and can be used by
///   other processes to determine the reason for termination.
///   By convention, an exit code of 0 typically indicates successful completion,
///   while non-zero values indicate various error conditions or specific exit statuses defined by the application.
///
/// # Safety
/// Does not return.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ExitProcess(exit_code: u32) -> ! {
    let tid = unsafe { libc::syscall(libc::SYS_gettid) as u32 };
    rine_types::dev_notify!(on_thread_exited(tid, exit_code));
    rine_types::dev_notify!(on_process_exiting(exit_code as i32));
    std::process::exit(exit_code as i32);
}

/// Free a loaded DLL module: drop one of the module's load references, and
/// at zero references run the module's detach notification and drop its
/// record and its mapping from the process.
///
/// # Arguments
/// * `module` - A module handle a previous load answered: the value
///   `LoadLibraryA`/`LoadLibraryW`/`LoadLibraryExW` returned, matched
///   against the module table by that handle.
///
/// # Safety
/// This function is unsafe because it involves raw pointer parameters that must be used correctly by the caller.
/// The caller must ensure that the `module` parameter is a valid handle returned by a previous call
/// to `LoadLibraryA`, `LoadLibraryW`, or `LoadLibraryExW`, and that it has not already been freed.
/// A guest that frees must stop calling through the handle and through anything it answered
/// (export addresses, dependent imports) when this call returns: the detach notification runs
/// from inside the module's own image, then the record and its mapping are gone.
///
/// # Returns
/// If the function succeeds, the return value is `BOOL::TRUE`: the handle answered a module and
/// its reference count dropped. If the function fails, the return value is `BOOL::FALSE`, with
/// `GetLastError` set to `ERROR_MOD_NOT_FOUND`: the handle answered no module — an already
/// detached module, the main image, a bogus handle — and no live module's count changed.
///
/// # Notes
/// Missing implementation features:
/// - Thread notifications (`DllMain`'s `DLL_THREAD_ATTACH` and
///   `DLL_THREAD_DETACH`) never run: rine models no per-thread module
///   attach and detach yet.
/// - Only loads count references: a module another mapped module imports
///   statically carries no reference of its own for the importer, so
///   freeing its last load reference detaches and unmaps an image an
///   importer's bound import table may still call. Windows pins those
///   references; rine does not yet.
/// - The loader unmaps as soon as the detach returns, not deferring the
///   unload as Windows does: a `FreeLibrary` issued from code inside the
///   module being freed would return into unmapped memory.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FreeLibrary(module: *const c_void) -> BOOL {
    unsafe { common::process::free_library(module as usize, &LOADER_ABI) }
}

/// Gets a pointer to the ANSI command-line string.
///
/// # Safety
/// The returned pointer is valid for the lifetime of the process.
///
/// # Returns
/// A pointer to a null-terminated ANSI string containing the command line for the current process.
/// The caller should not attempt to modify the contents of the string, as it may be shared and is not owned by the caller.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCommandLineA() -> *const u8 {
    common::process::cached_cmd_line().ansi.as_ptr().cast()
}

/// Gets a pointer to the wide command-line string.
///
/// # Safety
/// The returned pointer is valid for the lifetime of the process.
///
/// # Returns
/// A pointer to a null-terminated UTF-16LE string containing the command line for the current process.
/// The caller should not attempt to modify the contents of the string, as it may be shared and is not owned by the caller.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCommandLineW() -> *const u16 {
    common::process::cached_cmd_line().wide.as_ptr()
}

/// Retrieve startup information for the current process.
///
/// # Arguments
/// * `startup_info` - A pointer to a `STARTUPINFOA` structure that receives the
///   process startup information.
///
/// # Safety
/// `startup_info` must be null or point to writable memory for one
/// `STARTUPINFOA` structure.
///
/// # Notes
/// This currently provides a minimal structure fill (`cb` and zero defaults).
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetStartupInfoA(startup_info: *mut StartupInfoA) {
    unsafe { common::process::get_startup_info_a(startup_info) }
}

/// Retrieve startup information for the current process (wide).
///
/// # Arguments
/// * `startup_info` - A pointer to a `STARTUPINFOW` structure that receives the
///   process startup information.
///
/// # Safety
/// `startup_info` must be null or point to writable memory for one
/// `STARTUPINFOW` structure.
///
/// # Notes
/// This currently provides a minimal structure fill plus standard-handle
/// propagation.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetStartupInfoW(startup_info: *mut StartupInfoW) {
    unsafe { common::process::get_startup_info_w(startup_info) }
}

/// Retrieve the base address of a loaded module.
///
/// # Arguments
/// * `module_name` - A pointer to a null-terminated ANSI string specifying the module name.
///   If NULL, the function returns a handle to the file used to create the calling process (the main executable).
///
/// # Safety
/// `module_name` must be null or a valid null-terminated ANSI string.
///
/// # Returns
/// The base address of the specified module, or NULL (0) if the module is not found.
/// If `module_name` is NULL, returns the base address of the main executable.
///
/// # Notes
/// Missing implementation features:
/// - The main image does not answer by its file name yet: only the NULL
///   spelling yields its handle, published by the launcher at run time.
/// - Modules a side-by-side manifest loaded are invisible: the module table
///   and plugin registry cover everything the loader and plugins carry.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetModuleHandleA(module_name: LPCSTR) -> usize {
    if module_name.is_null() {
        return common::process::main_image_handle();
    }

    unsafe {
        let name = module_name.read_string().unwrap_or_default();
        common::process::get_module_handle(&name)
    }
}

/// Retrieve the base address of a loaded module.
///
/// # Arguments
/// * `module_name` - A pointer to a null-terminated UTF-16LE string specifying the module name.
///   If NULL, the function returns a handle to the file used to create the calling process (the main executable).
///
/// # Safety
/// `module_name` must be null or a valid null-terminated UTF-16LE string.
///
/// # Returns
/// The base address of the specified module, or NULL (0) if the module is not found.
/// If `module_name` is NULL, returns the base address of the main executable.
///
/// # Notes
/// Missing implementation features:
/// - The main image does not answer by its file name yet: only the NULL
///   spelling yields its handle, published by the launcher at run time.
/// - Modules a side-by-side manifest loaded are invisible: the module table
///   and plugin registry cover everything the loader and plugins carry.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetModuleHandleW(module_name: LPCWSTR) -> usize {
    if module_name.is_null() {
        return common::process::main_image_handle();
    }

    unsafe {
        let name = module_name.read_string().unwrap_or_default();
        common::process::get_module_handle(&name)
    }
}

/// Retrieve a handle for the specified module, either by name or by
/// address: `GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS` names the module an
/// address belongs to, and `GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT`
/// answers the query without taking a reference rine's lookups never take.
///
/// # Arguments
/// * `flags` - The query flags: zero, `FROM_ADDRESS`,
///   `UNCHANGED_REFCOUNT`, and the pinning-style flags, which have no
///   effect on a query.
/// * `module_name_or_address` - A pointer to a null-terminated UTF-16LE
///   string naming the module, or, with `FROM_ADDRESS`, any address
///   belonging to the queried module. NULL names the main image.
/// * `module_out` - A pointer that receives the module's handle.
///
/// # Safety
/// `module_name_or_address` must be null, or a pointer to a valid
/// null-terminated UTF-16LE string, or — with `FROM_ADDRESS` — an address
/// belonging to a loaded module; `module_out` must point to writable memory
/// for one `HMODULE`.
///
/// # Returns
/// `BOOL::TRUE` with the module handle written to `module_out`, or
/// `BOOL::FALSE` with `GetLastError` set: `ERROR_MOD_NOT_FOUND` when no
/// loaded module answers the name or stands across the address,
/// `ERROR_INVALID_PARAMETER` for an unsupported flag bit or a null
/// `module_out`.
///
/// # Notes
/// Missing implementation features:
/// - The main image answers by address and under the NULL name: its file
///   name registers no module-table record.
/// - Pinning-style flags answer the handle without pinning it: rine's
///   loader never unloads a module it mapped, so there is nothing for the
///   guest to pin yet (issue #19 decides unloading).
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetModuleHandleExW(
    flags: u32,
    module_name_or_address: LPCWSTR,
    module_out: *mut usize,
) -> BOOL {
    if !common::process::module_handle_flags_supported(flags) {
        return BOOL::FALSE;
    }
    if module_out.is_null() {
        common::process::set_last_error(ERROR_INVALID_PARAMETER);
        return BOOL::FALSE;
    }

    let handle = if flags & common::process::GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS != 0 {
        // With the flag the pointer value is the queried address itself:
        // the loader never reads a string at it.
        common::process::get_module_handle_for_address(module_name_or_address.as_ptr() as usize)
    } else if module_name_or_address.is_null() {
        common::process::main_image_handle()
    } else {
        match unsafe { module_name_or_address.read_string() } {
            Some(name) => common::process::get_module_handle(&name),
            None => {
                common::process::set_last_error(ERROR_MOD_NOT_FOUND);
                0
            }
        }
    };

    if handle == 0 {
        return BOOL::FALSE;
    }
    // SAFETY: `module_out` passed the null check; the guest reserved one
    // `HMODULE` for the answer.
    unsafe { *module_out = handle };
    BOOL::TRUE
}

/// Get the last error code for the current thread.
///
/// # Safety
/// This is only unsafe because the caller may need to ensure thread-safety when calling it from multiple threads,
/// as the error code is typically stored in thread-local storage.
/// The function is marked as unsafe to reflect the typical usage pattern of GetLastError in Windows API, where it is
/// often called after other API functions that may set the error code.
///
/// # Returns
/// The current thread's last-error code.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetLastError() -> u32 {
    common::process::get_last_error()
}

/// Set the last error code for the current thread.
///
/// # Arguments
/// * `error_code` - The error code to store for this thread.
///
/// # Safety
/// This function is unsafe because it is an FFI entry point.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetLastError(error_code: u32) {
    common::process::set_last_error(error_code)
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
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetUnhandledExceptionFilter(
    _filter: usize, // LPTOP_LEVEL_EXCEPTION_FILTER
) -> usize {
    common::process::set_unhandled_exception_filter(_filter)
}

/// TerminateProcess — ends the current process with the code the caller
/// names.
///
/// This is the exit-code stage of the exception dispatch path (ADR-0001,
/// issue #30): the guest's top-level filter drives it, and ends the run
/// with the guest's own chosen code instead of the host-signal arithmetic
/// the dispatcher names for an unfiltered fault.
///
/// # Arguments
/// * `process` - Handle of the process to terminate. Null and the
///   current-process pseudo-handle end this process.
/// * `exit_code` - The code the process leaves with. The exit seam passes
///   it whole to the harness: the run leaves like Windows terminating a
///   process, not through the 8-bit wait status a shell sees for a crash.
///
/// # Safety
/// `process` is a raw handle value: it must be a process handle or one of
/// the well-known pseudo-handles.
///
/// # Returns
/// `BOOL::TRUE` when the process ends: the current-process path never
/// returns to the caller. `BOOL::FALSE` with the warning for any other
/// process handle.
///
/// # Notes
/// Missing implementation features:
/// - Other processes are not terminated, and no last error is set for them.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TerminateProcess(process: HANDLE, exit_code: u32) -> BOOL {
    common::process::terminate_process(process, exit_code)
}

// ---------------------------------------------------------------------------
// CreateProcessA / CreateProcessW
// ---------------------------------------------------------------------------

/// Create a child process (ANSI).
///
/// # Arguments
/// * `application_name` - A pointer to a null-terminated ANSI string specifying the module to execute.
///   If NULL, the module name must be the first token in `command_line`.
/// * `command_line` - A pointer to a null-terminated ANSI string specifying the command line to execute.
///   The module name must be the first token if `application_name` is NULL.
/// * `_process_attrs` - A pointer to a `SECURITY_ATTRIBUTES` structure that determines whether the returned
///   handle to the new process object can be inherited by child processes. Can be NULL.
/// * `_thread_attrs` - A pointer to a `SECURITY_ATTRIBUTES` structure that determines whether the returned
///   handle to the new thread object can be inherited by child processes. Can be NULL.
/// * `_inherit_handles` - If TRUE, each inheritable handle in the calling process is inherited by the new process.
///   If FALSE, the handles are not inherited.
/// * `_creation_flags` - The flags that control the priority class and the creation of the process.
/// * `environment` - A pointer to the environment block for the new process. Can be NULL.
/// * `_current_directory` - The full path to the current directory for the process. Can be NULL.
/// * `_startup_info` - A pointer to a `STARTUPINFOA` structure.
/// * `process_info` - A pointer to a `PROCESS_INFORMATION` structure that receives identification information about the new process.
///
/// # Safety
/// All pointer parameters must be null or point to valid memory of the expected layout.
///
/// # Returns
/// If the function succeeds, the return value is nonzero (TRUE). If the function fails, the return value is zero (FALSE).
/// To get extended error information, call `GetLastError`.
///
/// # Notes
/// Missing implementation features:
/// - `_process_attrs` and `_thread_attrs` semantics are ignored.
/// - `_inherit_handles` behavior is ignored.
/// - `_creation_flags` behavior is not implemented (for example: suspended
///   start, process group/new console behavior, priority/debug flags).
/// - `_startup_info` semantics are not implemented (for example std handle
///   routing, show-window flags, desktop/title fields).
/// - `_current_directory` is ignored.
/// - The returned thread handle/ID are placeholders and do not model a
///   distinct primary-thread object.
/// - No Win32-accurate `GetLastError` mapping is provided for all failure modes.
#[rine_dlls::partial]
#[allow(non_snake_case, clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateProcessA(
    application_name: LPCSTR,              // rcx
    command_line: *mut u8,                 // rdx
    _process_attrs: usize,                 // r8
    _thread_attrs: usize,                  // r9
    _inherit_handles: i32,                 // [rsp+0x28]
    _creation_flags: u32,                  // [rsp+0x30]
    environment: *const u8,                // [rsp+0x38]
    _current_directory: LPCSTR,            // [rsp+0x40]
    _startup_info: *const StartupInfoA,    // [rsp+0x48]
    process_info: *mut ProcessInformation, // [rsp+0x50]
) -> BOOL {
    let app = unsafe { application_name.read_string() }.unwrap_or_default();
    let cmd = unsafe { read_cstr(command_line.cast_const()) }.unwrap_or_default();

    let (exe, args) = if !app.is_empty() {
        (app, common::process::split_cmd_line(&cmd))
    } else {
        let tokens = common::process::split_cmd_line(&cmd);
        if tokens.is_empty() {
            warn!("CreateProcessA: no executable specified");
            return BOOL::FALSE;
        }
        (tokens[0].clone(), tokens[1..].to_vec())
    };

    let env = if environment.is_null() {
        None
    } else {
        unsafe { Some(common::process::parse_env_block(environment)) }
    };

    unsafe { common::process::create_process(&exe, &args, env, process_info) }
}

/// Create a child process (wide).
///
/// # Arguments
/// * `application_name` - A pointer to a null-terminated wide string specifying the module to execute.
///   If NULL, the module name must be the first token in `command_line`.
/// * `command_line` - A pointer to a null-terminated wide string specifying the command line to execute.
///   The module name must be the first token if `application_name` is NULL.
/// * `_process_attrs` - A pointer to a `SECURITY_ATTRIBUTES` structure that determines whether the returned
///   handle to the new process object can be inherited by child processes. Can be NULL.
/// * `_thread_attrs` - A pointer to a `SECURITY_ATTRIBUTES` structure that determines whether the returned
///   handle to the new thread object can be inherited by child processes. Can be NULL.
/// * `_inherit_handles` - If TRUE, each inheritable handle in the calling process is inherited by the new process.
///   If FALSE, the handles are not inherited.
/// * `_creation_flags` - The flags that control the priority class and the creation of the process.
/// * `environment` - A pointer to the environment block for the new process. Can be NULL.
/// * `_current_directory` - The full path to the current directory for the process. Can be NULL.
/// * `_startup_info` - A pointer to a `STARTUPINFOW` structure.
/// * `process_info` - A pointer to a `PROCESS_INFORMATION` structure that receives identification information about the new process.
///
/// # Safety
/// All pointer parameters must be null or point to valid memory of the expected layout.
///
/// # Returns
/// If the function succeeds, the return value is nonzero (TRUE). If the function fails, the return value is zero (FALSE).
/// To get extended error information, call `GetLastError`.
///
/// # Notes
/// Missing implementation features:
/// - `_process_attrs` and `_thread_attrs` semantics are ignored.
/// - `_inherit_handles` behavior is ignored.
/// - `_creation_flags` behavior is not implemented (for example: suspended
///   start, process group/new console behavior, priority/debug flags).
/// - `_startup_info` semantics are not implemented (for example std handle
///   routing, show-window flags, desktop/title fields).
/// - `_current_directory` is ignored.
/// - The returned thread handle/ID are placeholders and do not model a
///   distinct primary-thread object.
/// - No Win32-accurate `GetLastError` mapping is provided for all failure modes.
#[rine_dlls::partial]
#[allow(non_snake_case, clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateProcessW(
    application_name: LPCSTR,              // rcx
    command_line: *mut u16,                // rdx
    _process_attrs: usize,                 // r8
    _thread_attrs: usize,                  // r9
    _inherit_handles: i32,                 // [rsp+0x28]
    _creation_flags: u32,                  // [rsp+0x30]
    environment: *const u16,               // [rsp+0x38]
    _current_directory: LPCSTR,            // [rsp+0x40]
    _startup_info: *const StartupInfoW,    // [rsp+0x48]
    process_info: *mut ProcessInformation, // [rsp+0x50]
) -> BOOL {
    let app = unsafe { application_name.read_string() }.unwrap_or_default();
    let cmd = unsafe { read_wstr(command_line.cast_const()) }.unwrap_or_default();

    let (exe, args) = if !app.is_empty() {
        (app, common::process::split_cmd_line(&cmd))
    } else {
        let tokens = common::process::split_cmd_line(&cmd);
        if tokens.is_empty() {
            warn!("CreateProcessW: no executable specified");
            return BOOL::FALSE;
        }
        (tokens[0].clone(), tokens[1..].to_vec())
    };

    let env = if environment.is_null() {
        None
    } else {
        unsafe { Some(common::process::parse_env_block_wide(environment)) }
    };

    unsafe { common::process::create_process(&exe, &args, env, process_info) }
}

// ---------------------------------------------------------------------------
// Process info queries
// ---------------------------------------------------------------------------

/// Gets the process ID of the calling process.
///
/// # Safety
/// This function is unsafe because it is a raw FFI function that can be called from C code.
/// However, there are no specific safety concerns with the current implementation, as it simply
/// returns the process ID using Rust's standard library.
/// The function is marked as unsafe to reflect the typical usage pattern of Windows API functions,
/// which are often unsafe due to their FFI nature and potential for misuse by callers.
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
#[rine_dlls::implemented]
// Ordinal 61: the number a guest names this export by when its import
// table carries a number instead of a name. The loader fixture's import
// library declares the same number (`kernel32_ordinals.def`, written by
// `scripts/build-integration-prereqs.sh`), so keep the two in step
// (issue #21).
#[rine_dlls::ordinal(61)]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCurrentProcessId() -> u32 {
    common::process::get_current_process_id()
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
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCurrentProcess() -> HANDLE {
    common::process::get_current_process()
}

/// Gets the exit code of a process handle.
///
/// # Arguments
/// * `process` - A handle to the process.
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
/// If the function succeeds, the return value is `BOOL::TRUE`.
/// If the function fails, the return value is `BOOL::FALSE`.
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
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetExitCodeProcess(process: HANDLE, exit_code: *mut u32) -> BOOL {
    if exit_code.is_null() {
        common::process::set_last_error(ERROR_INVALID_PARAMETER);
        return BOOL::FALSE;
    }

    if let Some(code) = common::process::get_exit_code_process(process) {
        unsafe { *exit_code = code };
        return BOOL::TRUE;
    };

    common::process::set_last_error(ERROR_INVALID_HANDLE);
    warn!(handle = ?process.as_raw(), "GetExitCodeProcess: invalid handle");
    BOOL::FALSE
}

/// Duplicate a handle into another process of the run.
///
/// # Arguments
/// * `source_process` - The process the source handle names.
/// * `source_handle` - The handle to duplicate.
/// * `target_process` - The process receiving the new handle.
/// * `target_handle` - Receives the duplicated handle.
/// * `access` - The access rights for the new handle.
/// * `inherit` - Whether a child inherits the handle.
/// * `options` - `DUPLICATE_CLOSE_SOURCE` and `DUPLICATE_SAME_ACCESS`.
///
/// # Safety
/// `target_handle` must be a writable `HANDLE` slot.
///
/// # Returns
/// `BOOL::TRUE` on success — see [`common::process::duplicate_handle`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DuplicateHandle(
    source_process: HANDLE,
    source_handle: HANDLE,
    target_process: HANDLE,
    target_handle: *mut HANDLE,
    access: u32,
    inherit: BOOL,
    options: u32,
) -> BOOL {
    common::process::duplicate_handle(
        source_process,
        source_handle,
        target_process,
        unsafe { target_handle.as_mut() },
        access,
        inherit.is_true(),
        options,
    )
}

/// Read the process id a process handle names.
///
/// # Arguments
/// * `process` - Handle of the process to read.
///
/// # Safety
/// `process` must name a process of the run.
///
/// # Returns
/// The process id — see [`common::process::get_process_id`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetProcessId(process: HANDLE) -> u32 {
    common::process::get_process_id(process)
}

/// Set the process error mode, answering with the previous mode.
///
/// # Arguments
/// * `mode` - The new error-mode flags.
///
/// # Safety
/// The flag value carries no guest-memory contract.
///
/// # Returns
/// The previous mode — see [`common::process::set_error_mode`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetErrorMode(mode: u32) -> u32 {
    common::process::set_error_mode(mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── GetCurrentProcessId / GetCurrentProcess ─────────────────

    #[test]
    fn current_process_id_nonzero() {
        let pid = unsafe { GetCurrentProcessId() };
        assert!(pid > 0);
    }

    #[test]
    fn current_process_pseudo_handle() {
        let h = unsafe { GetCurrentProcess() };
        assert_eq!(h, HANDLE::from_raw(-1));
    }

    // ── GetExitCodeProcess with null pointer ─────────────────────

    #[test]
    fn exit_code_null_ptr_returns_false() {
        let result = unsafe { GetExitCodeProcess(HANDLE::from_raw(0x9999), std::ptr::null_mut()) };
        assert_eq!(result, BOOL::FALSE);
    }

    #[test]
    fn exit_code_invalid_handle_returns_false() {
        let mut code: u32 = 0;
        let result = unsafe { GetExitCodeProcess(HANDLE::from_raw(0x9999), &mut code) };
        assert_eq!(result, BOOL::FALSE);
    }

    // ── GetModuleHandleExW ────────────────────────────────────────

    #[test]
    fn get_module_handle_exw_rejects_unknown_flags() {
        // A flag bit without loader semantics maps to nothing, and says
        // so; the query never reads the guest's pointers.
        let mut module = 0usize;
        assert_eq!(
            unsafe { GetModuleHandleExW(0x0000_1000, LPCWSTR::NULL, &mut module) },
            BOOL::FALSE
        );
        assert_eq!(common::process::get_last_error(), ERROR_INVALID_PARAMETER);
    }

    #[test]
    fn get_module_handle_exw_null_address_belongs_to_no_module() {
        // FROM_ADDRESS over the null address: no loaded module stands
        // across address 0.
        let mut module = 0usize;
        assert_eq!(
            unsafe {
                GetModuleHandleExW(
                    common::process::GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                    LPCWSTR::NULL,
                    &mut module,
                )
            },
            BOOL::FALSE
        );
        assert_eq!(common::process::get_last_error(), ERROR_MOD_NOT_FOUND);
    }
}
