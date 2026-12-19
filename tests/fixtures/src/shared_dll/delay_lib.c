// The delay_imports fixture's delay-load DLL (issue #22): the exe's
// appended delay-import directory names this DLL beside it, and no rine
// plugin implements the name, so the loader writes the registry's fallback
// stub into the import slot and rine never maps this file.
__declspec(dllexport) int __cdecl delay_answer(void) { return 42; }
