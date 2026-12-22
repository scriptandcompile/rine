// The threads and children query lane (issue #75, roadmap R8d): the guest
// creates a worker thread and a child process and keeps the child handles
// live while a dev-socket consumer or an embedding session's driver thread
// answers the threads and children queries mid-run. The child exe path
// arrives in RINE_STATE_CHILD — the harness names the sibling fixture that
// exits with code 42. The worker thread exits with code 43 before the
// fixture joins it. The child handles close last, so the queries land on
// the child's pid and handles while the child is live, and a query issued
// after the CloseHandle pair shows the child rows gone.
#include <windows.h>
#include "rine_test.h"

#define WORKER_EXIT_CODE 43

static DWORD WINAPI worker_thread(LPVOID param) {
    // Sleep is the API call whose ApiCall row must stamp the same thread
    // id the threads answer carries for this row.
    Sleep((DWORD)(ULONG_PTR)param);
    return WORKER_EXIT_CODE;
}

int main(void) {
    char child_path[MAX_PATH];
    DWORD len = GetEnvironmentVariableA("RINE_STATE_CHILD", child_path, sizeof(child_path));
    if (len == 0 || len >= sizeof(child_path)) {
        puts("FAIL: RINE_STATE_CHILD names no child exe");
        return 1;
    }

    HANDLE thread = CreateThread(NULL, 0, worker_thread, (LPVOID)(ULONG_PTR)7, 0, NULL);
    if (thread == NULL) {
        puts("FAIL: create thread");
        return 1;
    }

    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    ZeroMemory(&si, sizeof(si));
    si.cb = sizeof(si);
    ZeroMemory(&pi, sizeof(pi));
    if (!CreateProcessA(child_path, NULL, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi)) {
        puts("FAIL: create child process");
        return 1;
    }

    puts("state_query: thread and child live");

    // The mid-run queries: the thread rows answer with the ids the ApiCall
    // rows stamp, and the child rows answer with the host pid the handle
    // traffic spelled and the handles the run was handed.
    Sleep(1500);

    WaitForSingleObject(thread, INFINITE);
    CloseHandle(thread);
    puts("state_query: thread joined");

    // The child has exited by now: the reaper's traffic stamped its exit
    // code onto the child rows before these closes drop them.
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    puts("state_query: child handles closed");

    // The post-close queries: the child rows are gone while the thread
    // row keeps answering, exit code stamped and all.
    Sleep(1500);

    puts("state_query: done");
    return 0;
}
