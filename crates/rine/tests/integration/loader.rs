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
