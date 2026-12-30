// The text-row answers of the differential lane (issue #120, roadmap R14):
// this case measures and inks text through the shared text seam and prints
// what both engines should agree on. Exact extents stay out of the capture:
// each engine measures with the host faces its own font matching picks, so
// the case prints the facts about the answers, the way the stock-object and
// blit cases print handle presence and BOOLs instead of values.
//
// The facts: the extent family answers — 32A, 32W, plain A, and plain W
// measure the same string the same way; the extent a bigger font
// measures really grows; a repeated call names the same extent; the
// stock `DEFAULT_GUI_FONT` font measures; and `TextOutA` inks its row
// into a bitmap selected into a memory DC. The SelectObject answers
// that name the previous pen, brush, or 1x1 bitmap are already the blit
// case's to pin, so this case leaves the previous-font answer out of the
// capture: a fresh memory DC's default font is NULL on one engine's
// books and not the other's, and it is not this track's answer. The
// extent entries cross on their maturity tags — the rows this track
// retagged read `implemented` in the run's boot-level report.
#include <windows.h>

#include "rine_test.h"

int main(void)
{
    HDC mem;
    HFONT small_font;
    HFONT large_font;
    HFONT stock_gui;
    HBITMAP bitmap;
    SIZE small_extent;
    SIZE large_extent;
    SIZE wide_extent;
    SIZE again_extent;

    puts("text extents start");

    mem = CreateCompatibleDC(NULL);
    puts(mem ? "memory_dc yes" : "memory_dc no");

    small_font = CreateFontA(-12, 0, 0, 0, FW_NORMAL, FALSE, FALSE, FALSE,
                             DEFAULT_CHARSET, OUT_DEFAULT_PRECIS,
                             CLIP_DEFAULT_PRECIS, DEFAULT_QUALITY,
                             DEFAULT_PITCH | FF_DONTCARE, "");
    puts(small_font ? "create_small_font yes" : "create_small_font no");
    SelectObject(mem, small_font);

    puts(GetTextExtentPoint32A(mem, "Hello", 5, &small_extent)
             ? "extent32A yes" : "extent32A no");
    puts(GetTextExtentPoint32W(mem, L"Hello", 5, &wide_extent)
             ? "extent32W yes" : "extent32W no");
    puts(GetTextExtentPointA(mem, "Hello", 5, &again_extent)
             ? "extentA yes" : "extentA no");
    puts(GetTextExtentPointW(mem, L"Hello", 5, &again_extent)
             && again_extent.cx == small_extent.cx
             && again_extent.cy == small_extent.cy
             ? "extentW yes" : "extentW no");
    puts(small_extent.cx == wide_extent.cx && small_extent.cy == wide_extent.cy
             ? "A_W_agree yes" : "A_W_agree no");
    puts(small_extent.cx > 0 && small_extent.cy > 0
             ? "extent_positive yes" : "extent_positive no");
    puts(GetTextExtentPoint32A(mem, "Hello", 5, &again_extent)
             && again_extent.cx == small_extent.cx
             && again_extent.cy == small_extent.cy
             ? "extent_stable yes" : "extent_stable no");

    large_font = CreateFontA(-36, 0, 0, 0, FW_NORMAL, FALSE, FALSE, FALSE,
                             DEFAULT_CHARSET, OUT_DEFAULT_PRECIS,
                             CLIP_DEFAULT_PRECIS, DEFAULT_QUALITY,
                             DEFAULT_PITCH | FF_DONTCARE, "");
    SelectObject(mem, large_font);
    puts(GetTextExtentPoint32A(mem, "Hello", 5, &large_extent)
             ? "extent_large yes" : "extent_large no");
    puts(large_extent.cx > small_extent.cx ? "grew_wider yes" : "grew_wider no");
    puts(large_extent.cy >= small_extent.cy ? "grew_taller yes" : "grew_taller no");

    stock_gui = (HFONT)GetStockObject(DEFAULT_GUI_FONT);
    SelectObject(mem, stock_gui);
    puts(GetTextExtentPoint32A(mem, "Hello", 5, &small_extent)
             && small_extent.cx > 0 && small_extent.cy > 0
             ? "stock_gui_extent yes" : "stock_gui_extent no");

    bitmap = CreateCompatibleBitmap(mem, 16, 16);
    puts(bitmap ? "create_bitmap yes" : "create_bitmap no");
    SelectObject(mem, bitmap);
    puts(TextOutA(mem, 0, 8, "Hi", 2) ? "textout yes" : "textout no");

    puts("text extents end");
    return 0;
}
