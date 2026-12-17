// Loader-family fixture (issue #16): a DLL with a static import of a
// sibling fixture DLL. The loader resolves that import through the module
// table while mapping this image — the dependency is loaded first, gets
// its own attach notification, and its export answers through this
// DLL's IAT.
#include <windows.h>

static const char trace[] = "loader_zero_dll dllmain: ran\n";

BOOL WINAPI DllMain(HINSTANCE instance, DWORD reason, LPVOID reserved) {
    (void)instance;
    (void)reason;
    (void)reserved;
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    DWORD written;
    WriteFile(out, trace, sizeof(trace) - 1, &written, NULL);
    return TRUE;
}

// `dll_add` comes from dll_add.dll: the loader bound it while mapping this
// image, so the call below reads the address from this image's IAT.
extern int __cdecl dll_add(int a, int b);

int __cdecl dll_caller(int a, int b) {
    return dll_add(a, b);
}
