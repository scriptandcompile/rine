# rine roadmap

> **Purpose:** index of open tracks toward the rine project: **make standard
> Windows programs run on Linux** — every one of them faithful through the
> Win32 interface a guest app sees, honored exactly per `docs/standards.md`,
> and API coverage growing wherever the differential lane says rine
> diverges.
>
> The project has two objectives, and one feeds the other: the **run
> objective** (a standard Windows program runs, draws, and exits with the
> right answers) and the **oracle objective** — **make rine a testing oracle
> good enough to replace Wine in calxgloss's capture lanes** (baseline,
> reference-app, scenario). The oracle objective is this file's §Endgame,
> not its whole picture: conformance work feeds both, since an oracle worth
> replacing Wine with is a machine standard programs run on.
>
> **Where the objective came from:** the calxgloss research corpus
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

## Status matrix

| # | Track | Area | Blocked by | Next step |
|---|-------|------|-----------|-----------|
| R15 | **Windows 95 notepad runs** — the run objective's frontier: the guest opens a window and draws | `crates/platform/win-common/rine-common-gdi32` text metrics, `rine-common-user32` window and message seams, `rine-common-comdlg32` dialogs | — | carry the window and message-loop set to notepad's first paint; issue #126 carries the design |
| R12 | **Golden-standard visual harness** — golden-image regression of control drawing against pinned canonical environments | new `crates/rine-test-utils`, `crates/platform/win-common/rine-common-user32` composition, `tests/goldens/` | — | transfer the branch's self-contained scaffolding; issue #115 carries the design |
| R13 | **MSI installer scope for configuration** — one config base per installed package, per-executable overrides, direct-run behavior unchanged | `crates/rine-types` config scope keys, runtime config load/merge, registry + WIN.INI paths, `rine-config` | — | land scope primitives and identity resolution; issue #116 carries the design |

Coverage picks come from two directions, and a track aimed at either
objective gets a row when it is opened:

- the differential lane's own reports and the baseline entries those
  reports retire — `conformance/RESULTS.md` and
  `conformance/baseline/divergences.txt`;
- what stops a standard program cold at load: the frontier right now is
  `ws2_32` an empty placeholder crate, `comctl32` no crate at all (the
  listview/treeview/tab layer standard apps carry their controls on), and
  `shell32` answering only its drag-drop and `ShellExecute` exports.

## Track briefs

The matrix names the tracks; the briefs carry their designs. Pick up a
track by checking what the code answers today — status lives in the code
and the issues, not in this file.

### R12 — Golden-standard visual harness

Opened as #115. The June 2026 `golden-harness` branch carries the design
(`docs/plans/golden-harness-plan.md`) under an earlier decision that kept
it archived: only its canonical-environment pieces were cherry-picked to
main — today `crates/rine-types/src/canonical_env.rs`, consumed by the
session and the environment runtime — while the theme harness stayed on
the branch. Picking the track up supersedes that decision: the branch's
self-contained scaffolding (PNG compare, JSON assertion engine,
matrix-aware golden paths, `RenderTheme`) transfers to main, while
everything welded to the June internals — the user32 composition harness,
mismatch reporting, CI wiring — rebuilds over the seams main grew since:
the composition module and window/GDI fixture traffic, the differential
lane's report-and-artifact pattern, the dev-hook run record, and
`wine-11.0` as the pinned reference engine. The branch stays an archive:
six commits, 174 behind main, and its two-dot diff would delete the very
fixture traffic main needs. Goldens are reference captures, so R12 serves
the objective's reference-app lane after cutover, not the Endgame cutover
itself; API coverage picks stay differential-lane-driven.

### R13 — MSI installer scope for configuration

Opened as #116. The same archived `golden-harness` branch carries this
plan whole — `docs/plans/msi-configuration-plan.md`, 648 lines of
accepted decisions with identity resolution order, scope precedence,
save semantics, and a phased rollout — and unlike R12 it contributes no
code at all, only the design. The June facts it assumed stand: main's
per-app layer (`~/.rine/apps/<app-hash>` with `config.toml`,
`registry-<version>.json`, `win.ini`) is what the plan's direct-run
compatibility rule preserves untouched, and every new
`installers/<installer-hash>/...` path resolves through the state root
the `RINE_STATE_DIR` scratch root relocates. What main lacks is MSI
identity reading itself — nothing answers `upgrade_code`, `product_code`,
or installer markers yet — so the first slice pins the identity model and
its evidence rules with fixtures before any runtime path moves. The
migration stays lazy, seeding an installer base from an existing per-app
config on first access rather by rewriting the `~/.rine/apps` tree.

### R15 — Windows 95 notepad runs

Opened as #122, whose first slice landed: `GetTextMetricsA` and `GetTextCharset`
answer from the font seam on both arches, and the exit-139 guest→host stack-alignment
crash closed at 56ec25 with the `guest_frame_align!` preamble on every 32-bit export
wrapper. The guest now survives the entry point, the CRT and menu building all the way
to a clean `ExitProcess(0)` — and exits without attempting `CreateWindowExA`, because
`LoadCursorA` answers the predefined `IDC_*` ids with NULL and notepad's
`InitInstance` bails on its own handle checks. The loader half is behind us: an
`objdump -p` read of the guest's import table against
`docs/data/dll-support.json` says all 127 imports resolve on the x86 lane —
28 `implemented`, 58 `partial`, 41 `stubbed` — and the run hands control to
the entry point, the guest segfaulting inside the run rather than the load
failing. What the guest needed first was `GetTextMetricsA`: notepad
creates a font, selects it, and sizes its character grid and caret from
that block, which then answered as a stub and dropped the caller's
buffer. #122 carried the design — the Win95-era struct layout, which
fields come from the host face the logical font resolved onto, and which
are echoed back from the guest's own `LOGFONT` record, plus the seam to
move through. The track still owes the `partial` window and message-loop
set the guest runs on (`GetMessageA`, `DispatchMessageA`,
`CreateWindowExA`, `DefWindowProcA`, and the dialog-text pair), and the
dialog entries File Open, File Save, and Page Setup ride on. #126 carries
that design.

## The wire contract the oracle objective must honor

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
