// C integration fixture for the breakpoint record lane (issue #31).
// Executes int3, the INT3 breakpoint trap. SIGTRAP joins rine's fatal
// signals, so the trap reaches the dispatcher rather than default-killing
// the run. The record names the breakpoint code. The kernel spells the
// INT3 trap's si_code SI_KERNEL. The installed filter answers
// EXCEPTION_EXECUTE_HANDLER, so the dispatcher's exit-code stage ends
// the run with 128 + SIGTRAP as a clean exit code. The marker is written
// unbuffered: the run leaves through libc _exit, which drops buffered
// stdio.

#include <windows.h>

static LONG WINAPI test_filter(struct _EXCEPTION_POINTERS* exception_info) {
    (void)exception_info;
    const char marker[] = "breakpoint_filter_called: ok\n";
    DWORD written = 0;
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    WriteFile(out, marker, (DWORD)(sizeof(marker) - 1), &written, NULL);
    return EXCEPTION_EXECUTE_HANDLER;
}

int main(void) {
    SetUnhandledExceptionFilter(test_filter);

    /* int3: the breakpoint trap. Both arch lanes deliver it as SIGTRAP. */
    __asm__ __volatile__("int3");

    /* Never reached: the exit-code stage leaves the run. */
    return 3;
}
