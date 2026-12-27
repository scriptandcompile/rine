# conformance — the differential lane's harness

What the differential lane runs its cases on (issues #81, #82, roadmap
R9a-R9b; issue #95, roadmap R9e, for the x86 leg): case sources that a
MinGW cross-build turns into guest EXEs **under both arches**. Every
binary runs under **wine** as the reference capture and under **rine**
as the comparison: the x64 guests through the CLI process seam, the x86
guests through the **helper runtime**. The runner itself is the
`conformance` integration test target of the rine package
(`crates/rine/tests/conformance.rs`); this directory carries only what
the runner reads.

## Building the cases

```sh
./conformance/build.sh          # needs x86_64-w64-mingw32-gcc,
                                # and i686-w64-mingw32-gcc for the x86 leg
```

Each `conformance/cases/*.c` becomes one `conformance/bin/x64/<name>.exe`
and one `conformance/bin/x86/<name>.exe`, and so do the vendored Wine
cases `conformance/wine/thread.c` (`wine_thread.exe`) and
`conformance/wine/power.c` (`wine_power.exe`). The lane **skips**
when the binaries were never built or when `wine` is absent from `PATH`
— the optional-prerequisite skip the x86 helper lane already tells. The
x86 cases skip without the i686 cross-compiler — the build script warns
— and the same way without the staged helper runtime that
`scripts/build-rine.sh` builds.

## Running the lane

```sh
cargo test -p rine --test conformance -- --nocapture
```

The lane names each case, both engines' answers, and any diff lines. The
machine-readable report and the raw captures kept beside it (issue #84)
are the `RINE_CONFORMANCE_REPORT` knob's own artifacts: the env var names
the report file's path verbatim, and the lane writes the report there.
Each case entry carries the arch the built guest rode, both engines'
exit codes, the capture paths, and the normalized diff lines — plus the
run's `ApiCall` trace rows, with the wrappers' maturity tags beside the
fallback-stub bindings. An x86 entry's rows read the helper runtime's
follow-up stream, the pattern the x86 recording lane pinned (issue #69).

```sh
RINE_CONFORMANCE_REPORT=$PWD/target/conformance/report.json \
    cargo test -p rine --test conformance
```

Without the knob no report file is written and the human summary stands
alone.

## The baseline of known divergences

`baseline/divergences.txt` lists every known divergence, one per line,
keyed by **case and check site** — never by raw output text, so a wine
upgrade keeps the entries matching and does not reclassify them. A check
site spells `exit` for the exit-code pass or `stdout/line-N` for the
stdout pass; the file's shape is documented in its header.

A divergence the baseline names is reported (`baselined` in the summary)
but passes the lane. An unbaselined divergence fails it with a message
naming the case and the check site; the boot-level report line names the
exports the run crossed, maturity tags read from the run's `ApiCall` rows
and the loader's import-resolution rows — a `stubbed` tag points the
coverage pick at the API rine answers through the fallback stub. The
baseline is meant to retire: drop an entry for a check site that still
diverges and the lane fails, so coverage progress shows as a shrinking
list, and an entry whose divergence has gone reports itself
`ready to retire` in the summary for the next person to cut. The
summary reports those rows per arch (issue #95): a row counts for the
arch whose run stopped diverging at that entry, never the other's. Cut
an entry only once no arch lists it. An entry
naming a case that never ran reports itself beside it — a typo or a
gone case cannot hide as ready to retire, because no run answered
those sites at all.

Two synthetic cases pin the classification without depending on any
particular wine build or rine coverage state:

- `engine_answer.c` prints an engine-dependent answer (`GetTickCount`'s
  millisecond count) at a fixed stdout line. Its answer key is `answer:`,
  deliberately outside the collapse keys `keyed_collapse` knows, so the
  number reaches the diff. If you add an `answer:` spelling to the
  collapse pass, the line stops diverging and the baseline entry retires.
- `fallback_stub.c` crosses a registered kernel32 export whose wrapper
  stamps an `ApiCall` row with the `partial` maturity tag (issue #113
  promoted `GetDateFormatA` off `stubbed`), then calls a
  gdi32 export whose ordinary import the run's **own config file** places
  on the registry's fallback stub: the lane runs this case with
  `--config` and `[dll] force_stub = ["gdi32.dll"]`, the documented
  exception to "Fail loudly at import time" in `docs/standards.md`. The
  default `terminate` disposition boots the rine side at exit 134 while
  wine's guest exits clean; the lane stages the config (and the
  run-record destinations a flag config requires) beside the case's
  captures, and names the config in the report's `captures` rows beside
  the report itself.

## Writing a case

A case must run unchanged under both engines:

- `puts`, never `printf` — MinGW's printf drags unimplemented CRT imports
  into the import table (the fixture standard; `tests/fixtures/src/rine_test.h`
  carries the output helpers the build script's include path supplies).
- Prefer answers that pin the same answer on both engines, and leave
  id-, clock-, and pointer-shaped answers to the normalization pass — that
  pass collapses them before the diff, so a case that diverges on them stays
  green: fix your divergence on the stable lines first. If you mean to
  diverge, pick an answer key the collapse pass does not know.
- Exit with the process exit code the engines should agree on — unless
  you mean to diverge at the boot level, where the rine side leaves
  through a crash path the CRT never flushes: print your markers through
  kernel32 `WriteFile` before the crashing call, not CRT stdio, or the
  captures diverge on stdout beside the exit code.
- A case that diverges on purpose needs a baseline entry beside it: without
  one the lane fails. Cut an entry only once the divergence is gone.

## The vendored Wine cases

`conformance/wine/` carries the non-synthetic cases (issue #83, roadmap
R9c, then issue #97, roadmap R9g): Wine's
`dlls/kernel32/tests/{thread,power}.c` beside the `wine/test.h` test
framework they both build against. Each case is vendored from a pinned
upstream tag, under a license audit recorded **before** its bytes
landed; the provenance README and the compile guards and trims the MinGW
cross-build needs live beside the sources. The vendored header's
`STANDALONE` machinery (`START_TEST`, `ok()`, `broken()`, `todo_wine`,
`win_skip`) drives the ported cases, so the cases' output lines are the
framework's own and read identically on both engines. The lane passes
each registered test name (`thread`, `power`) to both engines as a guest
argument, and each port's first divergences ride the baseline like any
other case's. The x86 cross-build (issue #95) compiles the thread port's
upstream `#ifdef __i386__` block too, so wine's x86 run of that case
prints one more chatter line and exits 4 rather than 3; the extra line's
baseline entry rides beside the others. The x86 entry's `ApiCall` rows
read the helper runtime's follow-up stream.

The power port is the lane's first case that **lands cleanly under
rine**: once kernel32 answered `GetSystemPowerStatus` — the one import
the case needed beyond what thread already bound — its five checks run
and agree on both engines, which read the same host's power-supply
class. The case's only baseline entry is the framework's tally line,
whose `%04x:` prefix is each engine's own process id.
