// issue #32: the disposition a call into the registry's fallback stub obeys
// comes from the config file's runtime section, not from the guest. This
// fixture calls one export rine's kernel32 plugin does not implement,
// `broken_helper`, through a delay IAT slot the build appends by hand
// (patch_delay_directory.py, named for the build script): the loader binds
// the slot with the fallback stub, and the disposition names the outcome of
// a call through it.
//
// Under the default `terminate` the call aborts the run; under `raise` the
// run leaves through rine's exit-code stage, the dev socket having streamed
// a fault record naming kernel32.dll and broken_helper; under `return-zero`
// the call hands back a zero and the run keeps working, which the later
// `GetCurrentProcessId` below proves.
//
// Markers go to stdout through kernel32 `WriteFile`, never CRT stdio: the
// fault lanes leave this run through rine's exit stage without the CRT's
// exit(), a C stream buffer would lose its tail in the harness's pipe, and
// the CRT's flush helpers are imports msvcrt's plugin does not answer.

#include <stdint.h>
#include <string.h>
#include <windows.h>

// The legacy delay-import encoding the patch script builds: the attributes
// field of each descriptor names the DLL string, and the RvaBased bit in it
// stays clear.
typedef struct {
    unsigned int attributes;  // RVA of the null-terminated DLL name string
    unsigned int ilt_rva;     // lookup-table array, null-terminated entries
    unsigned int iat_rva;     // function-pointer slots the loader fills
    unsigned int hmod_rva;    // HMODULE slot, rine leaves zero
    unsigned int module_name_rva;
    unsigned int func_names_rva;
    unsigned int unload_rva;
} delay_descriptor;

typedef int (*broken_helper_t)(void);

// One unbuffered line to the run's own stdout, for the harness to read
// whatever lane ends the run.
static void marker(const char *text) {
    DWORD written;
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    WriteFile(out, (const BYTE *)text, (DWORD)strlen(text), &written, NULL);
}

// The slot width follows the image: 8 bytes on PE32+, 4 on PE32.
static uintptr_t delay_slot(const BYTE *base, const delay_descriptor *d,
                            unsigned index) {
#ifdef _WIN64
    return *(const uintptr_t *)(base + d->iat_rva + index * 8);
#else
    return (uintptr_t)*(const unsigned int *)(base + d->iat_rva + index * 4);
#endif
}

static const char *delay_dll_name(const BYTE *base, const delay_descriptor *d) {
    return (const char *)(base + d->attributes);
}

int main(void) {
    HMODULE image = GetModuleHandle(NULL);
    const BYTE *base = (const BYTE *)image;
#ifdef _WIN64
    const PIMAGE_NT_HEADERS64 nt =
        (PIMAGE_NT_HEADERS64)(base + ((const PIMAGE_DOS_HEADER)image)->e_lfanew);
#else
    const PIMAGE_NT_HEADERS32 nt =
        (PIMAGE_NT_HEADERS32)(base + ((const PIMAGE_DOS_HEADER)image)->e_lfanew);
#endif
    const IMAGE_DATA_DIRECTORY *delay_dir =
        &nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT];
    const delay_descriptor *descriptors =
        (const delay_descriptor *)(base + delay_dir->VirtualAddress);

    // The loader bound the one delay thunk the directory carries:
    // kernel32.dll's missing export holds the registry's fallback stub at
    // the entry point, not a null slot and not a failed load.
    int bound = delay_dir->VirtualAddress != 0 &&
                strcmp(delay_dll_name(base, &descriptors[0]), "kernel32.dll") == 0 &&
                descriptors[1].attributes == 0 &&
                delay_slot(base, &descriptors[0], 0) != 0;
    marker(bound ? "broken_slot_bound: ok\n" : "broken_slot_bound: FAILED\n");
    if (!bound)
        return 1;

    // The call itself obeys the configured disposition: under
    // `terminate` the run aborts here, under `raise` it leaves through
    // rine's exit-code stage, and only `return-zero` returns.
    broken_helper_t broken_helper = (broken_helper_t)delay_slot(base, &descriptors[0], 0);
    marker("calling_broken_helper: ok\n");

    int value = broken_helper();

    // Only `return-zero` gets here: the guest got the zero its
    // disposition promised, and the run keeps working after it: a later
    // ordinary import still answers.
    marker(value == 0 ? "broken_helper_returned:0\n" : "broken_helper_returned:FAILED\n");
    int survives = GetCurrentProcessId() != 0;
    marker(survives ? "run_survives_after_zero: ok\n" : "run_survives_after_zero: FAILED\n");

    return (value == 0 && survives) ? 0 : 1;
}
