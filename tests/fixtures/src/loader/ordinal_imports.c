// Loader-family ordinal lookups (issue #21). The import library this
// fixture links against carries its import lookup table entry keyed by
// number, not name: the entry's high bit says the import names an ordinal,
// and rine reads the number out of the table. The fixture calls that
// import, and asks `GetProcAddress` for the same kind of number
// (MAKEINTRESOURCE) on a mapped DLL and on an implemented DLL plugin.
#include <windows.h>
#include "rine_test.h"

typedef int (*add_fn)(int, int);
typedef DWORD (*get_current_process_id_fn)(void);

// The import library's ordinal entry: kernel32.dll ordinal 61, the number
// rine's kernel32 plugin declares for GetCurrentProcessId with
// `#[rine_dlls::ordinal(61)]`. The def that import library is built from,
// `kernel32_ordinals.def` written by `scripts/build-integration-prereqs.sh`,
// declares the same number; keep the two in step.
extern DWORD ord_get_current_process_id(void);

// ── The ordinal import answers the implemented DLL's own function ───────

static int test_import_by_ordinal(void) {
    // The import table named a number, not a name: the loader wrote the
    // plugin's export address into the slot, and the call reaches
    // GetCurrentProcessId.
    if (ord_get_current_process_id() == 0) return 1;
    if (ord_get_current_process_id() != GetCurrentProcessId()) return 2;
    return 0;
}

// ── GetProcAddress by number on an implemented DLL ──────────────────────

static int test_get_proc_address_by_ordinal_plugin(void) {
    HMODULE kernel32 = GetModuleHandleA("kernel32");
    if (kernel32 == NULL) return 1;

    // The plugin's export table carries the number beside the name: the
    // MAKEINTRESOURCE argument answers the same export address.
    get_current_process_id_fn by_ordinal =
        (get_current_process_id_fn)GetProcAddress(kernel32, MAKEINTRESOURCE(61));
    if (by_ordinal == NULL) return 1;
    if (by_ordinal != (get_current_process_id_fn)
                          GetProcAddress(kernel32, "GetCurrentProcessId"))
        return 2;
    if (by_ordinal() == 0) return 3;

    // An ordinal the plugin never declares answers nothing, with an
    // accurate error and never the stub address the lookup names.
    SetLastError(0);
    if (GetProcAddress(kernel32, MAKEINTRESOURCE(7)) != NULL) return 4;
    if (GetLastError() != ERROR_PROC_NOT_FOUND) return 5;
    return 0;
}

// ── GetProcAddress by number on a mapped DLL ────────────────────────────

static int test_get_proc_address_by_ordinal_mapped(void) {
    // dll_add.dll exports dll_add as its one function, at ordinal 1 off the
    // table's own base.
    HMODULE add = LoadLibraryExW(L"dll_add", NULL, DONT_RESOLVE_DLL_REFERENCES);
    if (add == NULL) return 1;

    FARPROC by_name = GetProcAddress(add, "dll_add");
    if (by_name == NULL) return 2;

    FARPROC by_ordinal = GetProcAddress(add, MAKEINTRESOURCE(1));
    if (by_ordinal == NULL) return 3;
    if (by_ordinal != by_name) return 4;
    if (((add_fn)by_ordinal)(20, 22) != 42) return 5;

    // Ordinal 0 sits below the table's base and ordinal 2 past its one
    // slot: neither answers, and neither hands out a stub address.
    SetLastError(0);
    if (GetProcAddress(add, MAKEINTRESOURCE(0)) != NULL) return 6;
    if (GetLastError() != ERROR_PROC_NOT_FOUND) return 7;

    SetLastError(0);
    if (GetProcAddress(add, MAKEINTRESOURCE(2)) != NULL) return 8;
    if (GetLastError() != ERROR_PROC_NOT_FOUND) return 9;
    return 0;
}

// ── main ────────────────────────────────────────────────────────────────

int main(void) {
    puts(test_import_by_ordinal() == 0 ? "import_by_ordinal: ok"
                                       : "FAIL: import_by_ordinal");
    puts(test_get_proc_address_by_ordinal_plugin() == 0
             ? "by_ordinal_plugin: ok"
             : "FAIL: by_ordinal_plugin");
    puts(test_get_proc_address_by_ordinal_mapped() == 0
             ? "by_ordinal_mapped: ok"
             : "FAIL: by_ordinal_mapped");
    return 0;
}
