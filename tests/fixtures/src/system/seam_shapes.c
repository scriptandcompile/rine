// Issue #39: exports spelled on a named seam cross the recording wrapper.
// The guest only ever sees its own calling convention: the wrapper builds
// the seam parameter from its scalar slot and widens the seam return back
// out. The fixture prints each observed answer so the api-call lane can
// compare the guest's value with the event's widened one. Plain puts
// keeps the fixture inside implemented imports only: no printf, whose
// imports rine leaves unimplemented.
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

int main(void) {
    puts(wait_pseudo_handle() == 0 ? "seam_wait: ok" : "FAIL: seam_wait");
    puts(std_handle_roundtrip() == 0 ? "seam_std_handle: ok"
                                     : "FAIL: seam_std_handle");
    return 0;
}
