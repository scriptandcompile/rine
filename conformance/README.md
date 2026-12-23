# conformance — the differential lane's harness

What the differential lane runs its cases on (issues #81, #82, roadmap
R9a-R9b): case sources that a MinGW cross-build turns into x64 guest EXEs,
each one binary run under **wine** as the reference capture and under
**rine** through the CLI process seam. The runner itself is the
`conformance` integration test target of the rine package
(`crates/rine/tests/conformance.rs`); this directory carries only what the
runner reads.

## Building the cases

```sh
./conformance/build.sh          # needs x86_64-w64-mingw32-gcc
```

Each `conformance/cases/*.c` becomes one
`conformance/bin/x64/<name>.exe`, and so does the vendored Wine case
`conformance/wine/thread.c` (`wine_thread.exe`). The lane **skips** when
the binaries were never built or when `wine` is absent from `PATH` — the
optional-prerequisite skip the x86 helper lane already tells.

## Running the lane

```sh
cargo test -p rine --test conformance -- --nocapture
```

The lane names each case, both engines' answers, and any diff lines. The
machine-readable report and the raw captures kept beside it (issue #84)
are the `RINE_CONFORMANCE_REPORT` knob's own artifacts: the env var names
the report file's path verbatim, and the lane writes the report there,
with each case entry carrying both engines' exit codes, the capture paths,
the normalized diff lines, and the run's `ApiCall` trace rows with the
wrappers' maturity tags beside the fallback-stub bindings.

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
`ready to retire` in the summary for the next person to cut. An entry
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
  stamps an `ApiCall` row with the `stubbed` maturity tag, then calls a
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

## The vendored Wine case

`conformance/wine/` carries the one non-synthetic case (issue #83, roadmap
R9c): Wine's `dlls/kernel32/tests/thread.c` beside the `wine/test.h` test
framework it builds against. The case is vendored from a pinned upstream
tag, under a license audit recorded **before** the bytes landed; the
provenance README and the compile guards and trims the MinGW cross-build
needs live beside the sources. The vendored header's `STANDALONE`
machinery (`START_TEST`, `ok()`, `broken()`, `todo_wine`, `win_skip`)
drives the ported case, so the case's output lines are the framework's
own and read identically on both engines. The lane passes the registered
test name `thread` to both engines as a guest argument, and the port's
first divergences ride the baseline like any other case's. The x86 run
through the rine32 helper is a later slice of R9.
