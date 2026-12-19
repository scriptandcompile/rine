// C integration fixture for the INT1 record lane (issue #31).
// Executes int $1, the INT1 debug trap. No debug register can attribute
// the fault, so the kernel sends a SIGSEGV spelled SI_KERNEL, and rine
// names the single-step record instead of the access violation it once
// named. The installed filter answers EXCEPTION_EXECUTE_HANDLER, so the
// dispatcher's exit-code stage ends the run with 128 + SIGSEGV as a
// clean exit code. The marker is written unbuffered: the run leaves
// through libc _exit, which drops buffered stdio.

#include <windows.h>

static LONG WINAPI test_filter(struct _EXCEPTION_POINTERS* exception_info) {
    (void)exception_info;
    const char marker[] = "int1_filter_called: ok\n";
    DWORD written = 0;
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    WriteFile(out, marker, (DWORD)(sizeof(marker) - 1), &written, NULL);
    return EXCEPTION_EXECUTE_HANDLER;
}

int main(void) {
    SetUnhandledExceptionFilter(test_filter);

    /* int $1: the INT1 debug trap, reserved for the single-step. Both
       arch lanes deliver it as a SIGSEGV spelled SI_KERNEL. */
    __asm__ __volatile__("int $1");

    /* Never reached: the exit-code stage leaves the run. */
    return 3;
}
