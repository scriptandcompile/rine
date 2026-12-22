// The handle-table query lane (issue #74, roadmap R8c): the guest opens
// an event and a mutex handle and keeps both live while a dev-socket
// consumer or an embedding session's driver thread answers the
// handle-table query mid-run. It then closes the event, and a second
// query sees the fold drop it while the mutex stays live.
#include <windows.h>
#include "rine_test.h"

int main(void) {
    HANDLE event = CreateEventA(NULL, TRUE, FALSE, NULL);
    if (event == NULL) {
        puts("FAIL: create event");
        return 1;
    }
    HANDLE mutex = CreateMutexA(NULL, FALSE, NULL);
    if (mutex == NULL) {
        puts("FAIL: create mutex");
        return 1;
    }

    puts("handle_query: handles live");

    // The first handle-table query answers both rows with their kind and
    // detail while the event is still open.
    Sleep(1500);

    CloseHandle(event);
    puts("handle_query: event closed");

    // The second query drops the event row and keeps the mutex's.
    Sleep(1500);

    CloseHandle(mutex);
    puts("handle_query: done");
    return 0;
}
