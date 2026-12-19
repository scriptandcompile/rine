// Tests VirtualProtect answers the protection the region was set to before the
// call, records its own protection on the region, and lands PAGE_GUARD as
// region data VirtualQuery reports without faulting.
// Tests: VirtualAlloc, VirtualProtect, VirtualQuery, VirtualFree.
#include <windows.h>
#include "rine_test.h"

// ── The old-protection answer reads back what the region was set to ──

static int test_prior_protection(void) {
    MEMORY_BASIC_INFORMATION info;
    char *region = (char *) VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE,
                                         PAGE_READWRITE);
    if (region == NULL) return 1;

    DWORD prior = 0;
    if (!VirtualProtect(region, 4096, PAGE_READONLY, &prior)) return 1;
    // Not an echo of what the call was asked to set.
    if (prior != PAGE_READWRITE) return 1;

    // The record carries the new protection, and the protection the region
    // was allocated with stands untouched.
    memset(&info, 0, sizeof info);
    if (VirtualQuery(region, &info, sizeof info) != sizeof info) return 1;
    if (info.Protect != PAGE_READONLY) return 1;
    if (info.AllocationProtect != PAGE_READWRITE) return 1;

    // The next call answers the protection the last one recorded.
    if (!VirtualProtect(region, 4096, PAGE_READWRITE, &prior)) return 1;
    if (prior != PAGE_READONLY) return 1;

    if (!VirtualFree(region, 0, MEM_RELEASE)) return 1;
    return 0;
}

// ── A committed guard page reports its bit, and the query doesn't fault ──

static int test_guard_commit(void) {
    MEMORY_BASIC_INFORMATION info;
    char *region = (char *) VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE,
                                         PAGE_READWRITE);
    if (region == NULL) return 1;

    // PAGE_GUARD rides on a base protection: the call commits guard pages over
    // the region's read/write pages.
    DWORD prior = 0;
    if (!VirtualProtect(region, 4096, PAGE_READWRITE | PAGE_GUARD, &prior))
        return 1;
    // The prior protection names the base protection, guard bit clear.
    if (prior != PAGE_READWRITE) return 1;

    memset(&info, 0, sizeof info);
    if (VirtualQuery(region, &info, sizeof info) != sizeof info) return 1;
    if (info.Protect != (PAGE_READWRITE | PAGE_GUARD)) return 1;
    if (info.AllocationProtect != PAGE_READWRITE) return 1;

    // The next call answers the guard bit the last one recorded.
    if (!VirtualProtect(region, 4096, PAGE_READWRITE, &prior)) return 1;
    if (prior != (PAGE_READWRITE | PAGE_GUARD)) return 1;

    if (!VirtualFree(region, 0, MEM_RELEASE)) return 1;
    return 0;
}

// ── VirtualAlloc takes the guard bit and the query reports it ──────

static int test_guard_alloc(void) {
    MEMORY_BASIC_INFORMATION info;
    char *region = (char *) VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE,
                                         PAGE_READWRITE | PAGE_GUARD);
    if (region == NULL) return 1;

    memset(&info, 0, sizeof info);
    if (VirtualQuery(region, &info, sizeof info) != sizeof info) return 1;
    if (info.Protect != (PAGE_READWRITE | PAGE_GUARD)) return 1;
    // The state and type still come from the region record.
    if (info.State != (MEM_COMMIT | MEM_RESERVE)) return 1;
    if (info.Type != MEM_PRIVATE) return 1;

    if (!VirtualFree(region, 0, MEM_RELEASE)) return 1;
    return 0;
}

// ── Main ───────────────────────────────────────────────────────────

int main(void) {
    if (test_prior_protection() != 0) { puts("FAIL: prior_protection"); return 1; }
    puts("prior_protection: ok");

    if (test_guard_commit() != 0) { puts("FAIL: guard_commit"); return 1; }
    puts("guard_commit: ok");

    if (test_guard_alloc() != 0) { puts("FAIL: guard_alloc"); return 1; }
    puts("guard_alloc: ok");

    return 0;
}
