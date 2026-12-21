// Issue #60: a guest whose `GetVersion` import binds to a provider's
// call-through spy while the DLL's own implementation still answers: the
// v1 fixture provider (issue #57) stacks its `GetVersion` behind the
// spy's slot, and the packed version the guest sees is that
// implementation's answer, which no spy fabricates and no built-in
// answers. The `Sleep` spy wraps the built-in export beside it, handing
// through the guest's argument untouched, and `GetCurrentProcessId` shows
// the DLL's remaining exports keep their supplier.
#include <stdio.h>
#include <windows.h>

// The v1 fixture provider's `PROVIDER_VERSION` (issue #57): the only run
// that answers `GetVersion` with this value is the provider's own
// implementation, reached through the spy's tail-call.
#define PROVIDER_VERSION 0x12223322u

int main(void) {
    /* The wrapped version lane: the real answer reaches the guest,
     * unchanged by the spy tail-calling through it. */
    puts(GetVersion() == PROVIDER_VERSION ? "spy-original" : "other-version");

    /* The DLL's other exports keep coming from their supplier, the spy
     * touching only the slots its entries name. */
    puts(GetCurrentProcessId() != 0 ? "pid" : "no-pid");

    /* The argument lane: the guest's argument reaches the built-in
     * `Sleep` behind the spy untouched, and the call returns. */
    Sleep(7);
    puts("slept");
    return 0;
}
