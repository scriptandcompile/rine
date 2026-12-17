// Loader-family fixture (issue #17): a PE file nothing loads, living
// beside the guest exe so a `GetModuleHandle` lookup there can answer NULL
// with no load side effect: neither this file's DllMain trace line nor its
// one export ever answers. (The `dll_ghost` name belongs to `dll_broken`'s
// deliberately missing dependency: a file beside the exe would let that
// load succeed and break the `load_library` fixture.)

#include <windows.h>

static const char trace[] = "dll_unloaded dllmain: ran\n";

BOOL WINAPI DllMain(HINSTANCE instance, DWORD reason, LPVOID reserved) {
    (void)instance;
    (void)reason;
    (void)reserved;
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    DWORD written;
    WriteFile(out, trace, sizeof(trace) - 1, &written, NULL);
    return TRUE;
}

// The one export this file offers: named at load time, `GetModuleHandle`
// answered no module, and this symbol is never reached.
int __cdecl unloaded_probe(void) {
    return 1;
}
