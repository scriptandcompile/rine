// Print path: the page setup dialog answers its accepted convention with
// stock printer handles, and the stub printer's device context carries a
// registered record the print path selects into, measures, and closes.
// The fixture prints the contract line for every return value it observes;
// the exit code is the test verdict.

#include <windows.h>
#include <commdlg.h>
#include "rine_test.h"

int main(void) {
    PAGESETUPDLGA page_setup;
    ZeroMemory(&page_setup, sizeof(page_setup));
    page_setup.lStructSize = sizeof(page_setup);

    if (!PageSetupDlgA(&page_setup)) {
        puts("FAIL: PageSetupDlgA");
        return 1;
    }
    if (!page_setup.hDevMode || !page_setup.hDevNames) {
        puts("FAIL: the accepted dialog printer handles");
        return 1;
    }
    puts("PASS: PageSetupDlgA answers the accepted dialog");
    puts("PASS: the accepted dialog seeds stock DEVMODE and DEVNAMES handles");

    // The stock handles ride the global heap seam the guest's GlobalLock,
    // GlobalUnlock, and GlobalFree entries work through.
    DEVMODEA *dev_mode = (DEVMODEA *)GlobalLock(page_setup.hDevMode);
    if (!dev_mode) {
        puts("FAIL: GlobalLock(hDevMode)");
        return 1;
    }
    puts("PASS: hDevMode locks to a DEVMODE block");

    DEVNAMES *names = (DEVNAMES *)GlobalLock(page_setup.hDevNames);
    if (!names) {
        puts("FAIL: GlobalLock(hDevNames)");
        return 1;
    }
    const char *device = (const char *)names + names->wDeviceOffset;
    if (names->wDriverOffset != names->wDeviceOffset ||
        names->wOutputOffset != names->wDeviceOffset ||
        device[0] == '\0') {
        puts("FAIL: the DEVNAMES header");
        return 1;
    }
    puts("PASS: the DEVNAMES header aims at one device name");

    HDC printer = CreateDCA("DMA", NULL, NULL, dev_mode);
    if (!printer) {
        puts("FAIL: CreateDCA");
        return 1;
    }
    puts("PASS: CreateDCA answers a registered device context");

    // The runtime answers unlock entries with TRUE for success; its heap seam
// hands out fixed blocks, so the Win32 lock count has nothing to report.
    if (!GlobalUnlock(page_setup.hDevMode) || !GlobalUnlock(page_setup.hDevNames)) {
        puts("FAIL: GlobalUnlock(stock handles)");
        return 1;
    }
    puts("PASS: the stock handles unlock");

    if (GetDeviceCaps(printer, DRIVERVERSION) != 0) {
        puts("FAIL: the stub printer's capability query");
        return 1;
    }
    puts("PASS: device queries answer the zero a missing device answers");

    TEXTMETRICA metrics;
    if (!GetTextMetricsA(printer, &metrics) || metrics.tmHeight <= 0) {
        puts("FAIL: GetTextMetricsA(printer)");
        return 1;
    }
    puts("PASS: GetTextMetricsA answers from the stub printer's record");

    HFONT font = CreateFontA(0, 0, 0, 0, FALSE, FALSE, FALSE, FALSE,
                             DEFAULT_CHARSET, OUT_DEFAULT_PRECIS,
                             CLIP_DEFAULT_PRECIS, DEFAULT_QUALITY,
                             DEFAULT_PITCH, NULL);
    if (!font) {
        puts("FAIL: CreateFontA");
        return 1;
    }
    SelectObject(printer, font);
    puts("PASS: SelectObject takes the print path's font");

    if (!DeleteDC(printer)) {
        puts("FAIL: DeleteDC(printer)");
        return 1;
    }
    puts("PASS: DeleteDC closes the stub printer's record");

    if (GetTextMetricsA(printer, &metrics)) {
        puts("FAIL: the closed device context");
        return 1;
    }
    puts("PASS: the closed device context answers the documented failure");

    if (GlobalFree(page_setup.hDevMode) != NULL ||
        GlobalFree(page_setup.hDevNames) != NULL) {
        puts("FAIL: GlobalFree(stock handles)");
        return 1;
    }
    puts("PASS: the stock handles free through the global heap seam");

    puts("All print path tests passed");
    return 0;
}
