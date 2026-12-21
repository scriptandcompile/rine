// The canonical-environment knobs (issue #54) pin what this guest reads:
// the registry's CurrentBuild values for the OS build, the registry's ACP
// value for the code page, and the guest environment's LANG for the
// locale. Values print through kernel32 WriteFile, never CRT stdio (the
// lesson from issue #52's fixtures), so the fixture's wide-sourced values
// stay plain.
#include <windows.h>

static void write_all(const char *text) {
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    DWORD written;
    WriteFile(out, text, lstrlenA(text), &written, NULL);
}

// The pinned values are ASCII today; copy the wide string's low bytes.
static void wide_to_ascii(const WCHAR *wide, char *out) {
    while (*wide)
        *out++ = (char)(*wide++ & 0x7f);
    *out = 0;
}

static void print_registry(const WCHAR *subkey, const WCHAR *value_name,
                           const char *marker) {
    HKEY key;
    WCHAR wide[64];
    DWORD size = sizeof(wide);
    char ascii[64];
    write_all(marker);
    if (RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey, 0, KEY_READ, &key) !=
        ERROR_SUCCESS) {
        write_all("missing key\n");
        return;
    }
    LSTATUS status =
        RegQueryValueExW(key, value_name, NULL, NULL, (LPBYTE)wide, &size);
    RegCloseKey(key);
    if (status != ERROR_SUCCESS) {
        write_all("missing\n");
        return;
    }
    wide[63] = 0;
    wide_to_ascii(wide, ascii);
    write_all(ascii);
    write_all("\n");
}

static void print_lang(void) {
    char value[64];
    DWORD len = GetEnvironmentVariableA("LANG", value, sizeof(value));
    write_all("lang: ");
    if (len == 0) {
        write_all("absent\n");
        return;
    }
    value[len < sizeof(value) ? len : sizeof(value) - 1] = 0;
    write_all(value);
    write_all("\n");
}

int main(void) {
    print_registry(L"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
                   L"CurrentBuild", "build: ");
    print_registry(L"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
                   L"CurrentBuildNumber", "buildnum: ");
    print_registry(L"SYSTEM\\CurrentControlSet\\Control\\Nls\\CodePage",
                   L"ACP", "acp: ");
    print_lang();
    write_all("canonical_env: ok\n");
    return 0;
}
