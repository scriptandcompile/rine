// issue #53: the run's `[runtime]` hang budget must stop a guest that
// outlives its budget instead of the launcher waiting forever. This guest
// wedges on purpose: one unbuffered marker line through kernel32
// `WriteFile` (never CRT stdio — the run leaves through rine's exit seam,
// where a C stream buffer would lose its tail in the harness's pipe), then
// a ten-minute `Sleep`. The budget must expire while the sleep still holds
// the entry point, long before the harness's own outer beat, so the exit
// code the harness reads is rine's failure stop, not a group kill.
//
// The trailing marker below proves the budget never expires at all: a
// budgeted run must never wake this guest.

#include <windows.h>

int main(void) {
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    const char *marker = "wedged: entry point holds the sleep\n";
    DWORD written;

    WriteFile(out, marker, (DWORD)lstrlenA(marker), &written, NULL);
    Sleep(600000);

    WriteFile(out, "woke_up: no budget fired\n", 25, &written, NULL);
    return 0;
}
