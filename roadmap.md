# rine Roadmap — the oracle track

> **Purpose:** index of open tracks toward one objective: **make rine a
> testing oracle good enough to replace Wine in calxgloss's capture lanes**
> (baseline, reference-app, scenario). API conformance work continues
> underneath, but coverage picks are steered by this roadmap — the loader
> family first, then wherever the differential runner says we diverge.
>
> **Where this comes from:** the calxgloss research corpus
> `docs/research/rine-oracle/` (reviewed at this repo's `da46c32`). Its
> finding: rine's strategic advantage over Wine as a harness is that one
> codegen seam — `rine-dll-build::generate_metadata_code` + `DllRegistry` —
> can serve tracing, hooking, mocking, and provenance at once. The tracks
> below widen that seam before the API list grows past it.
>
> **Rule of this file:** table order = dependency order. A picked-up track
> gets a GitHub issue (`scriptandcompile/rine`) with the design; a done
> track leaves the matrix and this file — its design lives in its closed
> issue, and its decisions land in the code and the glossary.

## The wire contract we must honor

calxgloss drives its emulator through a narrow contract, pinned in
`crates/pipeline/calxgloss-testgen/src/wine.rs`. To drop into those lanes
`CALXGLOSS_WINE`-style, rine must:

- answer `--version` with a parseable version string;
- run a cross-compiled `x86_64-pc-windows-gnu` console EXE with piped
  stdio and a controlled env/CWD, and exit with the guest's own exit code —
  including a crash path that exits `133` via the harness's
  `SetUnhandledExceptionFilter` → `TerminateProcess`, with no debugger and
  no GUI;
- keep **stderr free of rine's own logs** (calxgloss scans stderr for the
  harness's `module base = 0x…` line);
- support a host-path drive mapping that tolerates non-ASCII host paths.

The cutover definition-of-done (§Endgame) replays this contract green.

## Status matrix

| # | Track | Area | Blocked by | Next step |
|---|-------|------|-----------|-----------|
| R9 | **Differential conformance runner** — Wine and rine run the same cases; the diffs steer coverage | `crates/rine/tests`, new `conformance/` harness | R2, R3, R4 | the lane's last coverage pick — the `fallback_stub` run crosses `stubbed`-tagged `GetStockObject` and `GetDateFormatA` (#104's thread-port picks landed through #112, and the `wine_thread` baseline cluster retired with them) |

R1–R8 and R10–R11 landed before this file started honoring its rule, and
their closed issues and sub-issues carry their designs; what they decided
lives in the code and `GLOSSARY.md`.

## Ordering rationale

- **R9** makes conformance work self-steering: divergence diffs pick the next
  API targets, and each divergence carries its exact call + maturity tag.
- Coverage picks between R9's slices stay ordered by the lane's own
  reports, not by this file — see `conformance/RESULTS.md`.

## Track briefs

The matrix names the tracks; the briefs carry their designs. Pick up a
track by checking what the code answers today — status lives in the code
and the issues, not in this file.

### R9 — Differential conformance runner

Port a slice of Wine's LGPL conformance tests (kernel32/user32 first); one
runner executes the same cases under Wine **and** rine, diffs the captures,
and files divergences as coverage bugs with the R4 trace attached; replaces
the self-asserting C fixtures over time (`tests/fixtures` currently avoid
APIs rine lacks).

Picked up as #81 (R9a): the differential runner has one synthetic case
running under both engines end to end. `conformance/` carries the case
sources and a MinGW cross-build producing one x64 guest EXE per case; the
`conformance` integration target of the rine package runs each built case
first under `wine` as the reference capture — fresh temporary `WINEPREFIX`,
`WINEDEBUG=-all` — and then through rine's CLI process seam with the
dev-socket capture attached, collapsing pointer-shaped answers, thread and
process ids, and clock-dependent answers before it compares exit codes and
whole stdout captures. Raw captures and the per-case report stay under
`target/conformance/` for filing. The lane skips without `wine` on `PATH`
and without built conformance binaries, the x86-helper skip story. The
vendored Wine kernel32 thread tests and the license audit ahead of them are
the picked-up thread-port ticket's next cases.

Landed as #82 (R9b): the baseline of known divergences,
`conformance/baseline/divergences.txt`, keys every known divergence by case
and check site — never by raw output text, so a wine upgrade keeps the
entries matching. A baselined divergence reports and the lane passes; an
unbaselined one fails it with a message naming the case and the check site,
and the boot-level report line names the exports the run crossed with the
maturity tags read from that run's rows. Two synthetic cases pin the
classification without depending on any Wine coverage state:
`engine_answer` prints an engine-dependent answer at a fixed stdout line,
and `fallback_stub` runs with its own `--config` file forcing `gdi32.dll`
onto the registry's fallback stub, so the default `terminate` disposition
boots the rine side at a different exit code than wine's. Coverage work
retires baseline entries: dropping an entry for a check site that still
diverges fails the lane, so progress shows as a shrinking list.

Landed as #83 (R9c): the first vendored Wine case runs differentially.
`conformance/wine/` carries Wine's `dlls/kernel32/tests/thread.c` beside
the `wine/test.h` framework header it needs, from a pinned upstream tag,
under a per-file license audit recorded before the bytes landed and a
provenance README that also lists every compile guard and trim keeping the
case buildable under the MinGW cross-toolchain. The framework `STANDALONE`
main drives the ported case on both engines — the lane hands each one the
registered test name as a guest argument — and the port's first divergences
land as baseline entries naming case and check site. rine's loader fails
the case's import table at load time, so the rine side answers no stdout
lines while wine's framework prints its test chatter. Entries retire line
by line as the missing imports land.

Landed as #84 (R9d): the divergence report became a machine-readable
file. `RINE_CONFORMANCE_REPORT` names the report's path; with no path
named no report file is written and the human summary stands alone. Beside
the report the lane keeps each case's raw captures, and every case entry
carries both engines' exit codes, the capture paths, the normalized diff
lines, and the run's `ApiCall` trace rows — implemented, partial and
stubbed lanes alike — beside the loader's rows binding imports onto stub
lanes, where the registry counts a config-forced DLL's fallback stub as
the `stubbed` row. The rows speak the baseline's `<case>:<check site>`
keys, so a filed coverage bug and a baseline entry line up on the same
key, and the fallback-stub case names its `--config` file beside the
report that quotes it.

Landed as #96 (R9f): the vendored thread port loads under rine and reaches
`main`. The imports the loader's load-time failure named — kernel32's
threading-shape exports (`CreateRemoteThread`, the `SuspendThread`/
`ResumeThread`/`TerminateThread` family, the actctx pair, the affinity and
priority rows) and msvcrt's CRT-startup, stdio, string and math imports —
resolve to registered exports on the kernel32 plugin and the msvcrt shim's
thunk lane, each kernel32 row stamped with its maturity tag on the
`ApiCall` trace. The case reaches its test only once the run names the
guest's own argv: the session and the x86 helper publish the guest image
path and the trailing arguments as the guest argv, and the CRT's `main`
arrays, the `_wcmdln` cell and the `GetCommandLine*` pair read that row
instead of the host's command line. The baseline entries stand — the two
engines' captures part at the first line, and the report's trace rows
point the next coverage picks at the exports behind each divergence,
including the `GetProcAddress`-on-ntdll rows the port calls without a
guard.

Landed as #97 (R9g): the lane's own report evidence picked the next vendored
port — `dlls/kernel32/tests/power.c` was the candidate whose import table
bound against the registry with a single gap, `GetSystemPowerStatus`. The
port vendors byte-for-byte under the same license audit discipline, and
kernel32 now answers `GetSystemPowerStatus` on both bitnesses from the
host's power-supply class — the same sysfs class the reference engine
reads — so the case's five checks agree line-for-line under both engines,
and the one baseline entry names the framework tally line's per-process pid
prefix. With the export landed, a vendored case loads and runs clean under
rine for the first time.

Open as #104 (R9h): the lane's results, snapshotted in
`conformance/RESULTS.md`, name this slice's coverage work. Three baseline
entries pin engine-dependent or environmental answers and so never retire
(`engine_answer`, `fallback_stub`, `wine_power`); the `wine_thread`
cluster is the coverage work. Rine's runs of the thread port fail the same
check sites on both arches and die at the same place: guest threads never
run their start routine (`thread.c:480`), suspend/resume/terminate never
stop or kill the guest thread they aim at, the priority pair answers
without validating its arguments, the TLS and affinity rows pass bad
arguments through, and the run then dies at `thread.c:902` calling a
`NtSetInformationThread` that `GetProcAddress` on ntdll answers 0 — a
NULL call, exit 139 where wine ends clean. The report's `crosses` rows
name the stubbed exports the same runs cross, and the entries retire in
the order the captures' lines agree again, the exit entry last, after the
ntdll rows land.

Landed as #107 (R9h.3): the `SuspendThread`, `ResumeThread`, and
`TerminateThread` exports act on the guest thread they aim at. A
`CREATE_SUSPENDED` thread waits its start gate until a `ResumeThread`
lands the row's suspend count to zero; the pair counts the row and
answers the count it found before moving it; a thread suspending its
current thread parks in the call until that resume; and
`TerminateThread` lands the exit code, marks the row terminated, and
signals its wait rows at the call. The row's suspension state rides
`ThreadWaitable` as a `ThreadSuspension`, the handle table lends it to
those exports without a held table lock, and a thread-local row names
the host thread's own row so the `GetCurrentThread` pseudo-handle
resolves.
`SuspendThread`, `ResumeThread` and `TerminateThread` move to
`implemented` on both bitnesses; `CreateThread` stays `partial` while it
ignores the security-attributes and stack-size rows. Neither arch's
capture names a failure at the port's suspension sites (`thread.c:527`,
`:528`, `:533`, `:536`, `:578`, `:591`, `:594`, `:603`, `:636`, `:812`)
anymore, and the run still dies at `thread.c:902`: no baseline entry
retired, because the captures part lines further up and every numbered
site through the run's length still diverges.

