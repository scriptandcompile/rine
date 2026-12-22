// The region-map query lane (issue #72, roadmap R8a): the guest maps a
// heap region and a virtual region and keeps both live while it sleeps,
// so an embedding session's driver thread answers a region-map query
// against the run's live region table while the run is in flight.
#include <windows.h>
#include "rine_test.h"

int main(void) {
    HANDLE heap = GetProcessHeap();
    char *heap_region = (char *)HeapAlloc(heap, 0, 64);
    if (heap_region == NULL) {
        puts("FAIL: heap alloc");
        return 1;
    }

    void *page_region = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if (page_region == NULL) {
        puts("FAIL: virtual alloc");
        return 1;
    }

    puts("region_query: regions live");

    // The driver thread's region-map query answers these rows while this
    // sleep keeps the run in flight.
    Sleep(2000);

    puts("region_query: done");
    return 0;
}
