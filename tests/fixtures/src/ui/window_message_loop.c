// Pin the window and message-loop set of issue #126: CreateWindowExA
// dispatches WM_CREATE and the WM_MOVE/WM_SIZE pair that follows it to the
// window procedure before returning, and the blocking message loop then
// pumps the queued messages so the first WM_PAINT reaches the procedure.
// The predefined system cursors answer non-NULL handles first, because the
// Win95 InitInstance handle checks sit in front of window creation.

#include <windows.h>
#include "rine_test.h"

static const char *g_seen[4];
static int g_seen_count;
static int g_create_returned;
static int g_move_during_create;
static int g_size_during_create;
static int g_create_struct_ok;
static int g_move_lparam_ok;
static int g_size_lparam_ok;
static int g_paint_seen;
static int g_quit_posted;
static int g_destroy_seen;
static int g_erase_seen;

static void note(const char *name) {
    if (g_seen_count < (int)(sizeof(g_seen) / sizeof(g_seen[0]))) {
        g_seen[g_seen_count++] = name;
    }
}

static void note_msg(const char *name, LPARAM lparam) {
    note(name);
    if (lparam != 0) {
        int lo = (int)(short)LOWORD(lparam);
        int hi = (int)(short)HIWORD(lparam);
        if (name[0] == 'm') {
            // WM_MOVE carries the position the window was created at.
            if (lo == 10 && hi == 20) g_move_lparam_ok = 1;
            if (!g_create_returned) g_move_during_create = 1;
        } else if (name[0] == 's') {
            // WM_SIZE carries the client size the window was created with.
            if (lo == 240 && hi == 150) g_size_lparam_ok = 1;
            if (!g_create_returned) g_size_during_create = 1;
        }
    }
}

LRESULT CALLBACK LoopWndProc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
    switch (msg) {
    case WM_CREATE: {
        LPCREATESTRUCT cs = (LPCREATESTRUCT)lParam;
        note("create");
        if (cs != NULL && cs->x == 10 && cs->y == 20 && cs->cx == 240 && cs->cy == 150) {
            g_create_struct_ok = 1;
        }
        return 0;
    }
    case WM_MOVE:
        note_msg("move", lParam);
        return 0;
    case WM_SIZE:
        note_msg("size", lParam);
        return 0;
    case WM_ERASEBKGND:
        g_erase_seen = 1;
        return 1;
    case WM_PAINT: {
        PAINTSTRUCT ps;
        note("paint");
        g_paint_seen = 1;
        BeginPaint(hwnd, &ps);
        EndPaint(hwnd, &ps);
        // The quit rides the queue exactly once, the way the guest posts
        // it: ShowWindow and UpdateWindow each queue their own erase and
        // paint pair, and the loop drains them ahead of the quit.
        if (!g_quit_posted) {
            PostQuitMessage(0);
            g_quit_posted = 1;
        }
        return 0;
    }
    case WM_DESTROY:
        note("destroy");
        g_destroy_seen = 1;
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProc(hwnd, msg, wParam, lParam);
}

int main(void) {
    WNDCLASSEXA wc = {0};
    wc.cbSize = sizeof(WNDCLASSEXA);
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = LoopWndProc;
    wc.hInstance = GetModuleHandle(NULL);
    wc.lpszClassName = "MessageLoopClass";

    if (!RegisterClassExA(&wc)) {
        puts("FAIL: RegisterClassExA");
        return 1;
    }

    // Predefined system cursors answer a handle under a NULL instance: the
    // guest's window-creation checks read these handles first.
    if (LoadCursorA(NULL, IDC_WAIT) == NULL ||
        LoadCursorA(NULL, IDC_ARROW) == NULL ||
        LoadCursorA(NULL, IDC_IBEAM) == NULL ||
        LoadCursorA(NULL, IDC_HAND) == NULL) {
        puts("FAIL: LoadCursorA predefined ids");
        return 1;
    }
    puts("PASS: LoadCursorA predefined ids");

    // Before anything is posted, the non-blocking peek answers the empty
    // queue; the window-creation pair reaches the procedure directly, so
    // it never queues a message behind the peek's back.
    MSG probe;
    if (PeekMessageA(&probe, NULL, 0, 0, PM_REMOVE)) {
        puts("FAIL: PeekMessageA answers an empty queue");
        return 1;
    }
    puts("PASS: PeekMessageA answers an empty queue");

    HWND hwnd = CreateWindowExA(
        0, "MessageLoopClass", "Message Loop Test", WS_OVERLAPPEDWINDOW,
        10, 20, 240, 150, NULL, NULL, GetModuleHandle(NULL), NULL);
    if (!hwnd) {
        puts("FAIL: CreateWindowExA");
        return 1;
    }
    g_create_returned = 1;

    // The creation pair reaches the window procedure before CreateWindowExA
    // returns, in the Win32 order.
    if (g_seen_count != 3 || g_seen[0][0] != 'c' || g_seen[1][0] != 'm' ||
        g_seen[2][0] != 's' || !g_create_struct_ok || !g_move_during_create ||
        !g_size_during_create || !g_move_lparam_ok || !g_size_lparam_ok) {
        puts("FAIL: CreateWindowExA dispatched WM_CREATE, WM_MOVE, WM_SIZE");
        return 1;
    }
    puts("PASS: CreateWindowExA dispatched WM_CREATE, WM_MOVE, WM_SIZE");

    // The first paint rides the queue: ShowWindow and UpdateWindow post the
    // messages, and the blocking GetMessageA routes them to the procedure.
    ShowWindow(hwnd, SW_SHOW);
    UpdateWindow(hwnd);

    // The posted messages wait in the queue for the blocking loop: a
    // non-removing peek sees one of them without taking it.
    if (!PeekMessageA(&probe, NULL, 0, 0, PM_NOREMOVE)) {
        puts("FAIL: PeekMessageA sees the posted queue");
        return 1;
    }
    puts("PASS: PeekMessageA sees the posted queue");

    MSG msg;
    while (GetMessageA(&msg, NULL, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageA(&msg);
    }

    if (msg.message != WM_QUIT || !g_paint_seen || !g_erase_seen) {
        puts("FAIL: message loop pumped the first paint");
        return 1;
    }
    puts("PASS: message loop pumped the first paint");

    if (!DestroyWindow(hwnd) || !g_destroy_seen) {
        puts("FAIL: DestroyWindow dispatched WM_DESTROY");
        return 1;
    }
    puts("PASS: DestroyWindow dispatched WM_DESTROY");

    puts("All window message loop tests passed");
    return 0;
}
