// Writes and reads a file on a drive-letter path, so the scratch-root test
// can prove the drive root follows RINE_STATE_DIR.
// Tests: CreateFileA, WriteFile, ReadFile, CloseHandle on `C:\...`.
#include <windows.h>
#include <stdio.h>
#include <string.h>

int main(void) {
    HANDLE hFile = CreateFileA(
        "C:\\drive_probe.txt",
        GENERIC_WRITE,
        0,
        NULL,
        CREATE_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
        NULL
    );
    if (hFile == INVALID_HANDLE_VALUE) {
        puts("CreateFile failed");
        return 1;
    }

    const char payload[] = "drive probe";
    DWORD bytes_written;
    BOOL write_result =
        WriteFile(hFile, payload, sizeof(payload) - 1, &bytes_written, NULL);
    CloseHandle(hFile);
    if (!write_result || bytes_written != sizeof(payload) - 1) {
        puts("WriteFile failed");
        return 1;
    }

    HANDLE hRead = CreateFileA(
        "C:\\drive_probe.txt",
        GENERIC_READ,
        0,
        NULL,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
        NULL
    );
    if (hRead == INVALID_HANDLE_VALUE) {
        puts("Read CreateFile failed");
        return 1;
    }

    char read_back[32];
    DWORD bytes_read;
    BOOL read_result = ReadFile(hRead, read_back, sizeof(read_back) - 1, &bytes_read, NULL);
    CloseHandle(hRead);
    if (!read_result || bytes_read != sizeof(payload) - 1) {
        puts("ReadFile failed");
        return 1;
    }
    read_back[bytes_read] = '\0';
    if (strcmp(read_back, payload) != 0) {
        puts("ReadFile read wrong bytes");
        return 1;
    }

    puts("drive write ok");
    return 0;
}
