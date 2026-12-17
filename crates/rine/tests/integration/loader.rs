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
