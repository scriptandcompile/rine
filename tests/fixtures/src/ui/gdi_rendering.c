// Test GDI rendering pathways.
// Exercises TextOutA/W and BitBlt through the off-screen buffer sequence: ink
// a memory DC's bitmap, blit it onto window-DC surfaces (a top-level's and a
// child's own), and see the stock raster ops behave per Windows.

#include <windows.h>
#include "rine_test.h"

int main(void) {
    HDC src = CreateCompatibleDC(NULL);
    HDC dst = CreateCompatibleDC(NULL);
    if (!src || !dst) {
        puts("FAIL: CreateCompatibleDC");
        return 1;
    }
    puts("PASS: CreateCompatibleDC");

    HBITMAP src_bmp = CreateCompatibleBitmap(src, 64, 64);
    HBITMAP dst_bmp = CreateCompatibleBitmap(dst, 64, 64);
    if (!src_bmp || !dst_bmp) {
        puts("FAIL: CreateCompatibleBitmap");
        return 1;
    }
    puts("PASS: CreateCompatibleBitmap");

    if (!SelectObject(src, src_bmp) || !SelectObject(dst, dst_bmp)) {
        puts("FAIL: SelectObject(bitmap)");
        return 1;
    }
    puts("PASS: SelectObject(bitmap)");

    // WHITENESS on a memory DC fills its selected bitmap — the destination
    // side of BitBlt resolves through the memory DC just like the source.
    if (!BitBlt(src, 0, 0, 64, 64, src, 0, 0, WHITENESS)) {
        puts("FAIL: BitBlt(WHITENESS)");
        return 1;
    }
    puts("PASS: BitBlt(WHITENESS)");

    const char *text_a = "Hello";
    if (!TextOutA(src, 2, 2, text_a, 5)) {
        puts("FAIL: TextOutA");
        return 1;
    }
    puts("PASS: TextOutA");

    static const WCHAR text_w[] = L"Hi";
    if (!TextOutW(src, 4, 18, text_w, 2)) {
        puts("FAIL: TextOutW");
        return 1;
    }
    puts("PASS: TextOutW");

    if (!BitBlt(dst, 0, 0, 64, 64, src, 0, 0, SRCCOPY)) {
        puts("FAIL: BitBlt(SRCCOPY)");
        return 1;
    }
    puts("PASS: BitBlt(SRCCOPY)");

    // A blit onto a window DC lands on the window's own surface (issue #4).
    WNDCLASSEXA wc = {0};
    wc.cbSize = sizeof(WNDCLASSEXA);
    wc.lpfnWndProc = DefWindowProcA;
    wc.hInstance = GetModuleHandle(NULL);
    wc.lpszClassName = "GdiRenderingClass";
    if (!RegisterClassExA(&wc)) {
        puts("FAIL: RegisterClassExA");
        return 1;
    }

    HWND top = CreateWindowExA(
        0, "GdiRenderingClass", "GDI Rendering Test", WS_OVERLAPPEDWINDOW,
        100, 100, 320, 240, NULL, NULL, wc.hInstance, NULL);
    if (!top) {
        puts("FAIL: CreateWindowExA");
        return 1;
    }
    HWND child = CreateWindowExA(
        0, "GdiRenderingClass", "Child", WS_CHILD | WS_VISIBLE,
        10, 10, 32, 32, top, NULL, wc.hInstance, NULL);
    if (!child) {
        puts("FAIL: CreateWindowExA(child)");
        return 1;
    }
    puts("PASS: CreateWindowExA");

    HDC top_dc = GetDC(top);
    HDC child_dc = GetDC(child);
    if (!top_dc || !child_dc) {
        puts("FAIL: GetDC");
        return 1;
    }
    puts("PASS: GetDC");

    if (!BitBlt(top_dc, 0, 0, 64, 64, src, 0, 0, SRCCOPY)) {
        puts("FAIL: BitBlt(SRCCOPY) onto the window DC");
        return 1;
    }
    puts("PASS: BitBlt(SRCCOPY onto window DC)");

    // The child window has its own surface, and the blit lands on it.
    if (!BitBlt(child_dc, 0, 0, 64, 64, src, 0, 0, SRCCOPY)) {
        puts("FAIL: BitBlt(SRCCOPY) onto the child window DC");
        return 1;
    }
    puts("PASS: BitBlt(SRCCOPY onto child window DC)");

    // BLACKNESS now behaves per Windows: it fills the destination rectangle.
    BOOL blackness = BitBlt(child_dc, 0, 0, 32, 32, src, 0, 0, BLACKNESS);
    put_kv_int("BitBlt(BLACKNESS) return", blackness);
    if (!blackness) {
        puts("FAIL: BitBlt(BLACKNESS)");
        return 1;
    }
    puts("PASS: BitBlt(BLACKNESS)");

    // Like Windows, an unknown raster-operation code fails the call.
    if (BitBlt(child_dc, 0, 0, 32, 32, src, 0, 0, 0x00C000C0) != 0) {
        puts("FAIL: BitBlt(unknown rop) should fail");
        return 1;
    }
    puts("PASS: BitBlt(unknown rop) fails");

    if (ReleaseDC(top, top_dc) != 1 || ReleaseDC(child, child_dc) != 1) {
        puts("FAIL: ReleaseDC");
        return 1;
    }
    puts("PASS: ReleaseDC");

    if (!DeleteDC(src) || !DeleteDC(dst)) {
        puts("FAIL: DeleteDC");
        return 1;
    }
    puts("PASS: DeleteDC");

    DestroyWindow(child);
    DestroyWindow(top);

    puts("All GDI rendering tests passed");
    return 0;
}
