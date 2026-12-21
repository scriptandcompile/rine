// Issue #57: a guest that calls the kernel32 export a config-registered
// provider can answer. The built-in kernel32 answers GetVersion with the
// spoofed version rine reports; the fixture provider answers its own packed
// version. The guest prints which answer its IAT slot holds, staying on the
// `puts` path the MinGW CRT fixture lane already implements.
#include <stdio.h>
#include <windows.h>

int main(void) {
    /* PROVIDER_VERSION in the fixture provider crate (issue #57). */
    puts(GetVersion() == 0x12223322 ? "provider" : "builtin");
    return 0;
}
