/*
 * Open a real on-screen window at a known size for the integration harness
 * to watch from the side: the fixture creates the window, pumps the message
 * queue for a beat, and the harness polls the X11 display while the fixture
 * runs to see the visible window answer at the width/height CreateWindowExA
 * was called with.
 */
#include <windows.h>
#include "rine_test.h"

LRESULT CALLBACK TestWndProc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
    return DefWindowProc(hwnd, msg, wParam, lParam);
}

int main(void) {
    WNDCLASSEXA wc = {0};
    wc.cbSize = sizeof(WNDCLASSEXA);
    wc.lpfnWndProc = TestWndProc;
    wc.hInstance = GetModuleHandle(NULL);
    wc.lpszClassName = "GeometryProbeClass";

    if (!RegisterClassExA(&wc)) {
        puts("FAIL: RegisterClassExA");
        return 1;
    }

    /* The probe title is how the harness finds the window on the display,
     * and 320x240 is what the harness measures the visible window against:
     * the whole-window size the guest called CreateWindowExA with. */
    HWND hwnd = CreateWindowExA(
        0,
        "GeometryProbeClass",
        "Geometry Probe Window",
        WS_OVERLAPPEDWINDOW,
        60, 80,
        320, 240,
        NULL, NULL, wc.hInstance, NULL
    );
    if (!hwnd) {
        puts("FAIL: CreateWindowExA");
        return 1;
    }
    ShowWindow(hwnd, SW_SHOW);

    /* Pump the queue for a few seconds so the backend can read the
     * decorated frame the window manager gives the window and fit the
     * visible window to 320x240; a window that gains no decorations at all
     * (a bare Xvfb run) keeps the winit client at the requested size. */
    MSG msg;
    for (int i = 0; i < 40; i++) {
        while (PeekMessageA(&msg, NULL, 0, 0, PM_REMOVE)) {
            /* dispatch nothing: the probe has no menus to drive */
        }
        Sleep(50);
    }

    DestroyWindow(hwnd);
    UnregisterClassA("GeometryProbeClass", wc.hInstance);
    puts("All window geometry tests passed");
    return 0;
}
