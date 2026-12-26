// Crosses the msvcrt setvbuf and fflush ABI (issue #106): the guest picks
// _IONBF on stdout, and the run puts each write at the call, so msvcrt
// bytes answer before a later direct WriteFile. A pending puts lands with
// fflush before the next WriteFile.
#include <stdio.h>
#include <windows.h>

int main(void) {
    DWORD written;
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);

    if (setvbuf(stdout, NULL, _IONBF, 0) != 0) {
        puts("stdio_buffer_setvbuf_failed");
        return 1;
    }

    /* The _IONBF stream answers at the call: P1 precedes W1. */
    puts("P1");
    WriteFile(out, "W1", 2, &written, NULL);

    /* fflush lands the pending bytes at the call: P2 precedes W2. */
    puts("P2");
    if (fflush(stdout) != 0) {
        puts("stdio_buffer_fflush_failed");
        return 1;
    }
    WriteFile(out, "W2", 2, &written, NULL);

    puts("stdio_buffer_order: ok");
    return 0;
}
