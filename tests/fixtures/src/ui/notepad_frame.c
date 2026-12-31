// Probe the first frame the Windows 95 notepad shows: the guest creates the
// main window with the shape notepad itself uses — an overlapped frame at
// CW_USEDEFAULT placement with the Win16 habit of a CW_USEDEFAULT width and
// a zero height — hangs an EDIT control off it, and answers both the caption
// and the edit control's text row back to the harness. The harness watches
// the X display while this runs to see the caption reach the screen.
//
// The caption is built on the caption chain the real NOTEPAD.exe runs (issue
// #131): LoadStringA loads the caption parts into one LocalAlloc block, a
// shrinking LocalReAlloc trims the block after the parts are loaded, and the
// concat helpers build the caption back out of the trimmed block — exactly
// the order that stalled the real guest when LocalReAlloc answered without
// carrying the loaded strings. The chain's lines are the names the probe
// gives the first stage that fails on the caption path, in a log line or a
// test failure.

#include <windows.h>
#include "rine_test.h"

// The string flags the notepad passes its string block with: LMEM_MOVEABLE |
// LMEM_ZEROINIT (0x42). rine's LocalAlloc simplification hands the handle
// back as the block itself, so the fixture treats it that way.
#define NOTEPAD_STRING_FLAGS 0x42
// The block the notepad loads its caption parts into, and the size it trims
// the block down to before building the caption from the parts.
#define NOTEPAD_BLOCK_SIZE 4096
#define NOTEPAD_TRIMMED_SIZE 2471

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

    /* The caption rides the chain the real NOTEPAD.exe runs: the caption
     * parts load out of the fixture's own string table into one LocalAlloc
     * block, the block is trimmed by a shrinking LocalReAlloc, and the parts
     * are concatenated back out of the trimmed block. A trimming realloc
     * that drops the block's bytes leaves every part empty — the first stall
     * the first-frame probe names. */
    char *block = (char *)LocalAlloc(NOTEPAD_STRING_FLAGS, NOTEPAD_BLOCK_SIZE);
    if (!block) {
        puts("FAIL: LocalAlloc string block");
        return 1;
    }

    char *part1 = block + 74;
    char *part2 = part1 + 40;
    if (LoadStringA(wc.hInstance, 11, part1, 40) != 15 ||
        strcmp(part1, "Notepad Caption") != 0) {
        puts("FAIL: LoadStringA first caption part");
        return 1;
    }
    if (LoadStringA(wc.hInstance, 12, part2, 40) != 7 || strcmp(part2, " Answer") != 0) {
        puts("FAIL: LoadStringA second caption part");
        return 1;
    }
    puts("PASS: the caption parts loaded into the LocalAlloc block");

    char *trimmed =
        (char *)LocalReAlloc((HLOCAL)block, NOTEPAD_TRIMMED_SIZE, NOTEPAD_STRING_FLAGS);
    if (!trimmed) {
        puts("FAIL: LocalReAlloc trimmed the string block");
        return 1;
    }
    if (strcmp(trimmed + 74, "Notepad Caption") != 0 ||
        strcmp(trimmed + 74 + 40, " Answer") != 0) {
        puts("FAIL: the trimmed block lost the loaded caption parts, "
             "a shrinking LocalReAlloc must carry them");
        return 1;
    }
    puts("PASS: the shrinking LocalReAlloc carried the loaded strings");

    char title[128] = {0};
    lstrcpyA(title, trimmed + 74);
    lstrcatA(title, trimmed + 74 + 40);
    if (strcmp(title, "Notepad Caption Answer") != 0) {
        printf("FAIL: the caption chain built \"%s\"\n", title);
        return 1;
    }
    puts("PASS: the parts concatenated into a caption");
    LocalFree((HLOCAL)trimmed);

    /* The notepad answers its frame after opening it: the caption answers
     * what the chain built, then the frame shows, pumps a first beat so the
     * first paint lands, and the edit row follows. The caption is set before
     * ShowWindow because the real notepad does it there: the window host
     * carries a caption set before the frame maps into the title the display
     * shows. */
    if (!SetWindowTextA(hwnd, title)) {
        puts("FAIL: SetWindowTextA");
        return 1;
    }
    char caption[128] = {0};
    GetWindowTextA(hwnd, caption, sizeof(caption));
    if (strcmp(caption, "Notepad Caption Answer") != 0) {
        printf("FAIL: GetWindowTextA answered \"%s\"\n", caption);
        return 1;
    }
    puts("PASS: SetWindowTextA rewrote the caption");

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
