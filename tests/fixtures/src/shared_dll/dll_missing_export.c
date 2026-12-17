// Loader-family fixture (issue #16): a DLL statically importing
// dll_ok_bad from dll_ok.dll — a dependency whose DLL the loader maps,
// but whose export table lacks the procedure. The zero-flag load fails
// with ERROR_PROC_NOT_FOUND, and this image never enters the module table.
extern int __cdecl dll_ok_bad(int n);

int __cdecl dll_missing_export(void) {
    return dll_ok_bad(1);
}
