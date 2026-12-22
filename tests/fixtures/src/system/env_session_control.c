// Issue #68 (roadmap R7d): the session's environment control answers
// the kernel32 environment implementations. The lane pins what the guest
// reads, never what the launcher keeps: an entry the session injected and a
// host variable the session names both answer the GetEnvironmentVariable
// lane and ride the cached GetEnvironmentStringsW block; a host variable the
// session leaves out hides from both; the store's seeded Windows variables
// still answer. Values print through kernel32 WriteFile, never CRT stdio (the
// lesson from issue #52's fixtures), so the wide-sourced values stay plain.
#include <windows.h>
#include "rine_test.h"

// The names the lane's inputs spell. The launcher process carries values
// under these names; only the session's control decides whether the guest
// reads them.
#define INJECTED_NAME "RINE_GUEST_INJECTED"
#define ALLOWED_NAME "RINE_HOST_ALLOWED"
#define HIDDEN_NAME "RINE_HOST_HIDDEN"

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

// One variable's value through the A lane, or "absent" when the guest's
// environment view hides it.
static void read_a(const char *name, char *out) {
    char value[128];
    DWORD len = GetEnvironmentVariableA(name, value, sizeof(value));
    if (len == 0) {
        lstrcpyA(out, "absent");
        return;
    }
    value[len] = 0;
    lstrcpyA(out, value);
}

// The same through the W lane, which answers the wide spelling of the name.
static void read_w(const WCHAR *name, char *out) {
    WCHAR value[128];
    DWORD len = GetEnvironmentVariableW(name, value, sizeof(value) / sizeof(value[0]));
    if (len == 0) {
        lstrcpyA(out, "absent");
        return;
    }
    value[len] = 0;
    wide_to_ascii(value, out);
}

// Uppercase an ASCII letter of a block entry's name, for the case-insensitive
// comparison Windows environment names answer through.
static WCHAR up(WCHAR c) {
    if (c >= L'a' && c <= L'z')
        return (WCHAR)(c - 0x20);
    return c;
}

// Case-insensitive comparison of one block entry's name up to its `=`.
static int entry_names(const WCHAR *entry, const WCHAR *name) {
    while (*name && *entry && *entry != L'=') {
        if (up(*name) != up(*entry))
            return 0;
        name++;
        entry++;
    }
    return *name == 0 && (*entry == L'=' || *entry == 0);
}

// Counts the entries naming `name` in the block the cached
// GetEnvironmentStringsW answer carries.
static int block_count(const WCHAR *name) {
    LPWCH block = GetEnvironmentStringsW();
    int found = 0;
    if (block == NULL)
        return -1;
    WCHAR *p = block;
    while (*p != 0) {
        if (entry_names(p, name))
            found++;
        while (*p != 0)
            p++;
        p++;
    }
    FreeEnvironmentStringsW(block);
    return found;
}

// A count written through the same kernel32 WriteFile the rest rides, so the
// lines stay in order (the lesson from issue #52's fixtures).
static void write_count(int count) {
    char digits[16];
    int i = 0;
    int n = count;
    if (n < 0) {
        write_all("-1");
        return;
    }
    do {
        digits[i++] = (char)('0' + (n % 10));
        n /= 10;
    } while (n);
    while (i--) {
        char one[2] = {digits[i], 0};
        write_all(one);
    }
}

int main(void) {
    char value[256];

    read_a(INJECTED_NAME, value);
    write_all("injected_a: ");
    write_all(value);
    write_all("\n");

    read_w(L"RINE_GUEST_INJECTED", value);
    write_all("injected_w: ");
    write_all(value);
    write_all("\n");

    read_a(ALLOWED_NAME, value);
    write_all("allowlisted_a: ");
    write_all(value);
    write_all("\n");

    read_a(HIDDEN_NAME, value);
    write_all("hidden_a: ");
    write_all(value);
    write_all("\n");

    read_a("RINE_CONFIG_OVERRIDE", value);
    write_all("config_override: ");
    write_all(value);
    write_all("\n");

    read_a("OS", value);
    write_all("seed_os: ");
    write_all(value);
    write_all("\n");

    // The cached block carries the injected entry and the host variable the
    // session names, and hides the host variable the session leaves out from
    // the guest's view.
    write_all("block_injected: ");
    write_count(block_count(L"RINE_GUEST_INJECTED"));
    write_all("\n");
    write_all("block_allowlisted: ");
    write_count(block_count(L"RINE_HOST_ALLOWED"));
    write_all("\n");
    write_all("block_hidden: ");
    write_count(block_count(L"RINE_HOST_HIDDEN"));
    write_all("\n");

    return 0;
}
