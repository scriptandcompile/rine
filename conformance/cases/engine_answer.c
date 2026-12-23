// An engine-dependent answer for the differential lane (issue #82, roadmap
// R9b): this case prints one answer the two engines cannot agree on, at a
// fixed line of a three-line capture, so the known-divergence baseline names
// exactly one check site — `stdout/line-2` — for this case. The lane reports
// the divergence and stays green while the baseline covers it, and the entry
// retires the day the engines agree again.
//
// The answer is `GetTickCount`'s millisecond count: rine counts milliseconds
// since the run started, Wine counts them since its emulated boot, so the
// two engines answer with different numbers on every run. The answer is
// deliberately keyed `answer:`, not `tick:`: the normalization pass collapses
// only the probe case's `pid:`/`tid:`/`tick:` spellings, so an answer
// spelled any other way keeps its value through the diff. If a later change
// adds an `answer:` spelling to `keyed_collapse`, this line stops diverging
// and the baseline entry reports itself ready to retire.

#include <windows.h>

#include "rine_test.h"

int main(void)
{
    puts("engine answer start");

    // The diverging line: line 2 of the capture, the check site the
    // baseline entry carries. Unkeyed collapse, so the engines' own numbers
    // reach the diff.
    put_kv_int("answer", (int)GetTickCount());

    puts("engine answer end");
    return 0;
}
