use super::common::assert_run;

#[test]
fn load_library_exw() {
    // The mapped DLL's DllMain would print `loader_mapped_dll dllmain:
    // ran`; its absence from this expected stdout is what proves rine
    // mapped the DLL without running DllMain.
    assert_run(
        "load_library_exw",
        0,
        "map_and_call: ok\n\
         unknown_dll: ok\n\
         map_same_dll_twice: ok",
    );
}

#[test]
fn load_library() {
    // The trace lines interleave as the loader works. dll_add's attach
    // notification arrives as dll_caller's dependency, and dll_caller's own
    // attach lands before the guest's first call through the chain. The
    // failing loads print nothing: a DLL whose imports cannot resolve never
    // reaches its DllMain.
    assert_run(
        "load_library",
        0,
        "loader_mapped_dll dllmain: ran\n\
         loader_zero_dll dllmain: ran\n\
         chain_and_attach: ok\n\
         two_loads_one_handle: ok\n\
         missing_dependency_dll: ok\n\
         missing_procedure_dll: ok",
    );
}

#[test]
fn get_module_handle_exw() {
    // GetModuleHandleExW answers the module an address belongs to: the
    // guest's own callback lands in the main image, an export address of a
    // mapped DLL and of an implemented DLL land in theirs, and the handles
    // compared across address, name, and NULL queries are one per module.
    // Nothing prints from the loader: the fixture's loads stay
    // `DONT_RESOLVE_DLL_REFERENCES`, and no query maps or attaches a file.
    assert_run(
        "get_module_handle_exw",
        0,
        "from_address_main_image: ok\n\
         from_address_mapped_dll: ok\n\
         from_address_implemented_dll_export: ok\n\
         from_address_unowned: ok\n\
         flags_answer_queries: ok",
    );
}

#[test]
fn free_library() {
    // FreeLibrary drops the load references a module's handle counts; at
    // the last one the DLL's detach notification runs, and the record and
    // its mapping leave the process. Lookups by name, address, and export
    // stop answering the freed module, and a fresh load maps the file
    // again and attaches again. dll_freed's notification lines — three
    // attach/detach pairs — are unbuffered writes, so they lead the
    // guest's buffered stdout.
    assert_run(
        "free_library",
        0,
        "free_lib dllmain: attach ran\n\
         free_lib dllmain: detach ran\n\
         free_lib dllmain: attach ran\n\
         free_lib dllmain: detach ran\n\
         free_lib dllmain: attach ran\n\
         free_lib dllmain: detach ran\n\
         outstanding_references_keep_module: ok\n\
         reload_reruns_attach: ok\n\
         invalid_handle_keeps_live_module: ok\n\
         over_free_clean_failure: ok",
    );
}

#[test]
fn get_proc_address_forwarded() {
    // The hand-built dll_forward.dll forwards by name. A forward to the
    // mapped dll_add answers dll_add's own export address, and the guest
    // calls through it. The chain lands on that same address through two
    // forwarders. The kernel32 forward answers from the DLL registry, and
    // the guest calls that answer through: the registry lookup is what
    // distinguishes the export's maturity, reporting it on its own log
    // line. A broken chain and a forwarding loop both answer 0 with
    // ERROR_PROC_NOT_FOUND, never a stub address.
    assert_run(
        "get_proc_address_forwarded",
        0,
        "forward_to_mapped_dll: ok\n\
         forward_chain: ok\n\
         forward_to_plugin: ok\n\
         forward_broken: ok\n\
         forward_loop: ok",
    );
}

#[test]
fn ordinal_imports() {
    // The exe links against a hand-built import library carrying an import
    // lookup table entry with the high bit set: the entry names an ordinal
    // number, kernel32!GetCurrentProcessId's ordinal 61, and the loader
    // reads the number rather than a name. `GetProcAddress` answers the
    // same number as a MAKEINTRESOURCE argument on an implemented plugin
    // and on a mapped DLL, and an ordinal neither module's export table
    // carries answers 0 with ERROR_PROC_NOT_FOUND, never a stub address.
    assert_run(
        "ordinal_imports",
        0,
        "import_by_ordinal: ok\n\
         by_ordinal_plugin: ok\n\
         by_ordinal_mapped: ok",
    );
}

#[test]
fn module_handles() {
    // A `disk_kernel32 dllmain: ran` line would say the kernel32.dll beside
    // the exe was read: the plugin registry wins that load, so no line from
    // the disk file appears. dll_add's and dll_caller's attach lines are
    // unbuffered writes from the loader, so they lead the guest's buffered
    // stdout: they belong to the test that loads dll_caller, proving a
    // file-backed DLL still answers by name once mapped.
    assert_run(
        "module_handles",
        0,
        "loader_mapped_dll dllmain: ran\n\
         loader_zero_dll dllmain: ran\n\
         plugin_beats_disk: ok\n\
         get_module_handle_by_name: ok\n\
         get_module_handle_no_load_side_effect: ok\n\
         get_module_handle_main_image: ok",
    );
}