Landed as #108 (R9h.4): the `GetThreadPriority` and `SetThreadPriority`
exports validate the arguments they answer. The thread row records the
priority the pair lands on it and `GetThreadPriority` answers that back
— `THREAD_PRIORITY_NORMAL` (0) where no call has landed yet;
`SetThreadPriority` accepts `THREAD_PRIORITY_IDLE` (-15), the relative
values -2 through 2, and `THREAD_PRIORITY_TIME_CRITICAL` (15), answers
`FALSE` with `ERROR_INVALID_PARAMETER` for anything else and leaves the
row's priority where it stands, and a handle naming no thread row fails
both calls with `ERROR_INVALID_HANDLE`, the read with
`THREAD_PRIORITY_ERROR_RETURN` (`0x7FFFFFFF`). The priority rides
`ThreadWaitable` as an `AtomicI32`, the handle table lends it to the
pair without a held table lock, and the `GetCurrentThread`
pseudo-handle answers the priority of the row cell or, where no
`CreateThread` row started the host thread, of a thread-local cell.
Both bitnesses keep the `partial` tag: neither call steers the host
scheduler, only the row's record. Neither arch's capture names a
failure at the port's priority sites (`thread.c:690` through
`thread.c:748`) anymore and the run still dies at `thread.c:902`: no
baseline entry retired, for the same reason as #107 — the captures
part lines further up.

