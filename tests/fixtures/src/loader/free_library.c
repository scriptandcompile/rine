// Tests FreeLibrary's reference counting (issue #19). Loads increment a
// module's reference count; FreeLibrary drops one per call. At the last
// reference the DLL's detach notification runs and its record leaves the
// table: lookups stop answering until a fresh load maps the file again,
// and that load attaches again. A handle nothing answers fails with an
// accurate last error and leaves live modules alone.
#include <windows.h>
#include "rine_test.h"

typedef int (*free_lib_probe_fn)(void);

static free_lib_probe_fn answer_probe(HMODULE module) {
    return (free_lib_probe_fn)GetProcAddress(module, "free_lib_probe");
}

// ── Loads increment; one FreeLibrary decrements ──────────────────────────

static int test_outstanding_references_keep_module(void) {
    // Two loads, one handle and one reference count shared by both.
    HMODULE first = LoadLibraryA("dll_freed");
    HMODULE second = LoadLibraryA("dll_freed.dll");
    if (first == NULL || second == NULL || first != second) return 1;

    // One free drops one reference: the module stays loaded and answers.
    if (!FreeLibrary(first)) return 2;
    if (GetModuleHandleA("dll_freed.dll") != second) return 3;
    free_lib_probe_fn probe = answer_probe(second);
    if (probe == NULL || probe() != 42) return 4;

    // The last reference runs the detach trace line and drops the record:
    // the name lookup fails with an accurate last error now...
    if (!FreeLibrary(second)) return 5;
    SetLastError(0);
    if (GetModuleHandleA("dll_freed.dll") != NULL) return 6;
    if (GetLastError() != ERROR_MOD_NOT_FOUND) return 7;

    // ...and the stale handle answers nothing at all.
    SetLastError(0);
    if (GetProcAddress(first, "free_lib_probe") != NULL) return 8;
    if (GetLastError() != ERROR_MOD_NOT_FOUND) return 9;
    return 0;
}

// ── Reloading after unload reruns initialization ─────────────────────────

static int test_reload_reruns_attach(void) {
    // This load writes the fixture's third attach line: the trace shows
    // attach, detach, attach around the reload.
    HMODULE reloaded = LoadLibraryA("dll_freed.dll");
    if (reloaded == NULL) return 1;

    // FROM_ADDRESS/UNCHANGED_REFCOUNT answers the handle and leaves the
    // count untouched: this module answers one load, so the single
    // FreeLibrary below still reaches zero and runs the detach line — a
    // reference taken by the query would have kept the module loaded.
    void *probe = (void *)GetProcAddress(reloaded, "free_lib_probe");
    if (probe == NULL) return 2;
    HMODULE by_address = NULL;
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                                GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                            (LPCWSTR)probe, &by_address))
        return 3;
    if (by_address != reloaded) return 4;

    if (!FreeLibrary(reloaded)) return 5;
    return 0;
}

// ── An invalid handle never unloads a live module ────────────────────────

static int test_invalid_handle_keeps_live_module(void) {
    HMODULE live = LoadLibraryA("dll_freed.dll");
    if (live == NULL) return 1;

    SetLastError(0);
    if (FreeLibrary((HMODULE)(size_t)0xdead5678)) return 2;
    if (GetLastError() != ERROR_MOD_NOT_FOUND) return 3;
    SetLastError(0);
    if (FreeLibrary(NULL)) return 4;
    if (GetLastError() != ERROR_MOD_NOT_FOUND) return 5;

    // The live module stands: name, handle, and export call answer as
    // before — the refused frees took no reference.
    if (GetModuleHandleA("dll_freed.dll") != live) return 6;
    free_lib_probe_fn probe = answer_probe(live);
    if (probe == NULL || probe() != 42) return 7;

    if (!FreeLibrary(live)) return 8;
    return 0;
}

// ── Over-decrementing is a clean failure, not a crash ────────────────────

static int test_over_free_clean_failure(void) {
    // Every reference this fixture took is already gone: the stale handle
    // and a never-loaded one both fail with an accurate last error.
    SetLastError(0);
    if (FreeLibrary(NULL)) return 1;
    if (GetLastError() != ERROR_MOD_NOT_FOUND) return 2;
    SetLastError(0);
    if (FreeLibrary((HMODULE)(size_t)0x10000)) return 3;
    if (GetLastError() != ERROR_MOD_NOT_FOUND) return 4;
    return 0;
}

// ── main ─────────────────────────────────────────────────────────────────

int main(void) {
    puts(test_outstanding_references_keep_module() == 0
             ? "outstanding_references_keep_module: ok"
             : "FAIL: outstanding_references_keep_module");
    puts(test_reload_reruns_attach() == 0 ? "reload_reruns_attach: ok"
                                          : "FAIL: reload_reruns_attach");
    puts(test_invalid_handle_keeps_live_module() == 0
             ? "invalid_handle_keeps_live_module: ok"
             : "FAIL: invalid_handle_keeps_live_module");
    puts(test_over_free_clean_failure() == 0 ? "over_free_clean_failure: ok"
                                             : "FAIL: over_free_clean_failure");
    return 0;
}
