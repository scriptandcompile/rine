# Conformance lane results — 2026-12-26

This is the human-readable listing of what the differential lane (roadmap
R9) says rine fails today: the wine-vs-rine divergences the run caught,
which are baselined, and which are ready to retire. It is a snapshot, not
a live artifact — regenerate it with:

```sh
./conformance/build.sh
RINE_CONFORMANCE_REPORT=$PWD/target/conformance/report.json \
    cargo test -p rine --test conformance -- --nocapture
```

Snapshot taken at issue #111's ntdll thread rows and
`GetCurrentThreadStackLimits` (on top of #107 through #110), wine-11.0,
both arches built (the x64 guests ride the CLI process seam, the x86
guests the helper runtime). Report format `conformance-report-v4`.

The lane's own verdict was **green**: every divergence the run caught is
baselined in `baseline/divergences.txt`, so no case failed the lane
outright. Everything below is a case where wine and rine *still disagree*
— the coverage work R9's next steps steer by, opened as issue #104
(R9h).

## Cases that agree clean

- `probe` — identical on both arches (wine exit 0, rine exit 0).
- `engine_answer` exit codes, `wine_power` exit codes, `wine_thread`
  stdout lines beyond those listed below — as clean as the entries make
  them look.

## Divergences the lane caught (all baselined)

| Case | Arch | Check sites that diverge | wine | rine |
|---|---|---|---|---|
| `engine_answer` | x64, x86 | `stdout/line-2` — `GetTickCount` answers a different clock on each engine | 0 | 0 |
| `fallback_stub` | x64, x86 | `exit` — the fallback-stub run dies at the `terminate` disposition | 0 | 134 |
| `wine_power` | x64, x86 | `stdout/line-2` — the tally line's `%04x:` prefix is the host pid, an environmental value | 0 | 0 |
| `wine_thread` | x64 | `exit`, `stdout/line-1` … `stdout/line-49` | 3 | 38 |
| `wine_thread` | x86 | `exit`, `stdout/line-1` … `stdout/line-92` | 4 | 83 |

The site-by-site list for `wine_thread` stands exactly as written in
`baseline/divergences.txt`; the two captures have drifted apart from
line 1 on, so every numbered line through the run's length diverges.
Wine's x86 run prints one more chatter line (line 50, the framework's
tally) and exits 4, not 3, because the cross-build registers the
upstream `#ifdef __i386__` tests (issue #95). Issue #111's ntdll
thread rows and stack-limits pair grew the x86 leg's list to line 92:
the x86 rine run now answers its own framework tally — 311 tests, 83
failures, exit 83 — where the earlier snapshot's run died on a helper
panic before printing it.

## Where the rine runs part wine's captures, and what it costs

- `fallback_stub` — the run calls `gdi32!GetStockObject` through the
  registry's fallback stub with the default `terminate` disposition, so
  rine exits 134 where wine exits clean. The boot-level report names the
  exports the run crossed: `GDI32.dll!GetStockObject` and
  `kernel32.dll!GetDateFormatA` carry `stubbed` tags — those two are the
  coverage picks this case puts on the table.
- `wine_thread` — since issue #110's affinity validation the captures no
  longer name the `SetThreadAffinityMask` bad-argument pass-through at
  `thread.c:891`, and neither rine run dies at `thread.c:902` anymore.
  Wine-11.0 answers the `thread.c:894` all-ones "all processors" flag
  with `ERROR_INVALID_PARAMETER` too — how its `broken()` arm reads.
  Rine now matches. The port's `retMask == processMask` gate at
  `thread.c:898` keeps both engines out of the `NtSetInformationThread`
  block whose NULL call killed the guest, and since issue #111 the
  ntdll thread-family rows the port pulls by `GetProcAddress` answer
  beside it: the `NtSetInformationThread` and `NtQueryInformationThread`
  pair carry the handle to the thread row it names — the
  `GetCurrentThread` pseudo-handle through the host thread id stamped
  on the row — the affinity-mask class lands its mask on the row's
  processor affinity record behind the same process-mask gate, and the
  `RtlGetThreadErrorMode` and vectored-handler rows answer their partial
  shapes. Kernel32 `GetCurrentThreadStackLimits` answers the stack
  window the asked-for thread's fake TEB names.
  - On x64 the rine run completes the port and exits on its framework
    tally: 38, where wine's 822-check run exits 3. Its capture names
    failures wine doesn't — `GetThreadContext` flag checks at
    `thread.c:2092`/`:2096`/`:2097`, `GetCurrentActCtx` rows at
    `thread.c:2174`/`:2175`, `:310`, `:311` and the wrong thread-context
    answer at `thread.c:2185`, `DeactivateActCtx` at `thread.c:2225`,
    and the thread-pool skip at `thread.c:2243`. The `exit` entry waits
    on the framework tallies agreeing, no longer on the ntdll rows.
  - On x86 the rine run reaches that tally too: 311 tests, 83 failures,
    exit 83 — the port's `#ifdef __i386__` and threading regions all
    run, and the helper runtime's fake-TEB install now pins a fixed
    kernel `set_thread_area` slot, so the port's nested guest threads
    stop exhausting the kernel's per-process slots and the helper stops
    panicking mid-capture (issue #111; the older snapshots' panic
    narrative retires with this line). Its capture names the deeper
    x86-only failures wine doesn't print: the
    `GetThreadContext`/`GetThreadSelectorEntry` context-triple failures
    that ride those stubbed rows at `thread.c:1164` through
    `thread.c:1330` — including the debug-register `Dr0` rows at
    `thread.c:1236`/`:1237` — the segment and selector expectations at
    `thread.c:2056` through `thread.c:2097`, the TlsGetValue threading
    failures at `thread.c:1648` through `thread.c:1724` and the
    inheritance failure at `thread.c:1609`, the active-context rows at
    `thread.c:2174` through `thread.c:2225` and `:310`/`:311`, and the
    run's own tally line. The `exit` entry stands because the two
    engines' tallies disagree on the failure count — wine's run parts
    early lines and exits 4 where rine's failures count 83.
  The captures no longer name the TLS
  bad-argument failure: no `thread.c:493` or `thread.c:494` row reaches
  either capture. `TlsFree` answers an already-freed or never-allocated
  index `FALSE`, and the failed free now sets `ERROR_INVALID_PARAMETER`,
  so the port's `0xCAFEF00D` sentinel stops surviving `thread.c:494`
  (issue #109). A successful free leaves the last-error value alone. The
  captures no longer name the priority pair's failures: no
  `thread.c:690` through `thread.c:748`
  rows reach either capture, because the pair now validates its
  arguments — `SetThreadPriority` answers `FALSE` with
  `ERROR_INVALID_PARAMETER` for a priority outside the documented set
  and leaves the row's stored priority alone, `GetThreadPriority`
  answers the priority stored on the thread row, and a handle naming no
  thread row answers `THREAD_PRIORITY_ERROR_RETURN` or `FALSE` with
  `ERROR_INVALID_HANDLE` (issue #108). The captures no longer name the
  failures of the suspension family: no `thread.c:527`, `:528`, `:533`,
  `:536`, `:578`, `:591`, `:594`, `:603`, `:636` or `:812` rows reach
  either capture, because a `CREATE_SUSPENDED` thread now waits out its
  start gate until the resume landing its suspend count to zero releases
  it, the pair counts the row and answers the count it found before it
  moved, a
  thread that suspends its current thread parks in the call until that
  resume, and `TerminateThread` lands the exit code and signals the
  row's wait rows at the call (issue #107). The earlier snapshots'
  `thread.c:480` id failures are gone (issue #105), and the x86 leg
  crosses `stubbed`-tagged `GetThreadContext`, `GetThreadSelectorEntry`,
  `SetThreadContext`, `_isnan`, `_clearfp` rows, while the
  `setvbuf`/`fflush` rows it crosses now carry `partial` tags
  (issue #106). Issue #104 (R9h) carries the ordering of the
  coverage picks these sites name; the `exit` entry waits on the
  framework tallies agreeing and the deep-failure coverage picks above.
- The interleaved line fragments earlier snapshots showed on the rine
  side (`thread.c:536` on x64, `thread.c:594`/`thread.c:603` bleeding
  into one another on x86) are gone: the msvcrt shim no longer hands
  `_IONBF` to the host libc's `FILE` (issue #106), so every guest
  `printf` reaches the capture as one write and no line is split across
  writes, and issue #107 removed the suspension failure lines those
  fragments stood on. Every remaining `wine_thread` divergence is now a
  content divergence, not an interleaving one.

## Baseline entries ready to retire

- x64: `wine_thread:stdout/line-50` … `stdout/line-92` — this snapshot's
  x64 run stopped diverging at those sites only because its captures end
  before them: the x64 rine capture ends at line 48, the x64 wine
  reference at line 49 (the reference's own test count varies, 822 where
  an earlier snapshot's reference ran 876); **do not cut**, because the
  x86 run lists every one of them, and the newest 25 entries
  (issue #111, `line-68` … `line-92`) record where that run now walks
  through its own tally.
- x86: none.

No baseline entry was unobserved (no case that never ran), and no
divergence went unbaselined.

## Raw artifacts

The lane kept per-case capture dirs and the machine report beside each
other at `target/conformance/` (`report.json`, format
`conformance-report-v4`: per-case arch, both exit codes, divergence keys
with maturity-tagged `crosses` lists, trace rows, capture paths). The
captures are wiped between runs; this file is the only committed part.
