// Device-context lifecycle: destroying a window releases its device
// contexts and its surface, so a guest can cycle create -> draw -> destroy
// -> recreate forever without handles or surfaces lingering in the table.
// Calls made against released or foreign handles return the documented
// Win32 failures with the last error set; they never panic.
//
// The fixture prints the contract line for every return value it observes;
// the exit code is the test verdict.

#include <windows.h>
#include "rine_test.h"

static const char kText[] = "Hello";

LRESULT CALLBACK TestWndProc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
    return DefWindowProc(hwnd, msg, wParam, lParam);
}

int main(void) {
    WNDCLASSEXA wc = {0};
    wc.cbSize = sizeof(WNDCLASSEXA);
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = TestWndProc;
    wc.hInstance = GetModuleHandle(NULL);
    wc.lpszClassName = "DcLifecycleTestClass";

    if (!RegisterClassExA(&wc)) {
        puts("FAIL: RegisterClassExA");
        return 1;
    }

    // A handle this runtime never owned, used as the foreign side of every
    // released check below. No matter how the window manager reuses handle
    // numbers, this one stays foreign.
    HWND foreign = (HWND)(void *)(char *)0x12345;

    // ── Cycle one: create, draw, destroy. ────────────────────────────────
    HWND first = CreateWindowExA(
        0, "DcLifecycleTestClass", "Dc Lifecycle Test", WS_OVERLAPPEDWINDOW,
        100, 100, 320, 240, NULL, NULL, wc.hInstance, NULL);
    if (!first) {
        puts("FAIL: CreateWindowExA(first)");
        return 1;
    }

    HDC dc = GetDC(first);
    if (!dc) {
        puts("FAIL: GetDC(first)");
        return 1;
    }

    HFONT font = CreateFontW(
        -12, 0, 0, 0, FW_NORMAL, FALSE, FALSE, FALSE,
        DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
        DEFAULT_QUALITY, DEFAULT_PITCH | FF_DONTCARE, NULL);
    if (!font) {
        puts("FAIL: CreateFontW");
        return 1;
    }
    SelectObject(dc, font);

    SIZE extent;
    if (!GetTextExtentPoint32A(dc, kText, 5, &extent) ||
        extent.cx <= 0 || extent.cy <= 0) {
        puts("FAIL: GetTextExtentPoint32A(first)");
        return 1;
    }
    if (!TextOutA(dc, 10, 10, kText, 5)) {
        puts("FAIL: TextOutA(first cycle)");
        return 1;
    }
    TEXTMETRICA metrics;
    if (!GetTextMetricsA(dc, &metrics) ||
        metrics.tmHeight <= 0 || metrics.tmAscent <= 0 || metrics.tmAveCharWidth <= 0 ||
        metrics.tmMaxCharWidth < metrics.tmAveCharWidth) {
        puts("FAIL: GetTextMetricsA(selected font)");
        return 1;
    }

    HDC buffer = CreateCompatibleDC(dc);
    HBITMAP bitmap = CreateCompatibleBitmap(dc, 16, 16);
    if (!buffer || !bitmap) {
        puts("FAIL: CreateCompatibleDC/CreateCompatibleBitmap(first cycle)");
        return 1;
    }
    SelectObject(buffer, bitmap);
    if (!BitBlt(buffer, 0, 0, 16, 16, dc, 0, 0, SRCCOPY)) {
        puts("FAIL: memory-DC round trip(first cycle)");
        return 1;
    }

    // A memory DC that never selects a font still gets a full block: the
    // default UI face, never an uninitialized box.
    TEXTMETRICA ui_metrics;
    if (!GetTextMetricsA(buffer, &ui_metrics) ||
        ui_metrics.tmHeight <= 0 || ui_metrics.tmAscent <= 0 || ui_metrics.tmAveCharWidth <= 0 ||
        ui_metrics.tmMaxCharWidth < ui_metrics.tmAveCharWidth) {
        puts("FAIL: GetTextMetricsA(no font selected)");
        return 1;
    }

    // The flag half of the block echoes the record the guest passed to
    // CreateFontW and selected into the DC: a bold, italic, underlined,
    // struck-out, fixed-pitch selection reads back through the metrics,
    // never as the resolved face's guesses. GetTextCharset answers the
    // same record's charset.
    HFONT record = CreateFontW(
        -14, 0, 0, 0, FW_BOLD, TRUE, TRUE, TRUE,
        DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
        DEFAULT_QUALITY, FF_MODERN | FIXED_PITCH, NULL);
    if (!record) {
        puts("FAIL: CreateFontW(record font)");
        return 1;
    }
    SelectObject(dc, record);
    TEXTMETRICA record_metrics;
    if (!GetTextMetricsA(dc, &record_metrics) ||
        record_metrics.tmWeight != FW_BOLD ||
        record_metrics.tmItalic != TRUE ||
        record_metrics.tmUnderlined != TRUE ||
        record_metrics.tmStruckOut != TRUE ||
        record_metrics.tmPitchAndFamily != (FF_MODERN | FIXED_PITCH) ||
        record_metrics.tmCharSet != DEFAULT_CHARSET) {
        puts("FAIL: GetTextMetricsA(guest's own font record)");
        return 1;
    }
    if (GetTextCharset(dc) != DEFAULT_CHARSET) {
        puts("FAIL: GetTextCharset(guest's own font record)");
        return 1;
    }
    puts("PASS: GetTextMetricsA echoes the guest's own CreateFontW record");

    // A paint session left open when the window dies: the destroy must
    // release the session's DC and surface, not leave the guest's handles
    // bound to them.
    PAINTSTRUCT ps;
    HDC paint = BeginPaint(first, &ps);
    if (!paint) {
        puts("FAIL: BeginPaint(first)");
        return 1;
    }
    if (!TextOutA(paint, 10, 10, kText, 5)) {
        puts("FAIL: TextOutA(paint DC, first cycle)");
        return 1;
    }
    puts("PASS: cycle one drew through window, memory, and paint DCs");
    puts("PASS: GetTextMetricsA answers the selected font and the default UI face");

    if (!DestroyWindow(first)) {
        puts("FAIL: DestroyWindow(first)");
        return 1;
    }

    // ── Cycle two: recreate the same way, same class. Every record the
    // first window owned is gone: the released handles fail, with the
    // documented last error, and can never bind to a later window.
    HWND second = CreateWindowExA(
        0, "DcLifecycleTestClass", "Dc Lifecycle Test", WS_OVERLAPPEDWINDOW,
        100, 100, 320, 240, NULL, NULL, wc.hInstance, NULL);
    if (!second) {
        puts("FAIL: CreateWindowExA(second)");
        return 1;
    }

    SetLastError(0);
    if (GetDC(foreign) != NULL || GetLastError() != ERROR_INVALID_HANDLE) {
        puts("FAIL: GetDC(foreign HWND) must fail with ERROR_INVALID_HANDLE");
        return 1;
    }
    if (ReleaseDC(second, dc) != 0 || GetLastError() != ERROR_INVALID_HANDLE) {
        puts("FAIL: ReleaseDC(released DC) must fail with ERROR_INVALID_HANDLE");
        return 1;
    }
    if (TextOutA(dc, 10, 10, kText, 5) != 0 ||
        GetLastError() != ERROR_INVALID_HANDLE) {
        puts("FAIL: TextOutA after ReleaseDC must fail with ERROR_INVALID_HANDLE");
        return 1;
    }
    if (SelectObject(dc, font) != 0 || GetLastError() != ERROR_INVALID_HANDLE) {
        puts("FAIL: SelectObject(released DC) must fail with ERROR_INVALID_HANDLE");
        return 1;
    }
    if (GetTextExtentPoint32A(dc, kText, 5, &extent) != 0 ||
        GetLastError() != ERROR_INVALID_HANDLE) {
        puts("FAIL: GetTextExtentPoint32A(released DC) must fail with ERROR_INVALID_HANDLE");
        return 1;
    }
    TEXTMETRICA stale_metrics;
    if (GetTextMetricsA(dc, &stale_metrics) != 0 ||
        GetLastError() != ERROR_INVALID_HANDLE) {
        puts("FAIL: GetTextMetricsA(released DC) must fail with ERROR_INVALID_HANDLE");
        return 1;
    }
    // EndPaint with the destroyed window's paint struct: its session is gone
    // with the window, so it reports no session at all.
    if (EndPaint(second, &ps) != 0 || GetLastError() != ERROR_INVALID_HANDLE) {
        puts("FAIL: EndPaint(no paint session) must fail with ERROR_INVALID_HANDLE");
        return 1;
    }
    // DeleteDC rejects further use of the memory DC.
    if (!DeleteDC(buffer)) {
        puts("FAIL: DeleteDC(memory DC)");
        return 1;
    }
    if (BitBlt(buffer, 0, 0, 16, 16, buffer, 0, 0, SRCCOPY) != 0 ||
        GetLastError() != ERROR_INVALID_HANDLE) {
        puts("FAIL: BitBlt(deleted memory DC) must fail with ERROR_INVALID_HANDLE");
        return 1;
    }
    if (TextOutA(buffer, 0, 0, kText, 5) != 0 ||
        GetLastError() != ERROR_INVALID_HANDLE) {
        puts("FAIL: TextOutA(deleted memory DC) must fail with ERROR_INVALID_HANDLE");
        return 1;
    }
    puts("PASS: released and foreign handles report documented failures");

    // Cycle two draws exactly like cycle one did, through fresh records for
    // the second window.
    HDC dc2 = GetDC(second);
    if (!dc2) {
        puts("FAIL: GetDC(second)");
        return 1;
    }
    SelectObject(dc2, font);
    SIZE extent2;
    if (!GetTextExtentPoint32A(dc2, kText, 5, &extent2) ||
        extent2.cx <= 0 || extent2.cy <= 0) {
        puts("FAIL: GetTextExtentPoint32A(second)");
        return 1;
    }
    if (!TextOutA(dc2, 10, 10, kText, 5)) {
        puts("FAIL: TextOutA(second cycle)");
        return 1;
    }
    // The block pointer's own failure: a null block answers FALSE with
    // ERROR_INVALID_PARAMETER, like the extent entries'.
    SetLastError(0);
    if (GetTextMetricsA(dc2, NULL) != 0 ||
        GetLastError() != ERROR_INVALID_PARAMETER) {
        puts("FAIL: GetTextMetricsA(null block) must fail with ERROR_INVALID_PARAMETER");
        return 1;
    }
    HDC buffer2 = CreateCompatibleDC(dc2);
    HBITMAP bitmap2 = CreateCompatibleBitmap(dc2, 16, 16);
    if (!buffer2 || !bitmap2) {
        puts("FAIL: CreateCompatibleDC/CreateCompatibleBitmap(second cycle)");
        return 1;
    }
    SelectObject(buffer2, bitmap2);
    if (!BitBlt(buffer2, 0, 0, 16, 16, dc2, 0, 0, SRCCOPY)) {
        puts("FAIL: memory-DC round trip(second cycle)");
        return 1;
    }
    if (!DeleteDC(buffer2)) {
        puts("FAIL: DeleteDC(second memory DC)");
        return 1;
    }
    PAINTSTRUCT ps2;
    HDC paint2 = BeginPaint(second, &ps2);
    if (!paint2 || !TextOutA(paint2, 10, 10, kText, 5)) {
        puts("FAIL: paint session(second cycle)");
        return 1;
    }
    if (!EndPaint(second, &ps2)) {
        puts("FAIL: EndPaint(second)");
        return 1;
    }
    if (ReleaseDC(second, dc2) != 1) {
        puts("FAIL: ReleaseDC(second)");
        return 1;
    }
    // Drawing on the just-released live DC fails the documented way:
    // ReleaseDC gave the handle back, so the handle is what fails now.
    SetLastError(0);
    if (TextOutA(dc2, 10, 10, kText, 5) != 0 ||
        GetLastError() != ERROR_INVALID_HANDLE) {
        puts("FAIL: TextOutA(released DC) must fail with ERROR_INVALID_HANDLE");
        return 1;
    }
    if (SelectObject(dc2, font) != 0 ||
        GetLastError() != ERROR_INVALID_HANDLE) {
        puts("FAIL: SelectObject(released DC) must fail with ERROR_INVALID_HANDLE");
        return 1;
    }
    puts("PASS: drawing after ReleaseDC fails with ERROR_INVALID_HANDLE");
    if (!DestroyWindow(second)) {
        puts("FAIL: DestroyWindow(second)");
        return 1;
    }
    puts("PASS: cycle two drew and destroyed exactly like cycle one");

    UnregisterClassA("DcLifecycleTestClass", wc.hInstance);
    puts("All device-context lifecycle tests passed");
    return 0;
}
