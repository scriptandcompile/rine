// C integration fixture for the TerminateProcess exit-code path (issue
// #30). The installed top-level filter terminates the process from the
// dispatcher's filter stage: the run leaves with the filter's own chosen
// code, not the host-signal arithmetic an unfiltered crash answers with.
// The marker is written unbuffered: the run leaves through libc _exit,
// which drops buffered stdio.

#include <windows.h>

static LONG WINAPI terminate_filter(struct _EXCEPTION_POINTERS* exception_info) {
    (void)exception_info;
    const char marker[] = "filter_terminates: ok\n";
    DWORD written = 0;
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    WriteFile(out, marker, (DWORD)(sizeof(marker) - 1), &written, NULL);

    TerminateProcess(GetCurrentProcess(), 42);

    /* Never reached: TerminateProcess leaves the run right there. */
    return EXCEPTION_EXECUTE_HANDLER;
}

int main(void) {
    SetUnhandledExceptionFilter(terminate_filter);

    /* Offset 0xdead inside page zero: unmapped on both arch lanes, so the
       fault stage names the access violation and runs the filter. */
    *(volatile int*)(size_t)0xdead = 1;

    /* Never reached: the filter drove the exit-code stage. */
    return 3;
}
