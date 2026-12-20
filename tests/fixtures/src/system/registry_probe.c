// Reports whether a run inherits registry state from an earlier run.
// The probe reads its marker value before writing one, so a second run of
// this guest either sees the first run's value (state persists) or reports
// it absent (a hermetic run, issue #50, inherits nothing).
#include <windows.h>
#include "rine_test.h"

#define PROBE_KEY    "Software\\RineProbe"
#define PROBE_VALUE  "Marker"
#define PROBE_MARKER 0x5257

int main(void) {
    HKEY probe;
    DWORD disposition = 0;
    LONG rc = RegCreateKeyExA(HKEY_CURRENT_USER, PROBE_KEY, 0, NULL, 0,
                              KEY_ALL_ACCESS, NULL, &probe, &disposition);
    if (rc != ERROR_SUCCESS) {
        puts("probe: key failed");
        return 1;
    }

    // Does an earlier run leave a marker behind?
    DWORD marker = 0;
    DWORD type = 0;
    DWORD size = sizeof(marker);
    rc = RegQueryValueExA(probe, PROBE_VALUE, NULL, &type, (LPBYTE)&marker,
                          &size);
    if (rc != ERROR_SUCCESS) {
        puts("marker: absent");
    } else if (marker == PROBE_MARKER) {
        puts("marker: seen");
    } else {
        puts("marker: bogus");
    }

    // Write the marker for the run that inherits it, if state persists.
    marker = PROBE_MARKER;
    rc = RegSetValueExA(probe, PROBE_VALUE, 0, REG_DWORD,
                        (const BYTE *)&marker, sizeof(marker));
    if (rc != ERROR_SUCCESS) {
        puts("probe: set failed");
        return 1;
    }
    RegCloseKey(probe);
    return 0;
}
