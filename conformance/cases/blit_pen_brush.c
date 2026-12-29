// The blit/pen/brush crossing of the differential lane (issue #119, roadmap
// R14): this case drives the raster path — `BitBlt` with its raster ops,
// `CreatePen` with its styles and widths, `CreateSolidBrush` and
// `SelectObject` — and prints what both engines say about the calls, not the
// pixels the calls landed on.
//
// The fixture lands ahead of the code it crosses. A case that fails on rine
// today is the lane's coverage pick, not a bug report: the case must compile
// and run on both arches before the implementation lands.
//
// No pixel reaches the capture. The exports this case may call — the gdi32
// set both engines answer — carry no way to read the surface back
// (`GetObject`/`GetDIBits` are not this lane's to answer), so the case prints
// the handles and BOOLs the two engines do agree on:
//
// * one line per raster-op spelling: the SDK value and the MinGW w32api
//   spelling of the same operation, and the DitherBlend `SRC_*` spellings that
//   carry the dither and ditherextend flag bits on top of a stock op. Both
//   engines answer TRUE for every one of them; an engine that answers the
//   operation with the flag bits by treating it as the operation underneath
//   agrees, and an engine that fails the call reports itself.
// * one line per pen style and width: the pen answered, and the fresh memory
//   DC handed back the pen it already had selected. Windows selects a stock
//   pen into a new memory DC, so the first `SelectObject` of a pen answers a
//   previous pen — an engine whose new DC selects nothing prints a row no
//   reference engine prints.
// * one line for the brush selected into the destination DC of the blits: the
//   pattern the raster path paints with is that brush, and Windows selects
//   the stock white brush into a new memory DC, so the first brush select
//   answers a previous brush as well.
// * the previous bitmap of a fresh memory DC (Windows selects a 1x1 bitmap),
//   and that a `DeleteObject` of a pen or a brush nothing has selected
//   answers TRUE on both engines.
//
// Handle *values* never reach the capture — the handles are engine-internal —
// so every line carries only `yes` or `no`.
#include <windows.h>

#include "rine_test.h"

static const char *yes_no(int truth)
{
    return truth ? "yes" : "no";
}

/// Assembles `<label> <middle> <fact>` on stdout with the output helpers the
/// lane already keeps unimplemented CRT imports out of.
static void put_line(const char *label, const char *middle, const char *fact)
{
    char line[128];
    size_t n = 0;
    size_t len;

    len = strlen(label);
    memcpy(line + n, label, len);
    n += len;
    line[n++] = ' ';
    len = strlen(middle);
    memcpy(line + n, middle, len);
    n += len;
    line[n++] = ' ';
    len = strlen(fact);
    memcpy(line + n, fact, len);
    line[n + len] = '\0';

    puts(line);
}

/// One raster op, by its name and its value: does the engine answer the blit?
static void report_rop(HDC dst, HDC src, const char *name, DWORD rop)
{
    put_line("rop", name, yes_no(BitBlt(dst, 0, 0, 16, 16, src, 0, 0, rop) != 0));
}

/// One pen style and width: did the pen answer, and did the DC name the pen
/// it already had selected?
static void report_pen(HDC dc, int style, int width, const char *name)
{
    HPEN pen = CreatePen(style, width, RGB(255, 0, 0));

    put_line("pen", name, yes_no(pen != NULL));
    put_line("prev_pen", name, yes_no(SelectObject(dc, pen) != NULL));
}

