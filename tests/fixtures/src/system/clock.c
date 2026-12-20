// The time exports print their clock values through kernel32 WriteFile,
// never CRT stdio (issue #52): two runs of this fixture under one
// [determinism] clock epoch answer byte-identically on stdout, and the
// clock never answers a read that trails the read before it.
#include <windows.h>

static void write_all(const char *text) {
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    DWORD written;
    WriteFile(out, text, lstrlenA(text), &written, NULL);
}

// Appends one decimal to the buffer's end, returning where it stopped.
static char *put_decimal(unsigned long long value, char *end) {
    char digits[21];
    int n = 0;
    do {
        digits[n++] = (char)('0' + (value % 10));
        value /= 10;
    } while (value);
    while (n)
        *end++ = digits[--n];
    *end++ = '\n';
    return end;
}

// Writes one 64-bit value under its marker.
static void print_value(const char *marker, unsigned long long value) {
    char line[64];
    char *end = line;
    for (const char *p = marker; *p; p++)
        *end++ = *p;
    end = put_decimal(value, end);
    *end = 0;
    write_all(line);
}

int main(void) {
    FILETIME first;
    FILETIME second;
    SYSTEMTIME stamp;
    LARGE_INTEGER counter;

    GetSystemTimeAsFileTime(&first);
    print_value("clock_filetime_low=", first.dwLowDateTime);
    print_value("clock_filetime_high=", first.dwHighDateTime);

    // A second read never precedes the first: the whole 60-bit value,
    // high half first, orders the pair.
    GetSystemTimeAsFileTime(&second);
    write_all(second.dwHighDateTime > first.dwHighDateTime ||
                      (second.dwHighDateTime == first.dwHighDateTime &&
                       second.dwLowDateTime >= first.dwLowDateTime)
                  ? "clock_monotonic: ok\n"
                  : "FAIL: clock_monotonic\n");

    GetSystemTime(&stamp);
    print_value("clock_year=", stamp.wYear);
    print_value("clock_hour=", stamp.wHour);

    print_value("clock_tick=", GetTickCount());
    print_value("clock_tick64=", GetTickCount64());

    QueryPerformanceCounter(&counter);
    print_value("clock_qpc=", (unsigned long long)counter.QuadPart);

    write_all("clock: ok\n");
    return 0;
}
