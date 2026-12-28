# rine Roadmap — the oracle track

> **Purpose:** index of open tracks toward one objective: **make rine a
> testing oracle good enough to replace Wine in calxgloss's capture lanes**
> (baseline, reference-app, scenario). API conformance work continues
> underneath, and the differential lane steers coverage picks by its own
> reports — see `conformance/RESULTS.md`.
>
> **Where this comes from:** the calxgloss research corpus
> `docs/research/rine-oracle/` (reviewed at this repo's `da46c32`). Its
> finding: rine's strategic advantage over Wine as a harness is that one
> codegen seam — `rine-dll-build::generate_metadata_code` + `DllRegistry` —
> can serve tracing, hooking, mocking, and provenance at once. Every track
> this file has carried widened that seam; the API list now grows wherever
> the differential lane says rine diverges.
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

No open track rows. Coverage picks come from the differential lane's own
reports and from the baseline entries those reports retire —
`conformance/RESULTS.md` and `conformance/baseline/divergences.txt`. A
track aimed at the objective below gets a row when it is opened.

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

Wine stays as the *reference* oracle the differential lane diffs against —
the goal is not to delete Wine from the picture, but to stop relying on it
as the thing we execute under.
