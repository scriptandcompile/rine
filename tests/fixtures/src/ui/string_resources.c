// Test LoadStringA/LoadStringW against the guest's own string table.
//
// Every probe dumps the answer plus the buffer byte right after the copied
// count, so the exact stdout pins Windows' documented copy shape: no
// terminating null, truncation to the capacity, and failures leaving the
// caller's buffer untouched.

#include <windows.h>
#include <stdio.h>
#include <string.h>

/* Sentinel-filled buffers: the byte after the copy must stay the sentinel,
 * proving no null terminator was written and nothing was written past the
 * count. `show` is the byte/unit count the probe dumps. */
static void probe_a(HINSTANCE module, unsigned id, int caps, int show) {
    char buffer[64];
    int ret;
    memset(buffer, 0x5A, sizeof(buffer));
    ret = LoadStringA(module, id, buffer, caps);
    printf("A id=%u caps=%d ret=%d bytes:", id, caps, ret);
    for (int i = 0; i < show; i++)
        printf(" %02X", (unsigned char)buffer[i]);
    printf(" tail=%02X\n", (unsigned char)buffer[show]);
}

static void probe_w(HINSTANCE module, unsigned id, int caps, int show) {
    WCHAR buffer[64];
    int ret;
    for (unsigned i = 0; i < 64; i++)
        buffer[i] = 0x5A;
    ret = LoadStringW(module, id, buffer, caps);
    printf("W id=%u caps=%d ret=%d units:", id, caps, ret);
    for (int i = 0; i < show; i++)
        printf(" %04X", buffer[i]);
    printf(" tail=%04X\n", buffer[show]);
}

int main(void) {
    HINSTANCE self = GetModuleHandle(NULL);

    /* The plain answer, in both entry points. */
    probe_a(self, 1, 64, 12);
    probe_w(self, 1, 64, 12);

    /* Truncation: the copy stops at the capacity, the count is truncated
     * too, and nothing after the copy is written. */
    probe_a(self, 1, 5, 5);
    probe_w(self, 1, 3, 3);

    /* An empty entry answers 0 with the buffer untouched. */
    probe_a(self, 3, 64, 0);
    probe_w(self, 3, 64, 0);

    /* The ANSI entry converts the UTF-16 units back through cp1252; the W
     * entry answers the raw units. */
    probe_a(self, 6, 64, 6);
    probe_w(self, 6, 64, 6);

    /* One long string, truncated to tiny capacities through both entries. */
    probe_a(self, 7, 5, 5);
    probe_w(self, 7, 3, 3);

    /* Block edges: ids 15 and 16 live in different RT_STRING blocks. */
    probe_a(self, 15, 64, 10);
    probe_a(self, 16, 64, 10);

    /* Two language variants of one id: the lowest numeric LANGID (German)
     * answers. */
    probe_a(self, 32, 64, 14);
    probe_w(self, 32, 64, 14);

    /* An unknown id answers 0 with the buffer untouched, in both entries. */
    probe_a(self, 4242, 64, 0);
    probe_w(self, 4242, 64, 0);

    /* Non-positive capacities and a null buffer answer 0. */
    probe_a(self, 1, 0, 0);
    probe_a(self, 1, -1, 0);
    {
        int ret = LoadStringA(self, 1, NULL, 64);
        printf("A null-buffer ret=%d\n", ret);
    }

    /* The documented Win16-compat hand: hinstance == 0 reads the main
     * executable module's own file, the same string table. */
    probe_a(0, 1, 64, 12);
    probe_w(0, 1, 64, 12);

    return 0;
}
