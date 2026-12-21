// Issue #62: a module DLL the loader maps after a provider registered by a
// later runtime lookup binds its own imports through that provider. The
// provider's `role: Override` entry supplies a `GetVersion` no built-in
// answers, and this image's own import table reads the answer back.
//
// The image imports kernel32 only: no CRT, so the loader binds every import
// this side has.
#include <windows.h>

// The export the guest calls through the address `GetProcAddress` hands
// back: this image's own IAT answers it, so the version below names the
// supplier of the module's `GetVersion` slot.
unsigned long show_version(void) { return GetVersion(); }
