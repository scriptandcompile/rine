// Issue #46: rine wraps its partial ChildWindowFromPoint through the
// typed-slot lane. The guest hands the point over by value and crosses the
// wrapper intact, and the dev socket records the struct slot beside the
// widened HWND answer.
#include <windows.h>
#include "rine_test.h"

LRESULT CALLBACK WndProc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
    return DefWindowProc(hwnd, msg, wParam, lParam);
}

static int test_child_window_from_point(void) {
    WNDCLASSEXA wc = {0};
    wc.cbSize = sizeof(WNDCLASSEXA);
    wc.lpfnWndProc = WndProc;
    wc.hInstance = GetModuleHandle(NULL);
    wc.lpszClassName = "ChildPointWindowClass";
    if (!RegisterClassExA(&wc)) {
        return 1;
    }

    HWND parent = CreateWindowExA(0, "ChildPointWindowClass", "Parent",
                                  WS_OVERLAPPEDWINDOW, 0, 0, 64, 64, NULL,
                                  NULL, wc.hInstance, NULL);
    if (!parent) {
        return 1;
    }

    // No child window contains the point, so the partial answers the
    // parent handle; the by-value point and the HWND cross the typed
    // wrapper whole, which the dev socket records beside the run.
    POINT pt = {7, 9};
    HWND answer = ChildWindowFromPoint(parent, pt);
    BOOL intact = (answer == parent);

    DestroyWindow(parent);
    UnregisterClassA("ChildPointWindowClass", wc.hInstance);
    return intact ? 0 : 1;
}

int main(void) {
    puts(test_child_window_from_point() == 0 ? "child_window_from_point: ok"
                                             : "FAIL: child_window_from_point");
    return 0;
}
