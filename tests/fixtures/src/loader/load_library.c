// Tests ordinary LoadLibrary (issue #16). A zero-flag load maps a DLL and
// resolves its imports — a static import of a sibling DLL among them. The
// load runs the DLL's DllMain with DLL_PROCESS_ATTACH before the handle
// returns. Two loads of one DLL share a single handle and reference count,
// and DLLs whose imports cannot resolve fail with an accurate last error.
#include <windows.h>
#include "rine_test.h"

typedef int (*dll_caller_fn)(int, int);

static HMODULE caller = NULL;

// ── A zero-flag load binds imports and runs DllMain, and the chain answers ──

static int test_chain_and_attach(void) {
    // The loader maps dll_add first as dll_caller's dependency: its DllMain
    // writes `loader_mapped_dll dllmain: ran`, then dll_caller's own DllMain
    // writes `loader_zero_dll dllmain: ran`, and both land before the
    // marker this function prints after its first call through the chain.
    caller = LoadLibraryW(L"dll_caller");
    if (caller == NULL) return 1;

    dll_caller_fn call = (dll_caller_fn)GetProcAddress(caller, "dll_caller");
    if (call == NULL) return 1;
    if (call(20, 22) != 42) return 1;

    return 0;
}

// ── Two loads share one handle and reference count ─────────────────────────

static int test_two_loads_one_handle(void) {
    // FreeLibrary's decrement (issue #19) will observe the shared count;
    // every load below answers with the handle of the one mapping.
    HMODULE again_a = LoadLibraryA("dll_caller.dll");
    HMODULE again_w = LoadLibraryW(L"dll_caller");
    if (again_a == NULL || again_w == NULL) return 1;
    if (again_a != caller || again_w != caller) return 1;
    return 0;
}

// ── A DLL importing a DLL the loader cannot find fails the load ────────────

static int test_missing_dependency_dll(void) {
    SetLastError(0);
    HMODULE broken = LoadLibraryExW(L"dll_broken", NULL, 0);
    if (broken != NULL) return 1;
    if (GetLastError() != ERROR_MOD_NOT_FOUND) return 1;
    return 0;
}

// ── A DLL importing a procedure its dependency lacks fails the load ────────

static int test_missing_procedure_dll(void) {
    SetLastError(0);
    HMODULE missing = LoadLibraryW(L"dll_missing_export");
    if (missing != NULL) return 1;
    if (GetLastError() != ERROR_PROC_NOT_FOUND) return 1;
    return 0;
}

// ── main ──────────────────────────────────────────────────────────────────

int main(void) {
    puts(test_chain_and_attach() == 0 ? "chain_and_attach: ok" : "FAIL: chain_and_attach");
    puts(test_two_loads_one_handle() == 0 ? "two_loads_one_handle: ok" : "FAIL: two_loads_one_handle");
    puts(test_missing_dependency_dll() == 0 ? "missing_dependency_dll: ok" : "FAIL: missing_dependency_dll");
    puts(test_missing_procedure_dll() == 0 ? "missing_procedure_dll: ok" : "FAIL: missing_procedure_dll");
    return 0;
}
