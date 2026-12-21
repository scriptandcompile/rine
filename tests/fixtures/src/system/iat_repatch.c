// Issue #62: a provider registered after the guest's image bound its
// imports re-patches those imports where they sit. The run's plugin
// directory carries a provider the launcher's own registry never opened —
// its `role: Override` entry supplies a `GetVersion` no built-in answers.
//
// Two images answer the flip here. The exe's own `GetVersion` slot the
// launcher bound at load is rewritten by the re-patch pass; so is the slot
// of a module DLL the loader mapped before that provider registered, and
// the module reads its own rewritten slot through its export.
//
// The provider library registers itself on the first lookup that names its
// DLL, so the guest loads it and asks it for one export: that lookup opens
// the provider and the re-patch pass runs before the answer comes back.
//
// The guest stays on the `puts` path the MinGW CRT fixture lane already
// implements.
#include <stdio.h>
#include <windows.h>

// OVERRIDE_VERSION in the fixture override provider crate (issue #58): the
// version no built-in kernel32 and no v1 fixture provider answers.
#define OVERRIDE_VERSION 0x21322221u

// The module DLL's export, called through the address `GetProcAddress`
// hands back: it returns the answer sitting in that image's own import
// table, which the loader bound while mapping it.
typedef unsigned long (*show_version_t)(void);

static show_version_t show_module_version(HMODULE module) {
    return (show_version_t)GetProcAddress(module, "show_version");
}

static void print_version_slot(const char *label) {
    puts(GetVersion() == OVERRIDE_VERSION ? "version-slot late"
                                          : "version-slot bound");
}

int main(void) {
    /* The exe's own slot answers the launcher's built-ins: no provider the
     * launcher registered supplies this version. */
    print_version_slot("first");

    /* A module image mapped and bound now — before any late provider
     * registers — so its `GetVersion` slot holds the loader's own answer. */
    HMODULE module = LoadLibraryA("iat_repatch_mod.dll");
    if (module == NULL) {
        puts("module-load-failed");
        return 1;
    }
    show_version_t show_module_version_export = show_module_version(module);
    if (show_module_version_export == NULL) {
        puts("module-export-missing");
        return 1;
    }
    puts(show_module_version_export() == OVERRIDE_VERSION ? "module-version late"
                                                         : "module-version bound");

    /* The provider the launcher never registered: loading the DLL its file
     * answers, and asking that handle for an export, opens the provider
     * library. Its override entry takes kernel32's `GetVersion`, and the
     * re-patch pass rewrites the slots of the images bound above — the exe
     * and the mapped module alike. */
    HMODULE provider = LoadLibraryA("late_provider.dll");
    if (provider == NULL) {
        puts("late-provider-not-staged");
    } else {
        GetProcAddress(provider, "GetVersion");
    }

    /* Both bound images now read the late provider's override. */
    print_version_slot("second");
    puts(show_module_version_export() == OVERRIDE_VERSION ? "module-version late"
                                                        : "module-version bound");
    return 0;
}
