// Issue #58 and #59: a guest whose `GetVersion` import binds to a provider
// override entry, while its other kernel32 import binds to the built-in
// answer. The override version is one no built-in or v1 provider answers,
// and GetCurrentProcessId reaches the guest from the built-in kernel32
// plugin beside the override's own slot.
//
// The issue #59 lanes bind one export's name-and-number pair to overrides:
// the import table's number and `GetProcAddress`' MAKEINTRESOURCE argument
// ride the fixture provider's ordinal-keyed override entry for kernel32
// ordinal 61, and a hand-built forwarder naming `GetVersion` resolves at
// the real module to the named override. The name lane beside the ordinal
// override stays with the built-in. The guest stays on the `puts` path the
// MinGW CRT fixture lane already implements.
#include <stdio.h>
#include <windows.h>

// The ordinal import this fixture links against (issue #59), from the same
// `ord_get_current_process_id @61 NONAME` def the ordinal_imports fixture
// uses (issue #21): the import lookup table entry carries the high bit, so
// the loader reads the number, not a name. The number matches the fixture
// provider's ordinal-keyed override entry and the `#[rine_dlls::ordinal(61)]`
// the built-in kernel32 plugin declares beside GetCurrentProcessId; the
// def written by `scripts/build-integration-prereqs.sh` carries the same 61.
extern DWORD ord_get_current_process_id(void);

// The answers the fixture provider crate (issues #58, #59) hands the
// overridden lanes. A lane whose built-in pair answers prints `passthru`.
#define OVERRIDE_VERSION 0x21322221u
#define OVERRIDE_PID 0x12345678u

int main(void) {
    /* OVERRIDE_VERSION in the fixture override provider crate (issue #58). */
    puts(GetVersion() == OVERRIDE_VERSION ? "override" : "builtin-version");
    /* The built-in kernel32 answers this slot the override never touches. */
    puts(GetCurrentProcessId() != 0 ? "pid" : "no-pid");

    /* The named pid lane: an ordinal-keyed entry never names the export,
     * so the built-in keeps the slot its number shares (issue #59). */
    DWORD pid = GetCurrentProcessId();
    puts((pid != 0 && pid != OVERRIDE_PID) ? "named-pid" : "pid-override");

    /* The import table's number: kernel32 ordinal 61 lands on the
     * ordinal-keyed override entry, ahead of the plugin's own pair. */
    puts(ord_get_current_process_id() == OVERRIDE_PID ? "ord61-slot"
                                                      : "ord61-passthru");

    /* The same number as a MAKEINTRESOURCE argument hands back the same
     * override, not the built-in's copy. */
    HMODULE kernel32 = GetModuleHandleA("kernel32");
    FARPROC by_ordinal =
        kernel32 ? GetProcAddress(kernel32, MAKEINTRESOURCE(61)) : NULL;
    int gpa_override =
        by_ordinal != NULL && ((DWORD (*)(void))by_ordinal)() == OVERRIDE_PID;
    puts(gpa_override ? "gpa61-slot"
                      : (by_ordinal != NULL ? "gpa61-passthru" : "gpa61-broken"));

    /* The hand-built forwarder names the overridden GetVersion: the chain
     * answers at the real module, where the override wins the bind. */
    HMODULE forwarder =
        LoadLibraryExW(L"dll_forward", NULL, DONT_RESOLVE_DLL_REFERENCES);
    FARPROC forwarded =
        forwarder ? GetProcAddress(forwarder, "ForwardVersion") : NULL;
    int forward_override =
        forwarded != NULL && ((DWORD (*)(void))forwarded)() == OVERRIDE_VERSION;
    puts(forward_override ? "forward-version-slot"
                          : (forwarded != NULL ? "forward-version-passthru"
                                               : "forward-version-broken"));
    return 0;
}
