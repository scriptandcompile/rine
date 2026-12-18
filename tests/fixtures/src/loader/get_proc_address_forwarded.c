// Tests GetProcAddress following forwarded exports (issue #20). The
// hand-built dll_forward.dll carries an export table GNU ld cannot emit:
// its names forward into a mapped DLL, through a chain, and into an
// implemented DLL plugin. A chain that names a module rine cannot load
// fails the lookup with ERROR_PROC_NOT_FOUND. rine never hands out a stub
// address.
#include <windows.h>
#include "rine_test.h"

typedef int (*dll_add_fn)(int, int);
typedef DWORD (*get_current_process_id_fn)(void);

static HMODULE add = NULL; // dll_add.dll, mapped for the forwards to land in
static HMODULE forwarder = NULL; // dll_forward.dll, the hand-built table

static int load_fixtures(void) {
    add = LoadLibraryExW(L"dll_add", NULL, DONT_RESOLVE_DLL_REFERENCES);
    forwarder =
        LoadLibraryExW(L"dll_forward", NULL, DONT_RESOLVE_DLL_REFERENCES);
    return (add != NULL && forwarder != NULL) ? 0 : 1;
}

// ── Forward to a mapped DLL: the guest calls through the forwarded name ──

static int test_forward_to_mapped_dll(void) {
    dll_add_fn forwarded = (dll_add_fn)GetProcAddress(forwarder, "ForwardAdd");
    if (forwarded == NULL) return 1;
    if (forwarded(20, 22) != 42) return 2;

    // The forward answers the target module's own export address.
    FARPROC direct = GetProcAddress(add, "dll_add");
    if ((void *)forwarded != (void *)direct) return 3;
    return 0;
}

// ── A forwarder that forwards: the chain lands on dll_add ───────────────

static int test_forward_chain(void) {
    // ForwardChain names dll_forward!ForwardAdd, which names dll_add!dll_add.
    dll_add_fn chained = (dll_add_fn)GetProcAddress(forwarder, "ForwardChain");
    if (chained == NULL) return 1;
    if (chained(20, 22) != 42) return 2;

    FARPROC direct = GetProcAddress(add, "dll_add");
    if ((void *)chained != (void *)direct) return 3;
    return 0;
}

// ── Forward into an implemented DLL plugin: callable by address ─────────

static int test_forward_to_plugin(void) {
    // ForwardKernel names kernel32!GetCurrentProcessId, and kernel32 is an
    // implemented plugin: the registry answers its export address.
    get_current_process_id_fn forwarded =
        (get_current_process_id_fn)GetProcAddress(forwarder, "ForwardKernel");
    if (forwarded == NULL) return 1;
    if (forwarded() != GetCurrentProcessId()) return 2;
    return 0;
}

// ── A chain naming a module rine cannot load fails the lookup ───────────

static int test_forward_broken(void) {
    SetLastError(0);
    FARPROC forwarded = GetProcAddress(forwarder, "ForwardBroken");
    if (forwarded != NULL) return 1;
    if (GetLastError() != ERROR_PROC_NOT_FOUND) return 2;
    return 0;
}

// ── A forwarding loop is refused, not resolved ──────────────────────────

static int test_forward_loop(void) {
    // ForwardLoop names its own export: the chain walks to its depth limit
    // and fails, rather than resolving forever or handing out an address.
    SetLastError(0);
    FARPROC forwarded = GetProcAddress(forwarder, "ForwardLoop");
    if (forwarded != NULL) return 1;
    if (GetLastError() != ERROR_PROC_NOT_FOUND) return 2;
    return 0;
}

// ── main ────────────────────────────────────────────────────────────────

int main(void) {
    if (load_fixtures() != 0) {
        puts("FAIL: load dll_add and dll_forward");
        return 1;
    }

    puts(test_forward_to_mapped_dll() == 0 ? "forward_to_mapped_dll: ok"
                                           : "FAIL: forward_to_mapped_dll");
    puts(test_forward_chain() == 0 ? "forward_chain: ok" : "FAIL: forward_chain");
    puts(test_forward_to_plugin() == 0 ? "forward_to_plugin: ok"
                                       : "FAIL: forward_to_plugin");
    puts(test_forward_broken() == 0 ? "forward_broken: ok" : "FAIL: forward_broken");
    puts(test_forward_loop() == 0 ? "forward_loop: ok" : "FAIL: forward_loop");
    return 0;
}
