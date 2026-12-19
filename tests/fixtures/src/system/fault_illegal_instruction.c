// C integration fixture for the fault record lane (issue #29).
// Executes ud2, the illegal opcode, where the host answers SIGILL; the
// guest's installed top-level filter returns EXCEPTION_EXECUTE_HANDLER, so
// the record names the illegal-instruction code and that disposition. The
// crash lane still exits 128 + SIGILL.

#include <windows.h>

static LONG WINAPI test_filter(struct _EXCEPTION_POINTERS* exception_info) {
    (void)exception_info;
    const char marker[] = "seh_filter_called: ok\n";
    DWORD written = 0;
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    WriteFile(out, marker, (DWORD)(sizeof(marker) - 1), &written, NULL);
    return EXCEPTION_EXECUTE_HANDLER;
}

int main(void) {
    SetUnhandledExceptionFilter(test_filter);

    __asm__ __volatile__("ud2");

    /* Never reached: the exit-code stage leaves the run. */
    return 3;
}
