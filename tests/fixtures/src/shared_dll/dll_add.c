// Loader-family fixture: a DLL rine maps with LoadLibraryExW and
// DONT_RESOLVE_DLL_REFERENCES. The loader reads its export table from the
// mapped image; the guest calls `dll_add` through the address
// GetProcAddress returns.
//
// This DllMain writes a trace line to stdout. The loader maps the DLL
// without running DllMain and without resolving its imports, so the line
// never appears — the loader integration test asserts its absence.
#include <windows.h>

static const char trace[] = "loader_mapped_dll dllmain: ran\n";

BOOL WINAPI DllMain(HINSTANCE instance, DWORD reason, LPVOID reserved) {
    (void)instance;
    (void)reason;
    (void)reserved;
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    DWORD written;
    WriteFile(out, trace, sizeof(trace) - 1, &written, NULL);
    return TRUE;
}

// The export the guest calls. Pure arithmetic: the loader never resolves
// this image's imports, so a function that needed one would fault.
int __cdecl dll_add(int a, int b) {
    return a + b;
}
