// issue #22: the loader binds the delay-import directory the build appends
// to this exe before the entry point runs. The patch script
// (patch_delay_directory.py) appends the directory to the image, naming two
// DLLs: kernel32.dll, which
// rine implements, and delay_lib.dll, which ships beside the exe but rine
// does not implement. GNU ld has no delay-import support, so the whole
// directory, the lookup tables, and the function-pointer slots are built by
// hand in the patch script, and the guest reads them from the image at the
// RVA the data directory names.
//
// Every delay IAT slot arrives null at the entry point: the loader is the
// only writer, and it runs before the entry. The fixture reads the slots
// here, at what is the entry's first read of them, so a slot holding a
// function address means the loader bound the directory before entry.

#include <stdint.h>
#include <stdio.h>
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

typedef DWORD (*get_process_id_t)(void);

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

    // The directory the data directory names: two descriptors, both DLLs
    // read from the image, and a zero terminator after them.
    int directory_ok = delay_dir->VirtualAddress != 0 && delay_dir->Size >= 3 * sizeof(delay_descriptor) &&
                       strcmp(delay_dll_name(base, &descriptors[0]), "kernel32.dll") == 0 &&
                       strcmp(delay_dll_name(base, &descriptors[1]), "delay_lib.dll") == 0 &&
                       descriptors[2].attributes == 0 && descriptors[2].ilt_rva == 0 &&
                       descriptors[2].iat_rva == 0;
    puts(directory_ok ? "delay_directory_names_dlls: ok"
                      : "delay_directory_names_dlls: FAILED");

    // Every delay IAT slot the loader wrote before this entry point read
    // it: the slots arrive null, and only the loader's load-time
    // resolution, which runs before the entry, turns them into function
    // addresses.
    int bound = delay_slot(base, &descriptors[0], 0) != 0 &&
                delay_slot(base, &descriptors[0], 1) != 0 &&
                delay_slot(base, &descriptors[1], 0) != 0;
    puts(bound ? "delay_iat_bound_before_entry: ok"
               : "delay_iat_bound_before_entry: FAILED");

    // The first calls into delay-load exports work: kernel32.dll's slots
    // were resolved by name and by ordinal number, and both answer the same
    // process id the ordinary kernel32 import answers.
    get_process_id_t by_name = (get_process_id_t)delay_slot(base, &descriptors[0], 0);
    get_process_id_t by_number = (get_process_id_t)delay_slot(base, &descriptors[0], 1);
    int calls_ok = by_name() != 0 && by_name() == by_number() &&
                   by_name() == GetCurrentProcessId();
    puts(calls_ok ? "delay_implemented_call: ok" : "delay_implemented_call: FAILED");

    // delay_lib.dll rine does not implement gets stubbed resolution, not a
    // bare warning: the slot holds an address by entry. The guest never
    // calls through it: rine reports that unimplemented import in the
    // resolution summary, and its stub aborts the process when called.
    int stubbed = delay_slot(base, &descriptors[1], 0) != 0;
    puts(stubbed ? "delay_unimplemented_dll_stubbed: ok"
                 : "delay_unimplemented_dll_stubbed: FAILED");

    return (directory_ok && bound && calls_ok && stubbed) ? 0 : 1;
}