int main(void)
{
    static const struct {
        const char *name;
        DWORD rop;
    } ops[] = {
        {"srccopy_sdk", 0x00CC00CC},
        {"srccopy_w32api", SRCCOPY},
        {"srcand", SRCAND},
        {"srcpaint", SRCPAINT},
        {"srcinvert", SRCINVERT},
        {"srcerase_sdk", 0x004400F6},
        {"srcerase_w32api", SRCERASE},
        {"notsrccopy", NOTSRCCOPY},
        {"notsrcerase", NOTSRCERASE},
        {"mergecopy", MERGECOPY},
        {"mergepaint_sdk", 0x00BB0228},
        {"mergepaint_w32api", MERGEPAINT},
        {"patcopy", PATCOPY},
        {"patpaint", PATPAINT},
        {"patinvert", PATINVERT},
        {"dstinvert", DSTINVERT},
        {"blackness_sdk", 0x00000000},
        {"blackness_w32api", BLACKNESS},
        {"whiteness", WHITENESS},
        /* The DitherBlend spellings of the ternary operations: the dither
           flag (0x80) and the ditherextend flag (0x01000000) sit on top of a
           stock operation. SRCCOPY already carries the dither flag inside its
           code, so the spellings below choose operations that do not. */
        {"srccopy_ditherextend", (SRCCOPY | 0x01000000)},
        {"patcopy_dither", (PATCOPY | 0x80)},
        {"patcopy_ditherextend", (PATCOPY | 0x01000000)},
        {"patpaint_dither", (PATPAINT | 0x80)},
        {"mergecopy_dither", (MERGECOPY | 0x80)},
        {"srcand_ditherextend", (SRCAND | 0x01000000)},
        {"srcpaint_dither", (SRCPAINT | 0x80)},
        {"srcinvert_dither", (SRCINVERT | 0x80)},
        {"dstinvert_dither", (DSTINVERT | 0x80)},
        {"notsrccopy_dither", (NOTSRCCOPY | 0x80)},
        {"whiteness_dither", (WHITENESS | 0x80)},
        {"whiteness_dither_flags", (WHITENESS | 0x80 | 0x01000000)},
    };
    static const struct {
        const char *name;
        int style;
        int width;
    } pens[] = {
        {"solid0", PS_SOLID, 0},
        {"solid1", PS_SOLID, 1},
        {"solid7", PS_SOLID, 7},
        {"dot3", PS_DOT, 3},
        {"dash2", PS_DASH, 2},
        {"dashdot1", PS_DASHDOT, 1},
        {"dashdotdot1", PS_DASHDOTDOT, 1},
        {"null1", PS_NULL, 1},
        {"solid_neg_width", PS_SOLID, -3},
    };
    size_t i;
    HDC src, dst;
    HBITMAP src_bitmap, dst_bitmap;
    HBRUSH brush;
    HPEN pen;

    puts("blit pen brush start");

    src = CreateCompatibleDC(NULL);
    dst = CreateCompatibleDC(NULL);
    put_line("dc", "src", yes_no(src != NULL));
    put_line("dc", "dst", yes_no(dst != NULL));

    src_bitmap = CreateCompatibleBitmap(src, 16, 16);
    dst_bitmap = CreateCompatibleBitmap(dst, 16, 16);
    put_line("bitmap", "src", yes_no(src_bitmap != NULL));
    put_line("bitmap", "dst", yes_no(dst_bitmap != NULL));

    /* A fresh memory DC already has a bitmap selected, so the first select
       names the bitmap it replaced. */
    put_line("prev_bitmap", "src", yes_no(SelectObject(src, src_bitmap) != NULL));
    put_line("prev_bitmap", "dst", yes_no(SelectObject(dst, dst_bitmap) != NULL));

    /* The destination DC of the pattern operations carries the brush they
       paint their pattern with. */
    brush = CreateSolidBrush(RGB(0, 0, 255));
    put_line("brush", "dst", yes_no(brush != NULL));
    put_line("prev_brush", "dst", yes_no(SelectObject(dst, brush) != NULL));

    for (i = 0; i < sizeof(pens) / sizeof(pens[0]); i++)
        report_pen(dst, pens[i].style, pens[i].width, pens[i].name);

    for (i = 0; i < sizeof(ops) / sizeof(ops[0]); i++)
        report_rop(dst, src, ops[i].name, ops[i].rop);

    pen = CreatePen(PS_SOLID, 1, RGB(0, 0, 0));
    put_line("delete_pen", "unselected", yes_no(DeleteObject(pen) != 0));
    brush = CreateSolidBrush(RGB(0, 0, 0));
    put_line("delete_brush", "unselected", yes_no(DeleteObject(brush) != 0));

    puts("blit pen brush end");
    return 0;
}
