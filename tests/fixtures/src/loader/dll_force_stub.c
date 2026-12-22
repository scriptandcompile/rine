// issue #61: a DLL named in the config file's dll.force_stub list answers
// the default stub dispositions and is never supplied from disk. This guest
// imports one gdi32 export, GetStockObject, which rine's gdi32 provider
// implements: unforced, the call hands back a stock-object handle; forced
// under `return-zero` it hands back zero and the rest of the run keeps
// answering; forced under the default `terminate` the run aborts at the
// call.
//
// Markers go to stdout through kernel32 `WriteFile`, never CRT stdio: the
// terminating lane leaves this run through rine's exit stage without the
// CRT's exit(), and a C stream buffer would lose its tail in the harness's
// pipe.

#include <windows.h>
#include <string.h>

static void marker(const char *text) {
    DWORD written;
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    WriteFile(out, (const BYTE *)text, (DWORD)strlen(text), &written, NULL);
}

int main(void) {
    // The loader bound the gdi32 import whether or not the config file
    // forced the DLL: a forced DLL's export slot is the registry's
    // fallback stub, not a null slot and not a failed load.
    marker("stock_object_slot_bound: ok\n");

    // The call itself obeys the disposition the config file's runtime
    // section names: under the default `terminate` the run aborts here.
    HGDIOBJ stock = GetStockObject(BLACK_PEN);
    marker(stock != NULL ? "stock_object_answered_nonzero: ok\n"
                         : "stock_object_answered_zero: ok\n");

    // Only a disposition that returns reaches this far: the forced slot
    // answered, and the unforced DLLs still answer for the run.
    int survives = GetCurrentProcessId() != 0;
    marker(survives ? "run_survives_after_stubbed_call: ok\n"
                    : "run_survives_after_stubbed_call: FAILED\n");

    // A load of the DLL answers the module registry, not the file search
    // order: a forced DLL never maps a PE from disk. Its module handle's
    // later `GetProcAddress` reads the plugin image's registry, which
    // answers a forced DLL with the fallback stub's address. The fixture
    // stops at the address: the import-slot call above is what carries the
    // run through its disposition lane, and that lane reaches the plugin
    // image's own stub as well (issue #70).
    HMODULE gdi = LoadLibraryA("gdi32.dll");
    marker(gdi != NULL ? "gdi32_module_answered: ok\n" : "gdi32_module_answered: FAILED\n");

    HGDIOBJ(WINAPI *stock_from_module)(int) =
        (HGDIOBJ(WINAPI *)(int))GetProcAddress(gdi, "GetStockObject");
    marker(stock_from_module != NULL ? "gdi32_proc_answered: ok\n"
                                     : "gdi32_proc_answered: FAILED\n");
    return survives ? 0 : 1;
}
