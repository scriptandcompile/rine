# conformance — the differential lane's harness

What the differential lane runs its cases on (issue #81, roadmap R9a):
case sources that a MinGW cross-build turns into x64 guest EXEs, each one
binary run under **wine** as the reference capture and under **rine**
through the CLI process seam. The runner itself is the `conformance`
integration test target of the rine package
(`crates/rine/tests/conformance.rs`); this directory carries only what the
runner reads.

## Building the cases

```sh
./conformance/build.sh          # needs x86_64-w64-mingw32-gcc
```

Each `conformance/cases/*.c` becomes one
`conformance/bin/x64/<name>.exe`. The lane **skips** when the binaries were
never built or when `wine` is absent from `PATH` — the optional-prerequisite
skip the x86 helper lane already tells.

## Running the lane

```sh
cargo test -p rine --test conformance -- --nocapture
```

The lane names each case, both engines' answers, and any diff lines, and
writes raw captures plus `report.json` under `target/conformance/` for
filing. Divergences fail the lane.

## Writing a case

A case must run unchanged under both engines:

- `puts`, never `printf` — MinGW's printf drags unimplemented CRT imports
  into the import table (the fixture standard; `tests/fixtures/src/rine_test.h`
  carries the output helpers the build script's include path supplies).
- Prefer answers that pin the same answer on both engines, and leave
  id-, clock-, and pointer-shaped answers to the normalization pass — that
  pass collapses them before the diff, so a case that diverges on them stays
  green: fix your divergence on the stable lines first.
- Exit with the process exit code the engines should agree on.

## What is not here yet

Vendored Wine conformance sources arrive with the thread-port ticket — the
license-audit pass and the provenance pin live there, not here. Wine's own
`test.h` (`START_TEST`, `ok()`, `broken()`) comes with them. The x86 run
through the rine32 helper and the baseline of known divergences are later
slices of R9.
