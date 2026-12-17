// Loader-family fixture (issue #19): a DLL with no static imports whose
// DllMain traces both process notifications. Attach runs on a zero-flag
// load; detach runs at FreeLibrary's last reference, while the image is
// still mapped. A later load maps the file again, and attach runs again.
#include <windows.h>

static const char attach_trace[] = "free_lib dllmain: attach ran\n";
static const char detach_trace[] = "free_lib dllmain: detach ran\n";

BOOL WINAPI DllMain(HINSTANCE instance, DWORD reason, LPVOID reserved) {
    (void)instance;
    (void)reserved;
    const char *line = NULL;
    DWORD len = 0;
    switch (reason) {
        case DLL_PROCESS_ATTACH:
            line = attach_trace;
            len = sizeof(attach_trace) - 1;
            break;
        case DLL_PROCESS_DETACH:
            line = detach_trace;
            len = sizeof(detach_trace) - 1;
            break;
        default:
            return TRUE;
    }
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    DWORD written;
    WriteFile(out, line, len, &written, NULL);
    return TRUE;
}

// The export the guest calls while the module still answers its handle.
// Pure arithmetic: a freed module never answers this address again.
int __cdecl free_lib_probe(void) {
    return 42;
}
