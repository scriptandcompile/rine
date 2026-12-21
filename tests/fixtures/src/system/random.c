/* Issue #55: the [determinism] seed drives the random values the msvcrt
 * runtime hands out. The fixture prints the stream its config seed starts
 * through kernel32 WriteFile, never CRT stdio (the clock fixture's
 * lesson): two runs under one seed answer byte-identically, and the
 * pair after its own srand answers equal whatever the config seed was.
 */
#include <stdlib.h>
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
    char line[80];
    char *end = line;
    for (const char *p = marker; *p; p++)
        *end++ = *p;
    end = put_decimal(value, end);
    *end = 0;
    write_all(line);
}

int main(void) {
    /* The first three answers of the stream the config seed started. */
    int first = rand();
    int second = rand();
    int third = rand();

    /* The guest's own srand restarts the stream from the guest's seed,
     * so the pair after it answers equal whatever the config seed was. */
    srand(4242);
    int seeded_once = rand();
    srand(4242);
    int seeded_twice = rand();

    print_value("rand_first=", (unsigned long long)first);
    print_value("rand_second=", (unsigned long long)second);
    print_value("rand_third=", (unsigned long long)third);
    print_value("rand_srand=", (unsigned long long)seeded_once);

    if (seeded_once == seeded_twice)
        write_all("rand_reseed: ok\n");
    else
        write_all("FAIL: rand_reseed\n");

    write_all("random: ok\n");
    return 0;
}
