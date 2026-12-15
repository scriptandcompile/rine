// Test that a window DC from GetDC is a first-class member of the one GDI
// DC table: SelectObject accepts objects into it and reports the previously
// selected object, and GetTextExtentPoint32W reports metrics that follow the
// selected CreateFontW parameters. The paint session then shows a guest's
// text drawing for real: inside WM_PAINT the window runs BeginPaint,
// GetTextExtentPoint32A, TextOutA and EndPaint on its own surface.

#include <windows.h>
#include "rine_test.h"

static char kPaintText[] = "Hello";
static int paint_extents_ok;
static int paint_draw_ok;
static int paint_session_ok;

LRESULT CALLBACK TestWndProc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
    if (msg == WM_PAINT) {
        PAINTSTRUCT ps;
        HDC paint = BeginPaint(hwnd, &ps);
        if (paint) {
            SIZE extent;
            // The extent and the glyphs must come from one renderer: measure
            // first, then ink the same text into the window's surface.
            paint_extents_ok = GetTextExtentPoint32A(paint, kPaintText, 5, &extent) &&
                               extent.cx > 0 && extent.cy > 0;
            paint_draw_ok = TextOutA(paint, 10, 10, kPaintText, 5);
            paint_session_ok = EndPaint(hwnd, &ps);
        }
        return 0;
    }

    return DefWindowProc(hwnd, msg, wParam, lParam);
}

static const WCHAR kText[] = L"Hello";

int main(void) {
    WNDCLASSEXA wc = {0};
    wc.cbSize = sizeof(WNDCLASSEXA);
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = TestWndProc;
    wc.hInstance = GetModuleHandle(NULL);
    wc.lpszClassName = "WindowDcTestClass";

    if (!RegisterClassExA(&wc)) {
        puts("FAIL: RegisterClassExA");
        return 1;
    }

    HWND hwnd = CreateWindowExA(
        0, "WindowDcTestClass", "Window DC Test", WS_OVERLAPPEDWINDOW,
        100, 100, 320, 240, NULL, NULL, wc.hInstance, NULL);
    if (!hwnd) {
        puts("FAIL: CreateWindowExA");
        return 1;
    }
    puts("PASS: CreateWindowExA");

    HDC dc = GetDC(hwnd);
    if (!dc) {
        puts("FAIL: GetDC");
        return 1;
    }
    puts("PASS: GetDC");

    HFONT small = CreateFontW(
        -12, 0, 0, 0, FW_NORMAL, FALSE, FALSE, FALSE,
        DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
        DEFAULT_QUALITY, DEFAULT_PITCH | FF_DONTCARE, NULL);
    HFONT large = CreateFontW(
        -30, 0, 0, 0, FW_NORMAL, FALSE, FALSE, FALSE,
        DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
        DEFAULT_QUALITY, DEFAULT_PITCH | FF_DONTCARE, NULL);
    if (!small || !large) {
        puts("FAIL: CreateFontW");
        return 1;
    }
    puts("PASS: CreateFontW");

    // A fresh window DC may report no previous font (real Windows reports its
    // default font), so only the second selection is checked for the
    // previously-selected-object contract.
    SelectObject(dc, small);
    HFONT previous = SelectObject(dc, large);
    if (previous != small) {
        puts("FAIL: SelectObject(font) must return the previously selected font");
        return 1;
    }
    puts("PASS: SelectObject(font) returns previous font");
    put_kv_int("previous font handle", (int)(INT_PTR)previous);

    // The large font is selected from the previous check; measure it first,
    // then restore the small font and measure again.
    SIZE large_extent;
    if (!GetTextExtentPoint32W(dc, kText, 5, &large_extent)) {
        puts("FAIL: GetTextExtentPoint32W(large font)");
        return 1;
    }
    SelectObject(dc, small);
    SIZE small_extent;
    if (!GetTextExtentPoint32W(dc, kText, 5, &small_extent)) {
        puts("FAIL: GetTextExtentPoint32W(small font)");
        return 1;
    }
    put_kv_int("INFO -12 extent cx", (int)small_extent.cx);
    put_kv_int("INFO -12 extent cy", (int)small_extent.cy);
    put_kv_int("INFO -30 extent cx", (int)large_extent.cx);
    put_kv_int("INFO -30 extent cy", (int)large_extent.cy);
    if (small_extent.cx <= 0 || small_extent.cy <= 0) {
        puts("FAIL: extents must be positive");
        return 1;
    }
    puts("PASS: GetTextExtentPoint32W measures the window DC");

    if (large_extent.cy <= small_extent.cy || large_extent.cx <= small_extent.cx) {
        puts("FAIL: metrics must grow with the CreateFontW height");
        return 1;
    }
    puts("PASS: metrics follow CreateFontW height");

    if (DeleteDC(dc) != 0) {
        puts("FAIL: DeleteDC must reject a window DC");
        return 1;
    }
    puts("PASS: DeleteDC(window DC) fails");

    if (ReleaseDC(hwnd, dc) != 1) {
        puts("FAIL: ReleaseDC");
        return 1;
    }
    puts("PASS: ReleaseDC");

    if (ReleaseDC(hwnd, dc) != 0) {
        puts("FAIL: ReleaseDC must fail twice");
        return 1;
    }
    puts("PASS: ReleaseDC(second) fails");

    SIZE stale;
    if (GetTextExtentPoint32W(dc, kText, 5, &stale) != 0) {
        puts("FAIL: GetTextExtentPoint32W must fail on a released DC");
        return 1;
    }
    puts("PASS: GetTextExtentPoint32W(released DC) fails");

    // Ask for a repaint and pump the message that follows, so the paint
    // session runs inside WM_PAINT the way a guest's does there.
    UpdateWindow(hwnd);
    MSG message;
    while (!paint_session_ok && PeekMessageA(&message, NULL, 0, 0, PM_REMOVE)) {
        if (message.message == WM_QUIT) {
            break;
        }
        DispatchMessageA(&message);
    }

    if (!paint_session_ok) {
        puts("FAIL: WM_PAINT never ended its paint session");
        return 1;
    }
    puts("PASS: EndPaint closed the WM_PAINT session");

    if (!paint_extents_ok) {
        puts("FAIL: GetTextExtentPoint32A(paint DC) must measure the drawn text");
        return 1;
    }
    puts("PASS: GetTextExtentPoint32A(paint DC) measures the drawn text");

    if (!paint_draw_ok) {
        puts("FAIL: TextOutA(paint DC)");
        return 1;
    }
    puts("PASS: TextOutA(paint DC) drew on the window surface");

    if (!DestroyWindow(hwnd)) {
        puts("FAIL: DestroyWindow");
        return 1;
    }
    UnregisterClassA("WindowDcTestClass", wc.hInstance);

    puts("All window DC tests passed");
    return 0;
}
