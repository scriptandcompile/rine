// Loader-family fixture (issue #18): GetModuleHandleExW answers which
// module an address belongs to. The guest maps its own callback, a function
// inside a mapped DLL, and an implemented DLL's export to the owning
// module's handle; an address outside every loaded module fails with an
// accurate last error; UNCHANGED_REFCOUNT queries take no reference, and
// pinning-style flags have no effect on a query.
#include <windows.h>
#include "rine_test.h"

// ── One of the guest's own callbacks ─────────────────────────────────────

static int test_from_address_main_image(void) {
    // The address of this very function sits inside the exe the launcher
    // mapped: the main image's handle answers it.
    HMODULE main_image = GetModuleHandle(NULL);
    if (main_image == NULL) return 1;
    HMODULE got = NULL;
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                            (LPCWSTR)test_from_address_main_image, &got))
        return 2;
    if (got != main_image) return 3;

    // The name-less query answers the same handle: it names the main image.
    if (!GetModuleHandleExW(0, NULL, &got)) return 4;
    if (got != main_image) return 5;
    return 0;
}

// ── A function inside a mapped DLL ───────────────────────────────────────

static int test_from_address_mapped_dll(void) {
    // The loader mapped this one itself: every address inside the image,
    // the export address the loader read from its table included, belongs
    // to the mapped DLL's one handle.
    HMODULE dll = LoadLibraryExW(L"dll_add.dll", NULL, DONT_RESOLVE_DLL_REFERENCES);
    if (dll == NULL) return 1;

    void *export_address = (void *)GetProcAddress(dll, "dll_add");
    if (export_address == NULL) return 2;
    HMODULE got = NULL;
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                            (LPCWSTR)export_address, &got))
        return 3;
    if (got != dll) return 4;

    // An address inside the image but outside its exports answers too: the
    // loader knows both bounds of the mapping.
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                            (LPCWSTR)((char *)dll + 0x100), &got))
        return 5;
    if (got != dll) return 6;

    // Cross-query: the name answers the handle the address query compared.
    if (GetModuleHandleA("dll_add.dll") != dll) return 7;
    return 0;
}

// ── Exports of implemented DLLs ──────────────────────────────────────────

static int test_from_address_implemented_dll_export(void) {
    // A DLL name rine's plugins implement answers its plugin-backed handle;
    // the export address GetProcAddress hands out belongs to that module,
    // the loader's reverse index from registered export addresses answering
    // the query.
    HMODULE mod = GetModuleHandleA("kernel32");
    if (mod == NULL) return 1;
    void *export_address = (void *)GetProcAddress(mod, "GetCurrentProcessId");
    if (export_address == NULL) return 2;
    HMODULE got = NULL;
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                            (LPCWSTR)export_address, &got))
        return 3;
    if (got != mod) return 4;

    // A second implemented DLL answers its own handle, not the first's.
    HMODULE msvcrt = GetModuleHandleA("msvcrt.dll");
    if (msvcrt == NULL) return 5;
    if (msvcrt == mod) return 6;
    void *malloc_address = (void *)GetProcAddress(msvcrt, "malloc");
    if (malloc_address == NULL) return 7;
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                            (LPCWSTR)malloc_address, &got))
        return 8;
    if (got != msvcrt) return 9;
    return 0;
}

// ── An address outside every loaded module ───────────────────────────────

static int test_from_address_unowned(void) {
    // A host stack address stands in no module: FALSE with an accurate
    // last error, under every spelling of the unowned.
    int stack_value = 0;
    HMODULE got = NULL;
    SetLastError(0);
    if (GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                           (LPCWSTR)&stack_value, &got))
        return 1;
    if (GetLastError() != ERROR_MOD_NOT_FOUND) return 2;

    // FROM_ADDRESS on the null address: address 0 belongs to no module.
    if (GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, NULL, &got))
        return 3;
    if (GetLastError() != ERROR_MOD_NOT_FOUND) return 4;

    // A plain query for a name no module answers fails the same way.
    if (GetModuleHandleExW(0, L"nothing_like_this_module.dll", &got)) return 5;
    if (GetLastError() != ERROR_MOD_NOT_FOUND) return 6;
    return 0;
}

// ── UNCHANGED_REFCOUNT and the pinning-style flags ───────────────────────

static int test_flags_answer_queries(void) {
    // UNCHANGED_REFCOUNT: the query answers the handle and takes no
    // reference — rine's lookups take none until FreeLibrary's refcounting
    // (issue #19) gives the reference counts something to decrement.
    HMODULE mod = NULL;
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                            L"kernel32.dll", &mod))
        return 1;
    if (mod != GetModuleHandleA("kernel32")) return 2;

    // A query for a DLL the loader mapped answers the same handle a name
    // query and an address query already agreed on.
    HMODULE dll = LoadLibraryExW(L"dll_add.dll", NULL, DONT_RESOLVE_DLL_REFERENCES);
    if (dll == NULL) return 3;
    HMODULE by_name = NULL;
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                            L"dll_add.dll", &by_name))
        return 4;
    if (by_name != dll) return 5;

    // Pinning-style flags answer the handle and pin nothing: unloading
    // stays rine's decision.
    HMODULE pinned = NULL;
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_PIN |
                                GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                            L"kernel32.dll", &pinned))
        return 6;
    if (pinned != mod) return 7;

    // A flag bit with no loader semantics answers nothing at all.
    SetLastError(0);
    if (GetModuleHandleExW(0x00001000, L"kernel32.dll", &mod)) return 8;
    if (GetLastError() != ERROR_INVALID_PARAMETER) return 9;
    return 0;
}

// ── main ─────────────────────────────────────────────────────────────────

int main(void) {
    puts(test_from_address_main_image() == 0 ? "from_address_main_image: ok"
                                             : "FAIL: from_address_main_image");
    puts(test_from_address_mapped_dll() == 0 ? "from_address_mapped_dll: ok"
                                             : "FAIL: from_address_mapped_dll");
    puts(test_from_address_implemented_dll_export() == 0
             ? "from_address_implemented_dll_export: ok"
             : "FAIL: from_address_implemented_dll_export");
    puts(test_from_address_unowned() == 0 ? "from_address_unowned: ok"
                                          : "FAIL: from_address_unowned");
    puts(test_flags_answer_queries() == 0 ? "flags_answer_queries: ok"
                                          : "FAIL: flags_answer_queries");
    return 0;
}
