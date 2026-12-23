// The TLS slots query lane (issue #77, roadmap R8f). The guest allocates
// three TLS slots and frees them in steps, pausing at each step so a
// dev-socket consumer or an embedding session's driver thread can
// enumerate the live indices mid-run. The run's TlsAlloc and TlsFree
// traffic is the answer: a consumer reads the live slots without
// accumulating events.
#include <windows.h>
#include "rine_test.h"

int main(void) {
    int first = TlsAlloc();
    int second = TlsAlloc();
    int third = TlsAlloc();
    if (first == TLS_OUT_OF_INDEXES || second == TLS_OUT_OF_INDEXES
        || third == TLS_OUT_OF_INDEXES) {
        puts("FAIL: tls alloc");
        return 1;
    }

    TlsFree(first);
    puts("tls_query: first slot freed");

    // The first window: the queries land while the second and third slots
    // live and the first is gone.
    puts("tls_query: two slots live");
    Sleep(2000);

    TlsFree(second);
    puts("tls_query: second slot freed");

    // The second window: only the third slot lives.
    Sleep(2000);

    TlsFree(third);
    puts("tls_query: done");
    return 0;
}
