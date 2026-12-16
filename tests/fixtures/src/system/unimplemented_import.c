// C integration fixture for a failed import resolution.
// GetSystemFirmwareTable is a kernel32 export rine declares but never
// implements, so import resolution fails before the entry point runs. The
// marker proves the guest still reached entry, which the failed-run record
// test must never see.

#include <windows.h>

int main(void) {
    char buf[4];
    return (int)GetSystemFirmwareTable(0x52534d42 /* 'RSMB' */, 0, buf, sizeof(buf));
}
