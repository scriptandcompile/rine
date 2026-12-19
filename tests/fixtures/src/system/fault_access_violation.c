// C integration fixture for the fault record lane (issue #29).
// Writes through an unmapped address in the null page, where the host
// answers SIGSEGV at the known address. The fixture installs no filter of
// its own, but the guest C runtime does at startup: its handler chains the
// fault and answers with EXCEPTION_CONTINUE_EXECUTION, which is what the
// record's disposition names. The marker is written unbuffered: the crash
// leaves through libc _exit, which drops buffered stdio.

#include <windows.h>

int main(void) {
    const char marker[] = "before_fault: ok\n";
    DWORD written = 0;
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    WriteFile(out, marker, (DWORD)(sizeof(marker) - 1), &written, NULL);

    /* Offset 0xdead inside page zero: unmapped on both arch lanes, so the
       host names the fault address as 0xdead. */
    *(volatile int*)(size_t)0xdead = 1;

    /* Never reached: the exit-code stage leaves the run. */
    return 3;
}