Landed as #109 (R9h.5): the `TlsFree` export sets the error its
bad-argument answer names. A free of an index `TlsAlloc` never handed
out or of an already-freed index answers `FALSE` with
`ERROR_INVALID_PARAMETER`. The failed free overwrites the port's
`0xCAFEF00D` sentinel at `thread.c:494`; a successful free leaves the
last-error value where it stands. Neither arch's capture names a
failure at the port's TLS sites (`thread.c:487` through
`thread.c:494`) anymore and the run still dies at `thread.c:902`: no
baseline entry retired, for the same reason as #107 and #108 — the
captures part lines further up.

Landed as #110 (R9h.6): the `SetThreadAffinityMask` export rejects the
illegal masks a wine-11.0 probe pins down — a zero mask, one bit past
the process affinity mask, and the all-ones "all processors" flag all
answer `0` with `ERROR_INVALID_PARAMETER` on both arches, while a legal
mask answers the previous mask. The flag's answer is the one that
moves: wine fails it too (how the port's `broken()` arm reads), and rine
now matches. The port's `retMask == processMask` gate at
`thread.c:898` keeps both engines out of the `NtSetInformationThread`
block; the `c0000005` death at `thread.c:902` is gone. The x64 rine run
completes the port on a 38-failure tally; the x86 run reaches the
context-triple and TLS threading sites before the helper runtime
panics on `set_thread_area` slot exhaustion. 17 new baseline entries
(`wine_thread:stdout/line-51` … `line-67`) record the x86 run's new
sites; no entry retired, because the captures still part lines
further up.

Landed as #111 (R9h.7): the ntdll thread-family rows the port pulls
from ntdll by `GetProcAddress` answer on both arches — the
`NtSetInformationThread` and `NtQueryInformationThread` pair carry the
handle to the thread row it names (the pseudo-handle through the host
thread id), the affinity-mask class lands its mask on the row's
affinity record behind the same process-mask gate the kernel32 pair
uses, and the `RtlGetThreadErrorMode` and vectored-handler pair answer
their partial shapes. kernel32 `GetCurrentThreadStackLimits` answers
the stack window the asked-for thread's fake TEB names. The x86
helper's fake-TEB install pins a fixed kernel `set_thread_area` slot,
so the port's nested guest threads stop exhausting the kernel's slots
and the helper stops panicking mid-capture. The x64 rine run's capture
lines 50 through 67 agree with wine's again, and the x86 run survives
`thread.c:902` to print its own framework tally (311 tests, 83
failures) — its 25 new baseline entries (`wine_thread:stdout/line-68`
… `line-92`) record the deeper checks it now runs; the `exit` entry
stands, because only the two engines' tallies disagree on the failure
count, not the run's death.

Landed as #112 (R9h.8): the two engines' thread-port captures now agree
line-for-line on both arches, and the whole `wine_thread` baseline cluster
retired. The x64 run answers wine's 802 tests executed / 3 failures and
exit 3, the x86 run 856 / 4 / exit 4, and the rine runs print the port's
`thread.c:1436` todo cluster with its `Silenced 58 todos...` line and the
x86 `wine_server_call` failure line the way wine's runs do — the guest's
`WINETEST_PLATFORM` variable reaches the run through the host-env
allowlist (the issue #68 knob). The rows the engines disagreed on landed:
the context triple (`GetThreadContext`/`SetThreadContext`/
`GetThreadSelectorEntry`) answers a synthesized LDT and a fixed selector
set and the thread's redirect seam rides its resume, the msvcrt math rows
land in both msvcrt shims, TLS slots are process-global with per-thread
values and the reserved slot 0 skipped, every thread starts at the Windows
FPU control word, the activation-context stack is per thread and inherits
across `CreateThread`, `SetThreadIdealProcessor` answers the failure for a
number past the guest's processor space, the `RtlGetThreadErrorMode`/
`RtlSetThreadErrorMode` pair round-trips the kernel32 thread error mode,
the terminated-row `ResumeThread` answer and the Vista "any processor"
affinity flag answer as wine does, and the ntdll wine markers land with
the `todo` tag. The baseline now stands at six engine-environmental
entries (`engine_answer`, `fallback_stub`, `wine_power`), spelled with the
arch slot issue #95 asked for.

## Endgame — definition of done for the oracle objective

The objective is met when calxgloss points `CALXGLOSS_WINE` at a rine
wrapper and, against its existing fixture DLLs and scenario fixtures:

1. the wire contract above replays green (batch verdicts, crash→exit 133,
   clean stderr, `--version` preflight);
2. baseline captures carry rine's run record (P44 on the calxgloss side
   consumes `provenance.json` instead of inferring it);
3. the scenario lane gets its guest process list from R8's session query
   instead of `/proc` preloader sniffing;
4. the proxy-DLL capture lane shrinks: R4's `ApiCall` trace covers what the
   recording proxy exists to record.

Wine stays as the *reference* oracle R9 diffs against — the goal is not to
delete Wine from the picture, but to stop relying on it as the thing we
execute under.
