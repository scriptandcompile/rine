// Issue #39: exports spelled on a named seam cross the recording wrapper.
// The guest only ever sees its own calling convention: the wrapper builds
// the seam parameter from its scalar slot and widens the seam return back
// out. The fixture prints each observed answer so the api-call lane can
// compare the guest's value with the event's widened one. Plain puts
// keeps the fixture inside implemented imports only: no printf, whose
// imports rine leaves unimplemented. Issue #41 rides the same fixture:
// the `LCID` and `LCTYPE` slots of a locale call ride through their
// pub-field seam, and `GetLocalTime` builds through `LPSYSTEMTIME`.
#include <windows.h>
#include <stdio.h>

// Appends `name=NNN` to the message buffer: prefix, decimal, newline.
static char *append_decimal(char *out, char *end, const char *name,
                            unsigned long long value) {
    char digits[20 + 1];
    char *digit = digits + sizeof(digits);
    *digit = '\0';
    if (!value) {
        *--digit = '0';
    }
    while (value) {
        *--digit = (char)('0' + (int)(value % 10));
        value /= 10;
    }
    while (*name && out < end) {
        *out++ = *name++;
    }
    while (digit < digits + sizeof(digits) && out < end) {
        *out++ = *digit++;
    }
    return out;
}

// A pseudo current-process handle: rine's handle table knows no -1 entry,
// so the wait lands WAIT_FAILED. Whatever the answer, the slot rides in
// full width and the u32 answer rides widened.
static int wait_pseudo_handle(void) {
    DWORD result = WaitForSingleObject((HANDLE)(intptr_t)-1, 0);
    char message[64] = "seam_wait_ret=";
    char *out = message + sizeof("seam_wait_ret=") - 1;
    append_decimal(out, message + sizeof(message) - 1, "", result);
    puts(message);
    return 0;
}

// The HANDLE return rides out through the wrapper's as_raw widening: the
// guest reads the same handle the plugin returned. Printed unsigned so
// the lane compares the same bits the event carries.
static int std_handle_roundtrip(void) {
    HANDLE handle = GetStdHandle(STD_OUTPUT_HANDLE);
    char message[64] = "seam_std_ret=";
    char *out = message + sizeof("seam_std_ret=") - 1;
    append_decimal(out, message + sizeof(message) - 1, "",
                   (unsigned long long)(UINT_PTR)handle);
    puts(message);
    return 0;
}

// Issue #41: the stubbed GetDateFormatA crosses the `LCID` pub-field
// seam, and `GetLocalTime` builds its parameter through `LPSYSTEMTIME`.
// The fixture does not inspect the date: the lane inspects the slots the
// event carries. The stub answers zero, and the u32 answer rides back
// out widened.
static int locale_date_format(void) {
    SYSTEMTIME stamp;
    char buffer[24];
    GetLocalTime(&stamp);
    int formatted = GetDateFormatA(0x00000409, 0, &stamp, NULL, buffer,
                                   sizeof(buffer));
    char message[64] = "seam_fmt_ret=";
    char *out = message + sizeof("seam_fmt_ret=") - 1;
    append_decimal(out, message + sizeof(message) - 1, "",
                   (unsigned long long)formatted);
    puts(message);
    return 0;
}

// The partial GetLocaleInfoA crosses the `LCTYPE` pub-field seam beside
// the `LPSTR` string seam: the guest's buffer rides the slot, and the
// i32 answer the guest read rides back out widened.
static int locale_info_measure(void) {
    char buffer[8];
    int written = GetLocaleInfoA(0x00000409, 0, buffer, sizeof(buffer));
    char message[64] = "seam_lci_ret=";
    char *out = message + sizeof("seam_lci_ret=") - 1;
    append_decimal(out, message + sizeof(message) - 1, "",
                   (unsigned long long)written);
    puts(message);
    return 0;
}

int main(void) {
    puts(wait_pseudo_handle() == 0 ? "seam_wait: ok" : "FAIL: seam_wait");
    puts(std_handle_roundtrip() == 0 ? "seam_std_handle: ok"
                                     : "FAIL: seam_std_handle");
    puts(locale_date_format() == 0 ? "seam_date: ok" : "FAIL: seam_date");
    puts(locale_info_measure() == 0 ? "seam_lci: ok" : "FAIL: seam_lci");
    return 0;
}
