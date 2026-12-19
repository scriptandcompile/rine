// C integration fixture for the ICEBP record lane (issue #31).
// Executes the 0xF1 ICEBP probe, the in-circuit-emulator breakpoint.
// SIGTRAP joins rine's fatal signals, so the kernel's debug trap reaches
// the dispatcher rather than default-killing the run. The record names
// the breakpoint code. The kernel reports the probe as its debug trap,
// trap number 1. The installed filter answers
// EXCEPTION_EXECUTE_HANDLER, so the dispatcher's exit-code stage ends
// the run with 128 + SIGTRAP as a clean exit code. The marker is written
// unbuffered: the run leaves through libc _exit, which drops buffered
// stdio.

#include <windows.h>

static LONG WINAPI test_filter(struct _EXCEPTION_POINTERS* exception_info) {
    (void)exception_info;
    const char marker[] = "icebp_filter_called: ok\n";
    DWORD written = 0;
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    WriteFile(out, marker, (DWORD)(sizeof(marker) - 1), &written, NULL);
    return EXCEPTION_EXECUTE_HANDLER;
}

int main(void) {
    SetUnhandledExceptionFilter(test_filter);

    /* 0xF1 ICEBP: the debug-register probe. Both arch lanes spell it the
       same way, a SIGTRAP the kernel reports as trap number 1. */
    __asm__ __volatile__(".byte 0xf1");

    /* Never reached: the exit-code stage leaves the run. */
    return 3;
}
