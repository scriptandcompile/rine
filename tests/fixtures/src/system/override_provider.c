// Issue #58: a guest whose `GetVersion` import binds to a provider override
// entry, while its other kernel32 import binds to the built-in answer. The
// override version is one no built-in or v1 provider answers, and
// GetCurrentProcessId reaches the guest from the built-in kernel32 plugin
// beside the override's own slot. The guest stays on the `puts` path the
// MinGW CRT fixture lane already implements.
#include <stdio.h>
#include <windows.h>

int main(void) {
    /* OVERRIDE_VERSION in the fixture override provider crate (issue #58). */
    puts(GetVersion() == 0x21322221 ? "override" : "builtin-version");
    /* The built-in kernel32 answers this slot the override never touches. */
    puts(GetCurrentProcessId() != 0 ? "pid" : "no-pid");
    return 0;
}
