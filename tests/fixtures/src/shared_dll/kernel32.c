// Loader-family fixture (issue #17): a PE file named kernel32.dll living
// beside the guest exe. The implemented kernel32 plugin must win that
// contest: the handle the plugin answers names its own module, neither this
// file's DllMain trace nor its one export ever answers, and rine never
// reads the file.

#include <windows.h>

static const char trace[] = "disk_kernel32 dllmain: ran\n";

BOOL WINAPI DllMain(HINSTANCE instance, DWORD reason, LPVOID reserved) {
    (void)instance;
    (void)reason;
    (void)reserved;
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    DWORD written;
    WriteFile(out, trace, sizeof(trace) - 1, &written, NULL);
    return TRUE;
}

// The one export this file offers. The plugin's kernel32 has no
// `disk_probe` export, so GetProcAddress on the module handle the plugin
// answers must fail it: the handle names the plugin's module, and this
// file's export table was never read.
int __cdecl disk_probe(void) {
    return 42;
}
