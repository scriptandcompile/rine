// Probe the first frame the Windows 95 notepad shows: the guest creates the
// main window with the shape notepad itself uses — an overlapped frame at
// CW_USEDEFAULT placement with the Win16 habit of a CW_USEDEFAULT width and
// a zero height — hangs an EDIT control off it, and answers both the caption
// and the edit control's text row back to the harness. The harness watches
// the X display while this runs to see the caption reach the screen.

#include <windows.h>
#include "rine_test.h"

LRESULT CALLBACK ProbeWndProc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
    return DefWindowProc(hwnd, msg, wParam, lParam);
}

int main(void) {
    WNDCLASSEXA wc = {0};
    wc.cbSize = sizeof(WNDCLASSEXA);
    wc.lpfnWndProc = ProbeWndProc;
    wc.hInstance = GetModuleHandle(NULL);
    wc.lpszClassName = "NotepadFrameProbeClass";

    if (!RegisterClassExA(&wc)) {
        puts("FAIL: RegisterClassExA");
        return 1;
    }

    /* The shape the Windows 95 notepad creates its main window with: an
     * overlapped frame (WS_OVERLAPPEDWINDOW) at CW_USEDEFAULT placement,
     * with a CW_USEDEFAULT width but a literal zero height. */
    HWND hwnd = CreateWindowExA(
        0,
        "NotepadFrameProbeClass",
        "Notepad Frame Probe Window",
        0xCF0000, /* WS_OVERLAPPEDWINDOW */
        CW_USEDEFAULT, CW_USEDEFAULT,
        CW_USEDEFAULT, 0,
        NULL, NULL, wc.hInstance, NULL);
    if (!hwnd) {
        puts("FAIL: CreateWindowExA frame");
        return 1;
    }

    /* The notepad's one child: the edit control filling the frame's client
     * area that takes the typed text the notepad shows. */
    HWND edit = CreateWindowExA(
        0, "EDIT", "",
        WS_CHILD | WS_VISIBLE | WS_BORDER,
        0, 0, 200, 60, hwnd, NULL, wc.hInstance, NULL);
    if (!edit) {
        puts("FAIL: CreateWindowExA edit");
        return 1;
    }

    /* The notepad opens its window first and answers its frame after:
     * show the frame, pump a first beat so the first paint lands, then
     * set the edit row and the caption. */
    ShowWindow(hwnd, SW_SHOW);

    MSG msg;
    for (int i = 0; i < 10; i++) {
        while (PeekMessageA(&msg, NULL, 0, 0, PM_REMOVE)) {
            DispatchMessageA(&msg);
        }
        Sleep(50);
    }

    /* The edit control's text row: the guest sets it through the default
     * window procedure and reads it back through the control. */
    const char *row = "the stored row";
    SendMessageA(edit, WM_SETTEXT, 0, (LPARAM)row);
    LRESULT length = SendMessageA(edit, WM_GETTEXTLENGTH, 0, 0);
    if (length != (LRESULT)strlen(row)) {
        printf("FAIL: WM_GETTEXTLENGTH answered %ld, expected %u\n",
               (long)length, (unsigned)strlen(row));
        return 1;
    }
    puts("PASS: WM_SETTEXT stored the edit row");

    char readback[64] = {0};
    LRESULT copied = SendMessageA(edit, WM_GETTEXT, (WPARAM)sizeof(readback), (LPARAM)readback);
    if (copied != (LRESULT)strlen(row) || strcmp(readback, row) != 0) {
        printf("FAIL: WM_GETTEXT read back \"%s\" (%ld)\n", readback, (long)copied);
        return 1;
    }
    puts("PASS: WM_GETTEXT read the edit row back");

    /* The caption answers what the guest set: SetWindowTextA rewrites the
     * window text the title bar shows, and the caption probe reads it back
     * in-process while the harness watches the display for it. */
    if (!SetWindowTextA(hwnd, "Notepad Caption Answer")) {
        puts("FAIL: SetWindowTextA");
        return 1;
    }
    char caption[64] = {0};
    GetWindowTextA(hwnd, caption, sizeof(caption));
    if (strcmp(caption, "Notepad Caption Answer") != 0) {
        printf("FAIL: GetWindowTextA answered \"%s\"\n", caption);
        return 1;
    }
    puts("PASS: SetWindowTextA rewrote the caption");

    /* Pump the rest of the beat so the harness watches the caption on
     * the display and the invalidated edit control paints its row. */
    for (int i = 0; i < 30; i++) {
        while (PeekMessageA(&msg, NULL, 0, 0, PM_REMOVE)) {
            DispatchMessageA(&msg);
        }
        Sleep(50);
    }

    DestroyWindow(hwnd);
    UnregisterClassA("NotepadFrameProbeClass", wc.hInstance);
    puts("All notepad frame tests passed");
    return 0;
}
