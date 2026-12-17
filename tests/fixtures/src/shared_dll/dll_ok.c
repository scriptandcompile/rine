// Loader-family fixture (issue #16): a dependency DLL with no DllMain and
// no trace of its own — when a sibling's import pins it as missing a
// procedure, mapping it stays silent so the failing DLL's error is the
// only observable.
int __cdecl dll_ok(int n) {
    return n;
}
