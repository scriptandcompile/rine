// The guest's own call sites promise only 4-byte stack alignment: Windows
// x86-32 says so, and MSVC-built guests keep an odd number of dwords above
// a call. rine's host side is compiled for the SysV i386 promise of
// 16-byte alignment; a partial kernel32 export reached from such a call
// site walks a misaligned host frame into a faulting aligned SSE spill
// (the Windows 95 notepad run died the same way inside LocalAlloc).
//
// The x86 lane calls LocalAlloc and LocalFree through hand-built frames
// that reserve a chosen number of dwords below the entry, walking every
// 4-byte residue the guest's own compiler can leave the host wrapper at.
// The x64 lane's ABI pins the stack to 16 bytes, so its half exercises
// the same exports from naturally aligned frames only.

#include <windows.h>
#include "rine_test.h"

#ifdef _WIN64
static void *misaligned_local_alloc(unsigned flags, size_t bytes,
                                    unsigned reserve) {
    (void)reserve;
    return LocalAlloc(flags, bytes);
}
static void *misaligned_local_free(void *block, unsigned reserve) {
    (void)reserve;
    return LocalFree(block);
}
#else
// cdecl, hand-rolled frames: the frame reserves a runtime-chosen number of
// bytes (a multiple of 4) below the entry, so the host wrapper runs at
// that stack residue. The callee cleans its arguments; the reserved bytes
// unwind with the same `add`.
__attribute__((naked)) static void *misaligned_call2(unsigned flags,
                                                     unsigned bytes,
                                                     unsigned reserve,
                                                     void *fn) {
    __asm__ __volatile__("push %ebp\n\t"
                         "mov  %esp, %ebp\n\t"
                         "mov  16(%ebp), %ecx\n\t"
                         "sub  %ecx, %esp\n\t"
                         "pushl 12(%ebp)\n\t"
                         "pushl 8(%ebp)\n\t"
                         "mov  20(%ebp), %eax\n\t"
                         "call *%eax\n\t"
                         "mov  16(%ebp), %ecx\n\t"
                         "add  %ecx, %esp\n\t"
                         "pop  %ebp\n\t"
                         "ret");
}
__attribute__((naked)) static void *misaligned_call1(void *block,
                                                     unsigned reserve,
                                                     void *fn) {
    __asm__ __volatile__("push %ebp\n\t"
                         "mov  %esp, %ebp\n\t"
                         "mov  12(%ebp), %ecx\n\t"
                         "sub  %ecx, %esp\n\t"
                         "pushl 8(%ebp)\n\t"
                         "mov  16(%ebp), %eax\n\t"
                         "call *%eax\n\t"
                         "mov  12(%ebp), %ecx\n\t"
                         "add  %ecx, %esp\n\t"
                         "pop  %ebp\n\t"
                         "ret");
}
static void *misaligned_local_alloc(unsigned flags, size_t bytes,
                                    unsigned reserve) {
    return misaligned_call2(flags, (unsigned)bytes, reserve,
                            (void *)LocalAlloc);
}
static void *misaligned_local_free(void *block, unsigned reserve) {
    return misaligned_call1(block, reserve, (void *)LocalFree);
}
#endif

// One alloc/free pair per stack residue a 4-aligned call site leaves the
// wrapper at: the row keeps its blocks live while the next residue writes
// through the last one's.
static int local_alloc_from_misaligned_sites(void) {
    struct {
        void *block;
        unsigned reserve;
    } row[8];
    static const unsigned reserves[8] = {12, 16, 20, 24, 28, 32, 40, 44};
    for (int i = 0; i < 8; i++) {
        row[i].reserve = reserves[i];
        row[i].block = misaligned_local_alloc(0, 64, reserves[i]);
        if (row[i].block == NULL) {
            puts("FAIL: LocalAlloc at the call-site residue");
            return 1;
        }
        if (i > 0)
            for (int j = 0; j < 64; j++)
                ((char *)row[i - 1].block)[j] = (char)(i + j);
    }
    for (int i = 1; i < 8; i++) {
        for (int j = 0; j < 64; j++)
            if ((unsigned char)((char *)row[i - 1].block)[j] !=
                (unsigned char)(i + j)) {
                puts("FAIL: the block a misaligned call site wrote");
                return 1;
            }
        // The block is only released after its contents were read back:
        // reading freed memory would let a reused chunk report a false failure.
        if (misaligned_local_free(row[i - 1].block, row[i - 1].reserve) !=
            NULL) {
            puts("FAIL: LocalFree at the call-site residue");
            return 1;
        }
    }
    if (misaligned_local_free(row[7].block, row[7].reserve) != NULL) {
        puts("FAIL: LocalFree at the call-site residue");
        return 1;
    }
    return 0;
}

// The record the heap keeps under the same shapes: every block survives
// the row, plain calls read it back.
static int local_round_trip_under_misalignment(void) {
    for (unsigned reserve = 8; reserve <= 44; reserve += 4) {
        void *block = misaligned_local_alloc(0, 16, reserve);
        if (block == NULL) {
            puts("FAIL: LocalAlloc round trip");
            return 1;
        }
        ((char *)block)[0] = (char)reserve;
        if (((char *)block)[0] != (char)reserve) {
            puts("FAIL: the block a round trip wrote");
            return 1;
        }
        if (misaligned_local_free(block, reserve) != NULL) {
            puts("FAIL: LocalFree round trip");
            return 1;
        }
    }
    return 0;
}

int main(void) {
    if (local_alloc_from_misaligned_sites())
        return 1;
    puts("local_alloc_from_misaligned_sites: ok");
    if (local_round_trip_under_misalignment())
        return 1;
    puts("local_round_trip_under_misalignment: ok");
    return 0;
}
