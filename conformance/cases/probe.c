// A probe for the differential lane (issue #81, roadmap R9a). The case
// prints answers no two engines agree on — thread and process ids, clock
// reads, and pointers — which the normalization pass collapses before the
// diff, beside fixed answer lines every engine must print identically.
// No vendored Wine material yet: the thread-port ticket carries the
// license audit ahead of those.
//
// The case must run unchanged under `wine` and under rine, so it follows the
// fixture standard: puts, no printf (MinGW's printf drags unimplemented CRT
// imports into the import table), and only kernel32 answers both engines
// implement.

#include <windows.h>

#include "rine_test.h"

// Print "label: 0x<hex>" without printf; the lane folds every 0x-shaped
// token to one placeholder before comparing, whichever engine supplied it.
static void put_kv_hex(const char *label, unsigned long long value)
{
    char buf[256];
    char digits[19];
    static const char hex[] = "0123456789abcdef";
    int i = 0;
    int llen = (int)strlen(label);

    if (value == 0) {
        digits[i++] = '0';
    } else {
        while (value > 0) {
            digits[i++] = hex[value & 0xf];
            value >>= 4;
        }
    }

    memcpy(buf, label, llen);
    buf[llen] = ':';
    buf[llen + 1] = ' ';
    buf[llen + 2] = '0';
    buf[llen + 3] = 'x';
    for (int j = 0; j < i; j++)
        buf[llen + 4 + j] = digits[i - 1 - j];
    buf[llen + 4 + i] = '\0';
    puts(buf);
}

int main(void)
{
    void *region;

    puts("probe start");

    // Thread and process ids: every engine names its own run its answer.
    put_kv_int("pid", (int)GetCurrentProcessId());
    put_kv_int("tid", (int)GetCurrentThreadId());

    // A clock answer: the millisecond count since some system start, which
    // no two engines agree on.
    put_kv_int("tick", (int)GetTickCount());

    // Pointer-shaped answers: the region the guest allocated, and the
    // command line the loader built for the guest.
    region = VirtualAlloc(NULL, 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    put_kv_hex("region", (unsigned long long)(size_t)region);
    put_kv_hex("cmdline", (unsigned long long)(size_t)GetCommandLineA());

    VirtualFree(region, 0, MEM_RELEASE);

    puts("probe end");
    return 0;
}
