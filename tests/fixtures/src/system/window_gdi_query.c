// The windows and GDI objects query lane (issue #79, roadmap R8h). The
// guest registers a window class, creates an overlapped window and a child
// window, and creates a memory device context that selects a bitmap and a
// brush. It pauses at each step so a dev-socket consumer or an embedding
// session's driver thread can enumerate the live windows and GDI objects
// mid-run. The run's window-handle and GDI handle traffic is the answer: a
// consumer reads each window's class, title and parent link, and each
// object's kind beside the device context that selects it, without
// accumulating events.
#include <windows.h>
#include "rine_test.h"

static LRESULT CALLBACK QueryWndProc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
    return DefWindowProc(hwnd, msg, wParam, lParam);
}

int main(void) {
    WNDCLASSEXA wc = {0};
    wc.cbSize = sizeof(WNDCLASSEXA);
    wc.lpfnWndProc = QueryWndProc;
    wc.hInstance = GetModuleHandle(NULL);
    wc.lpszClassName = "QueryWindowClass";
    if (!RegisterClassExA(&wc)) {
        puts("FAIL: register class");
        return 1;
    }

    HWND parent = CreateWindowExA(0, "QueryWindowClass", "Query Parent",
                                  WS_OVERLAPPEDWINDOW, 0, 0, 64, 64, NULL,
                                  NULL, wc.hInstance, NULL);
    if (!parent) {
        puts("FAIL: create parent window");
        return 1;
    }
    HWND child = CreateWindowExA(0, "QueryWindowClass", "Query Child",
                                 WS_CHILD | WS_VISIBLE, 0, 0, 16, 16, parent,
                                 NULL, wc.hInstance, NULL);
    if (!child) {
        puts("FAIL: create child window");
        return 1;
    }

    HDC dc = CreateCompatibleDC(NULL);
    HBITMAP bitmap = CreateCompatibleBitmap(dc, 64, 32);
    HBRUSH brush = CreateSolidBrush(RGB(0, 0, 255));
    if (!dc || !bitmap || !brush) {
        puts("FAIL: gdi objects");
        return 1;
    }
    SelectObject(dc, bitmap);
    SelectObject(dc, brush);

    // The first window: the queries land while both windows and the
    // selected objects live.
    puts("window_gdi_query: windows and objects live");
    Sleep(2000);

    DestroyWindow(child);

    // The second window: the child window is gone, the objects and their
    // selecting device context remain.
    puts("window_gdi_query: child window destroyed");
    Sleep(2000);

    DeleteDC(dc);
    DeleteObject(bitmap);
    DeleteObject(brush);
    DestroyWindow(parent);
    UnregisterClassA("QueryWindowClass", wc.hInstance);
    puts("window_gdi_query: done");
    return 0;
}
