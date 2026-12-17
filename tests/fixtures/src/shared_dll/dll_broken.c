// Loader-family fixture (issue #16): a DLL statically importing
// dll_ghost.dll, a DLL no build produces. The zero-flag load fails with
// ERROR_MOD_NOT_FOUND before the image reaches the module table, and the
// mapping is dropped rather than left half-bound.
extern int __cdecl dll_ghost(int n);

int __cdecl dll_broken(void) {
    return dll_ghost(1);
}
