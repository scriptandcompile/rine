// Loader-family fixture (issue #17): a DLL name rine implements answers its
// module handle from the DLL registry without touching the filesystem, even
// with a kernel32.dll file beside the exe. GetModuleHandleA/W answers by
// name, case-insensitively, with or without the ".dll" suffix, and with no
// load side effect; GetModuleHandle(NULL) answers with the main image's
// handle, and an unknown name fails with an accurate last error.
#include <windows.h>
#include "rine_test.h"

typedef DWORD(WINAPI *get_current_process_id_fn)(void);

// ── The implemented DLL answers by name before any load ──────────────────

static int test_get_module_handle_by_name(void) {
    // The load above answered the plugin's kernel32 without reading the
    // file beside the exe; every spelling answers the one handle it took.
    HMODULE plain = GetModuleHandleA("kernel32");
    HMODULE upper = GetModuleHandleA("KERNEL32.DLL");
    HMODULE wide = GetModuleHandleW(L"Kernel32");
    if (plain == NULL) return 1;
    if (plain != upper || plain != wide) return 1;
    return 0;
}

// ── The plugin wins over the kernel32.dll sitting beside the exe ─────────

static int test_plugin_beats_disk(void) {
    // This test runs first on purpose, before any lookup names kernel32:
    // the load below must ask the plugin registry before the file search
    // order. A file kernel32.dll lives beside this exe: neither its DllMain
    // trace line nor its one export ever answers, so the load never read
    // it.
    HMODULE mod = LoadLibraryA("kernel32");
    if (mod == NULL) return 1;
    if (mod != GetModuleHandleA("kernel32")) return 1;

    // One handle serves every spelling and flag: the ExW map of the same
    // name answers the plugin's handle, and rine maps no image to hold it.
    HMODULE mapped = LoadLibraryExW(L"kernel32.dll", NULL, DONT_RESOLVE_DLL_REFERENCES);
    if (mapped != mod) return 1;

    // GetProcAddress answers the plugin's exports by name, and they answer
    // callable: the handle belongs to the plugin's kernel32 module.
    get_current_process_id_fn get_pid =
        (get_current_process_id_fn)GetProcAddress(mod, "GetCurrentProcessId");
    if (get_pid == NULL) return 1;
    if (get_pid() == 0) return 1;

    // The disk file's one export is not part of this module: the plugin's
    // export table answers the lookup, and it holds no `disk_probe`.
    SetLastError(0);
    if (GetProcAddress(mod, "disk_probe") != NULL) return 1;
    if (GetLastError() != ERROR_PROC_NOT_FOUND) return 1;

    return 0;
}

// ── A DLL beside the exe that nothing loaded answers nothing ─────────────

static int test_get_module_handle_no_load_side_effect(void) {
    // dll_unloaded.dll lives beside the exe and nothing has loaded it: the
    // answer is NULL with an accurate last error, and no lookup side effect
    // mapped the file — the ghost's DllMain never ran.
    SetLastError(0);
    if (GetModuleHandleA("dll_unloaded") != NULL) return 1;
    if (GetLastError() != ERROR_MOD_NOT_FOUND) return 1;
    if (GetModuleHandleW(L"DLL_UNLOADED.DLL") != NULL) return 1;
    if (GetLastError() != ERROR_MOD_NOT_FOUND) return 1;

    // A DLL the loader did map answers by name, spelling and case aside.
    HMODULE caller = LoadLibraryA("dll_caller");
    if (caller == NULL) return 1;
    if (GetModuleHandleA("DLL_CALLER.DLL") != caller) return 1;

    return 0;
}

// ── GetModuleHandle(NULL) names the main image ───────────────────────────

static int test_get_module_handle_main_image(void) {
    // Window fixtures hand this handle to window classes as hInstance: the
    // loader's own main-image mapping answers under every NULL spelling.
    HMODULE first = GetModuleHandle(NULL);
    if (first == NULL) return 1;
    if (GetModuleHandleA(NULL) != first) return 1;
    if (GetModuleHandleW(NULL) != first) return 1;
    return 0;
}

// ── main ─────────────────────────────────────────────────────────────────

int main(void) {
    // plugin_beats_disk runs first: a lookup that registered the plugin's
    // kernel32 first would let the load answer from the module table, never
    // proving the registry answers before the file search order.
    puts(test_plugin_beats_disk() == 0 ? "plugin_beats_disk: ok" : "FAIL: plugin_beats_disk");
    puts(test_get_module_handle_by_name() == 0 ? "get_module_handle_by_name: ok"
                                               : "FAIL: get_module_handle_by_name");
    puts(test_get_module_handle_no_load_side_effect() == 0
             ? "get_module_handle_no_load_side_effect: ok"
             : "FAIL: get_module_handle_no_load_side_effect");
    puts(test_get_module_handle_main_image() == 0 ? "get_module_handle_main_image: ok"
                                                  : "FAIL: get_module_handle_main_image");
    return 0;
}
