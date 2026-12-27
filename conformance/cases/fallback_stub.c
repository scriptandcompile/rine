// A fallback-stub export for the differential lane (issue #82, roadmap
// R9b): the case crosses a registered kernel32 export that carries its
// maturity tag (GetDateFormatA rides `partial` since issue #113), then
// calls a gdi32 export whose ordinary import
// the run's own config file puts on the registry's fallback stub — the
// `dll.force_stub` exception `docs/standards.md` draws under "Fail loudly
// at import time". The lane runs this case with `[dll] force_stub =
// ["gdi32.dll"]`, so the loader binds GetStockObject's slot with the
// fallback stub instead of failing the load, and the default `terminate`
// disposition leaves the rine run at exit 134 while wine lets the guest
// exit clean. The lane reports that as a boot-level exit-code divergence,
// and its report line names the exports the run crossed with the maturity
// tags read from that run's rows: the wrapper's `partial` ApiCall row for
// GetDateFormatA, the loader's import-resolution rows for GetStockObject.
//
// The markers go to stdout through kernel32 `WriteFile`, never CRT stdio:
// rine leaves the run through the crash path without the CRT's exit(), so a
// buffered C stream would lose its tail and the two engines' captures would
// diverge on stdout beside the exit code. One line prints before the stub
// call; the case carries no end line, because under rine nothing runs after
// the fallback slot.
//
// The case follows the fixture standard otherwise: puts helpers where the
// CRT can carry them, and Wine implements every export the case calls.

#include <string.h>
#include <windows.h>

static void marker(const char *text)
{
    DWORD written;
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    WriteFile(out, (const BYTE *)text, (DWORD)strlen(text), &written, NULL);
}

int main(void)
{
    marker("fallback stub start\n");

    // A registered kernel32 export with the `stubbed` maturity tag: Wine
    // formats its answer, rine's stub hands back a zero — neither value
    // reaches the capture, the call matters because crossing the recording
    // wrapper stamps the run's ApiCall row with the `stubbed` tag.
    GetDateFormatA(0, 0, NULL, NULL, NULL, 0);

    // Wine's gdi32 answers this export; under rine the run's config file
    // forced the DLL onto the registry's fallback stub, so the default
    // disposition ends the rine run here, at exit 134, while Wine reaches
    // the return below.
    GetStockObject(BLACK_PEN);

    return 0;
}
