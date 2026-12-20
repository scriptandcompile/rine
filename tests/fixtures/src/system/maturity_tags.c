// Tests the `ApiCall` maturity tags the wrapper carries for the partial
// and stubbed export lanes (issue #35).
#include <windows.h>
#include "rine_test.h"

// ── partial lane: gdi32's SetBkMode is partially implemented in rine ──────

static int test_partial_lane(void) {
    // rine's partial SetBkMode stores background-mode state for a DC; the
    // run only needs the call to cross the IAT through the wrapper, so the
    // answer it hands back never enters the assertion.
    SetBkMode(NULL, 1 /* OPAQUE */);
    return 0;
}

// ── stubbed lane: user32's GetSystemMetrics is stubbed in rine ────────────

static int test_stubbed_lane(void) {
    GetSystemMetrics(0 /* SM_CXSCREEN */);
    return 0;
}

// ── main ──────────────────────────────────────────────────────────────────

int main(void) {
    puts(test_partial_lane() == 0 ? "maturity_partial: ok" : "FAIL: maturity_partial");
    puts(test_stubbed_lane() == 0 ? "maturity_stubbed: ok" : "FAIL: maturity_stubbed");
    return 0;
}
