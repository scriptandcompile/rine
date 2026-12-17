// Tests LoadLibraryExW with DONT_RESOLVE_DLL_REFERENCES: rine maps a DLL
// beside the guest exe, GetProcAddress reads an export from the mapped
// image, and an unknown DLL reports ERROR_MOD_NOT_FOUND.
#include <windows.h>
#include "rine_test.h"

typedef int (*dll_add_fn)(int, int);

// ── Map the DLL and call its export ───────────────────────────────────────

static int test_map_and_call(void) {
    // "dll_add" carries no extension: the loader appends ".dll".
    HMODULE dll = LoadLibraryExW(L"dll_add", NULL, DONT_RESOLVE_DLL_REFERENCES);
    if (dll == NULL) return 1;

    dll_add_fn add = (dll_add_fn)GetProcAddress(dll, "dll_add");
    if (add == NULL) return 1;

    // The export's address lies inside the mapped image: calling it runs
    // the DLL's code, and the module's DllMain never ran to get here.
    if (add(20, 22) != 42) return 1;

    return 0;
}

// ── An unknown DLL fails with ERROR_MOD_NOT_FOUND ─────────────────────────

static int test_unknown_dll(void) {
    SetLastError(0);
    HMODULE dll = LoadLibraryExW(L"rine_no_such_dll.dll", NULL, DONT_RESOLVE_DLL_REFERENCES);
    if (dll != NULL) return 1;
    if (GetLastError() != ERROR_MOD_NOT_FOUND) return 1;
    return 0;
}

// ── Mapping the same DLL twice returns the same module handle ─────────────

static int test_map_same_dll_twice(void) {
    HMODULE first = LoadLibraryExW(L"dll_add.dll", NULL, DONT_RESOLVE_DLL_REFERENCES);
    if (first == NULL) return 1;

    HMODULE second = LoadLibraryExW(L"dll_add.dll", NULL, DONT_RESOLVE_DLL_REFERENCES);
    if (second == NULL) return 1;
    if (second != first) return 1;

    FARPROC add = GetProcAddress(second, "dll_add");
    if (add == NULL) return 1;

    return 0;
}

// ── main ──────────────────────────────────────────────────────────────────

int main(void) {
    puts(test_map_and_call() == 0 ? "map_and_call: ok" : "FAIL: map_and_call");
    puts(test_unknown_dll() == 0 ? "unknown_dll: ok" : "FAIL: unknown_dll");
    puts(test_map_same_dll_twice() == 0 ? "map_same_dll_twice: ok" : "FAIL: map_same_dll_twice");
    return 0;
}
