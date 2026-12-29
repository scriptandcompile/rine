// The stock-object answers of the differential lane (issue #118, roadmap
// R14): this case asks `GetStockObject` for the standard pens, brushes, and
// fonts and prints what each engine says about the objects it gets back.
//
// No raw handle reaches the capture. The handle a stock index answers is
// engine-internal, so the case prints the two facts both engines agree on:
// the index answered an object, and a second call for that index named the
// same object. One line per index therefore answers `answered same`, and an
// index neither engine knows answers `empty same` — the second call names
// the same nothing as the first.
//
// The palette index (15, `DEFAULT_PALETTE`) and the bitmap face at index 20
// stay out of the case: palettes and the metafile and printing categories
// are their own differential-lane picks (roadmap R14), and an index one
// engine answers and the other leaves empty would bury this track's answer
// under a baseline entry. The gap inside the stock table (index 9) and the
// index past it are probed on purpose: both engines answer empty there, and
// a rine run that invents a handle for a table gap reports itself. The
// bitmap faces the issue names by hand (`OBM_CHECKBOXES` at 32759, the last
// face at 32767) ride along because they answer the same on both engines —
// the reference engine carries no stock bitmap table either, and a rine run
// that invents an object for those faces reports itself too.
#include <windows.h>

#include "rine_test.h"

struct stock_index {
    int index;
    const char *name;
};

/// Reports one stock index's two facts on one line: whether the first call
/// answered an object, and whether the second call named the same object.
static void report_stock(const struct stock_index *entry)
{
    HGDIOBJ first = GetStockObject(entry->index);
    HGDIOBJ second = GetStockObject(entry->index);
    char line[64];
    size_t n;
    const char *answered;
    const char *same;
    size_t len;

    answered = first ? "answered" : "empty";
    same = first == second ? "same" : "differs";

    len = strlen(entry->name);
    memcpy(line, entry->name, len);
    n = len;
    line[n++] = ' ';
    len = strlen(answered);
    memcpy(line + n, answered, len);
    n += len;
    line[n++] = ' ';
    len = strlen(same);
    memcpy(line + n, same, len);
    line[n + len] = '\0';

    puts(line);
}

int main(void)
{
    static const struct stock_index stock[] = {
        { WHITE_BRUSH, "white_brush" },
        { LTGRAY_BRUSH, "ltgray_brush" },
        { GRAY_BRUSH, "gray_brush" },
        { DKGRAY_BRUSH, "dkgray_brush" },
        { BLACK_BRUSH, "black_brush" },
        { NULL_BRUSH, "null_brush" },
        { WHITE_PEN, "white_pen" },
        { BLACK_PEN, "black_pen" },
        { NULL_PEN, "null_pen" },
        { 9, "table_gap" },
        { OEM_FIXED_FONT, "oem_fixed_font" },
        { ANSI_FIXED_FONT, "ansi_fixed_font" },
        { ANSI_VAR_FONT, "ansi_var_font" },
        { SYSTEM_FONT, "system_font" },
        { DEVICE_DEFAULT_FONT, "device_default_font" },
        { SYSTEM_FIXED_FONT, "system_fixed_font" },
        { DEFAULT_GUI_FONT, "default_gui_font" },
        { DC_BRUSH, "dc_brush" },
        { DC_PEN, "dc_pen" },
        { 21, "past_the_table" },
        { 32759, "obm_checkboxes_face" },
        { 32767, "obm_last_face" },
    };
    unsigned int i;

    puts("stock objects start");

    for (i = 0; i < sizeof(stock) / sizeof(stock[0]); i++)
        report_stock(&stock[i]);

    puts("stock objects end");
    return 0;
}
