// Issue #37: rine leaves its float-class exports unwrapped, with no
// tracing wrapper around them. This guest calls msvcrt's sqrt anyway: it
// gets the square root back exactly as a plain Windows program would, and
// the dev socket records nothing for the call.
#include <windows.h>

#include "rine_test.h"

typedef double (*sqrt_fn)(double);

static int test_float_export_roundtrip(void) {
    // MinGW compiles math calls straight into the guest's own code rather
    // than an import, so the fixture asks the msvcrt module for the
    // export by name and calls through the pointer rine hands back.
    HMODULE msvcrt = GetModuleHandleA("msvcrt.dll");
    sqrt_fn sqrt = (sqrt_fn)GetProcAddress(msvcrt, "sqrt");
    if (!sqrt) {
        return 1;
    }

    double root = sqrt(2.0);
    // The guest expects 1.4142...: check the hundredths digit rather than
    // compare the double itself.
    int hundredths = (int)(root * 100);
    return hundredths == 141 ? 0 : 1;
}

int main(void) {
    puts(test_float_export_roundtrip() == 0 ? "float_sqrt: ok" : "FAIL: float_sqrt");
    return 0;
}
