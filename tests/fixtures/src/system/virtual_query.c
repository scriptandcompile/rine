// Tests VirtualQuery answers the region records rine keeps: an allocated
// region answers its base, size, state, type and protection; a range no
// region covers answers MEM_FREE with zeroed fields; and a probe inside the
// main image or a DLL the module table mapped answers MEM_IMAGE, not free.
// Tests: VirtualAlloc, VirtualQuery, GetModuleHandle, LoadLibrary, FreeLibrary.
#include <windows.h>
#include "rine_test.h"

// ── An allocated region answers its own record ───────────────────

static int test_query_allocated_region(void) {
    MEMORY_BASIC_INFORMATION info;
    SIZE_T region_size;
    char *region = (char *) VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE,
                                         PAGE_READWRITE);
    if (region == NULL) return 1;

    memset(&info, 0, sizeof info);
    if (VirtualQuery(region, &info, sizeof info) != sizeof info) return 1;
    if (info.BaseAddress != region) return 1;
    if (info.AllocationBase != region) return 1;
    if (info.RegionSize < 4096) return 1;
    if (info.State != (MEM_COMMIT | MEM_RESERVE)) return 1;
    if (info.AllocationProtect != PAGE_READWRITE) return 1;
    if (info.Protect != PAGE_READWRITE) return 1;
    if (info.Type != MEM_PRIVATE) return 1;

    // A query past the region's base but inside it answers the same record.
    memset(&info, 0, sizeof info);
    if (VirtualQuery(region + 8, &info, sizeof info) != sizeof info) return 1;
    if (info.BaseAddress != region) return 1;
    if (info.State != (MEM_COMMIT | MEM_RESERVE)) return 1;

    // A query at the end of the region answers no record, so a free range.
    region_size = info.RegionSize;
    memset(&info, 0, sizeof info);
    if (VirtualQuery(region + region_size, &info, sizeof info) != sizeof info)
        return 1;
    if (info.State != MEM_FREE) return 1;

    if (!VirtualFree(region, 0, MEM_RELEASE)) return 1;
    return 0;
}

// ── A range no region covers answers MEM_FREE, fields zeroed ─────

static int test_query_free_range(void) {
    MEMORY_BASIC_INFORMATION info;
    // The fixture's own stack belongs to no region the memory APIs made.
    char probe = 0;

    memset(&info, 0xAA, sizeof info);
    if (VirtualQuery((const void *) &probe, &info, sizeof info) != sizeof info)
        return 1;
    if (info.State != MEM_FREE) return 1;
    if (info.BaseAddress != NULL) return 1;
    if (info.AllocationBase != NULL) return 1;
    if (info.RegionSize != 0) return 1;
    if (info.AllocationProtect != 0) return 1;
    if (info.Protect != 0) return 1;
    if (info.Type != 0) return 1;
    return 0;
}

// ── A probe inside the loader-mapped image answers MEM_IMAGE ─────

static const char image_probe[] = "a probe inside the image belongs to it";

static int test_query_image_region(void) {
    MEMORY_BASIC_INFORMATION info;
    HMODULE image = GetModuleHandle(NULL);
    if (image == NULL) return 1;

    memset(&info, 0, sizeof info);
    if (VirtualQuery((const void *) image_probe, &info, sizeof info) != sizeof info)
        return 1;
    if (info.State != MEM_IMAGE) return 1;
    if (info.Type != MEM_IMAGE) return 1;
    if (info.BaseAddress == NULL) return 1;
    if (info.RegionSize == 0) return 1;
    // The record bounds the region the probe sits in, and names the base the
    // loader mapped the image at.
    if ((const char *) info.BaseAddress > image_probe) return 1;
    if ((const char *) info.BaseAddress + info.RegionSize <= image_probe) return 1;
    if (info.AllocationBase != (const char *) image) return 1;
    return 0;
}

// ── A DLL the module table mapped answers its region, then leaves it ──────

static int test_query_loaded_image_region(void) {
    MEMORY_BASIC_INFORMATION info;
    // A fixture DLL with no DllMain of its own: the module table's record
    // carries its mapping, and the handle names the base the loader mapped it
    // at, so a probe just inside the handle lands in the image's region.
    HMODULE dll = LoadLibraryA("dll_ok");
    if (dll == NULL) return 1;

    memset(&info, 0, sizeof info);
    if (VirtualQuery((const char *) dll + 8, &info, sizeof info) != sizeof info)
        return 1;
    if (info.State != MEM_IMAGE) return 1;
    if (info.Type != MEM_IMAGE) return 1;
    if (info.BaseAddress != (char *) dll) return 1;
    if (info.AllocationBase != (char *) dll) return 1;
    if (info.RegionSize == 0) return 1;

    // The last FreeLibrary drops the module record, and its region with it:
    // the same probe now answers a free range.
    if (!FreeLibrary(dll)) return 1;
    memset(&info, 0, sizeof info);
    if (VirtualQuery((const char *) dll + 8, &info, sizeof info) != sizeof info)
        return 1;
    if (info.State != MEM_FREE) return 1;
    return 0;
}

// ── Main ─────────────────────────────────────────────────────────

int main(void) {
    if (test_query_allocated_region() != 0) { puts("FAIL: allocated_region"); return 1; }
    puts("allocated_region: ok");

    if (test_query_free_range() != 0) { puts("FAIL: free_range"); return 1; }
    puts("free_range: ok");

    if (test_query_image_region() != 0) { puts("FAIL: image_region"); return 1; }
    puts("image_region: ok");

    if (test_query_loaded_image_region() != 0) { puts("FAIL: loaded_image_region"); return 1; }
    puts("loaded_image_region: ok");

    return 0;
}
