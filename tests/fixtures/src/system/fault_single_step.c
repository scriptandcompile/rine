// C integration fixture for the hardware single-step record lane
// (issue #31). Arms the trap flag in the guest's own flags: the kernel
// reports the next instruction boundary as a SIGTRAP trap number 2,
// rine's TRAP_TRACE spelling, and the record names the single-step code.
// SIGTRAP joins rine's fatal signals, so the step trap reaches the
// dispatcher rather than default-killing the run. The installed filter
// answers EXCEPTION_EXECUTE_HANDLER, so the dispatcher's exit-code stage
// ends the run with 128 + SIGTRAP as a clean exit code. The marker is
// written unbuffered: the run leaves through libc _exit, which drops
// buffered stdio.

#include <windows.h>

static LONG WINAPI test_filter(struct _EXCEPTION_POINTERS* exception_info) {
    (void)exception_info;
    const char marker[] = "single_step_filter_called: ok\n";
    DWORD written = 0;
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    WriteFile(out, marker, (DWORD)(sizeof(marker) - 1), &written, NULL);
    return EXCEPTION_EXECUTE_HANDLER;
}

int main(void) {
    SetUnhandledExceptionFilter(test_filter);

    /* Arm TF in the saved flags before popping them back: the next
       instruction boundary traps. Both arch lanes spell the trap the
       same way, a SIGTRAP the kernel reports as trap number 2. */
#ifdef __x86_64__
    __asm__ __volatile__("pushfq\n\t"
                         "orq $0x100, (%%rsp)\n\t"
                         "popfq"
                         ::: "cc", "memory");
#else
    __asm__ __volatile__("pushfl\n\t"
                         "orl $0x100, (%%esp)\n\t"
                         "popfl"
                         ::: "cc", "memory");
#endif

    /* The step trap answers between the pop and this store. */
    volatile int step_here = 0;
    (void)step_here;

    /* Never reached: the exit-code stage leaves the run. */
    return 3;
}
