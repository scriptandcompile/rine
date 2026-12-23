// The richer region record lane (issue #78, roadmap R8g): the guest keeps
// a VirtualAlloc'd region live while an embedding session's driver thread
// answers a region-map query against it, and names the record the guest's
// own `VirtualQuery` answers for the region. The query's row must answer
// the very same protection, state, type and allocation base — the parent
// test compares the rows to these numbers.
#include <windows.h>
#include "rine_test.h"

int main(void) {
    HANDLE heap = GetProcessHeap();
    char *heap_region = (char *)HeapAlloc(heap, 0, 64);
    if (heap_region == NULL) {
        puts("FAIL: heap alloc");
        return 1;
    }

    char *region = (char *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE,
                                        PAGE_READWRITE);
    if (region == NULL) {
        puts("FAIL: virtual alloc");
        return 1;
    }

    MEMORY_BASIC_INFORMATION info;
    memset(&info, 0, sizeof info);
    if (VirtualQuery(region, &info, sizeof info) != sizeof info) {
        puts("FAIL: virtual query");
        return 1;
    }
    if (info.BaseAddress != region || info.AllocationBase != region) {
        puts("FAIL: query names the allocated base");
        return 1;
    }
    if (info.RegionSize < 4096) {
        puts("FAIL: query names the region size");
        return 1;
    }

    // The scalars `VirtualQuery` answers: the parent test compares the
    // region-map row to these numbers.
    put_kv_int("region_query_record protect", (int)info.Protect);
    put_kv_int("region_query_record state", (int)info.State);
    put_kv_int("region_query_record type", (int)info.Type);

    puts("region_query_record: record live");

    // The driver thread's region-map query answers this row while this
    // sleep keeps the run in flight.
    Sleep(2000);

    puts("region_query_record: done");
    return 0;
}
