// Writes and reads back a file on three guest paths, so a test can prove
// each one lands where the run's filesystem section says:
//   D:\ mapped drive      E:\ mapped drive whose host path is non-ASCII
//   F:\ unmapped drive, falling back to the config's `default_root`.
// Tests: CreateFileA, WriteFile, ReadFile, CloseHandle (issue #51).
#include <windows.h>
#include <stdio.h>
#include <string.h>

// Writes `payload` to `path` and reads it back through the same guest path.
// Returns the number of failures it reports, so main can name the path.
static int write_then_read_back(const char *path, const char *payload) {
    size_t payload_len = strlen(payload);
    HANDLE hFile = CreateFileA(
        path,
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

    DWORD bytes_written;
    BOOL write_result =
        WriteFile(hFile, payload, (DWORD)payload_len, &bytes_written, NULL);
    CloseHandle(hFile);
    if (!write_result || bytes_written != (DWORD)payload_len) {
        puts("WriteFile failed");
        return 1;
    }

    HANDLE hRead = CreateFileA(
        path,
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
    if (!read_result || bytes_read != (DWORD)payload_len) {
        puts("ReadFile failed");
        return 1;
    }
    read_back[bytes_read] = '\0';
    if (strcmp(read_back, payload) != 0) {
        puts("ReadFile read wrong bytes");
        return 1;
    }

    return 0;
}

int main(void) {
    int failures = 0;

    if (write_then_read_back("D:\\mapped_probe.txt", "mapped drive")) {
        puts("the D: mapping refused its guest path");
        failures++;
    }
    if (write_then_read_back("E:\\non_ascii_probe.txt", "non-ascii host")) {
        puts("the E: mapping refused its guest path");
        failures++;
    }
    if (write_then_read_back("F:\\fallback_probe.txt", "default root")) {
        puts("the F: default root refused its guest path");
        failures++;
    }

    if (failures != 0) return 1;

    puts("drive mapping ok");
    return 0;
}
