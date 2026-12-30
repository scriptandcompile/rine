# Conformance lane results — 2026-12-29

This is the human-readable listing of what the differential lane (roadmap
R9) says rine fails today: the wine-vs-rine divergences the run caught,
which are baselined, and which are ready to retire. It is a snapshot, not
a live artifact — regenerate it with:

```sh
./conformance/build.sh
RINE_CONFORMANCE_REPORT=$PWD/target/conformance/report.json \
    cargo test -p rine --test conformance -- --nocapture
```

Snapshot taken at issue #120's text-metrics and font-linking answers —
the lane's latest coverage pick, the `GetTextExtentPoint` family measuring
through the shared text renderer a logical font links onto, beside the
`TextOut` rows it inks and the stock font records the controls draw
with — on top of issue #119's blit/pen/brush answers, issue #118's
stock-object answers and issue #113's `GetDateFormatA` answer, wine-11.0,
both arches built (the x64 guests ride the CLI process seam, the x86
guests the helper runtime). Report format `conformance-report-v4`.

The lane's own verdict was **green**: every divergence the run caught is
baselined in `baseline/divergences.txt`, so no case failed the lane
outright. Everything below is a case where wine and rine *still disagree*
— the three engine-environmental entries that stay pinned, and the
`crosses` rows the boot-level report names beside each case.

## Cases that agree clean

- `probe` — identical on both arches (wine exit 0, rine exit 0).
- `stock_objects` — identical on both arches (wine exit 0, rine exit 0).
  The case calls `GetStockObject` for the pen, brush, and font indexes
  and prints, per index, that the object answered and that a second call
  named the same object; see the section below.
- `blit_pen_brush` — identical on both arches (wine exit 0, rine exit 0).
  The case drives the raster path — `BitBlt` across its raster-op
  spellings, `CreatePen` across its styles and widths, a
  `CreateSolidBrush` selected into a blit destination, a fresh
  `CreateCompatibleDC`'s previous objects — and prints, per call, whether
  the answer came back; see the section below.
- `text_extents` — identical on both arches (wine exit 0, rine exit 0).
  The new case measures a text row through the extent family, and prints
  per call whether it answered, that `GetTextExtentPoint32A`,
  `GetTextExtentPoint32W`, `GetTextExtentPointA` and
  `GetTextExtentPointW` measure one string the same, that a taller
  `CreateFontA` record grows the extent, that the stock
  `DEFAULT_GUI_FONT` font measures, and that `TextOutA` inks; see the
  section below.
- `engine_answer` exit codes, `wine_power` exit codes — as clean as the
  entries make them look.
- `wine_thread` — the port runs clean through rine on both arches since
  issue #112: the x64 run exits 3 both engines on its 802-tests / 3-failures
  tally, the x86 run exits 4 both sides on 856 / 4, the `thread.c:1436`
  todo cluster with its `Silenced 58 todos...` line prints on both engines,
  and the x86 `thread.c:931` failure line answers `4294967295` on both
  sides. The framework line's `%04x:` prefix varies with the host pid, which
  normalization collapses.

## Divergences the lane caught (all baselined)

| Case | Arch | Check sites that diverge | wine | rine |
|---|---|---|---|---|
| `engine_answer` | x64, x86 | `stdout/line-2` — `GetTickCount` answers a different clock on each engine | 0 | 0 |
| `fallback_stub` | x64, x86 | `exit` — the fallback-stub run dies at the `terminate` disposition | 0 | 134 |
| `wine_power` | x64, x86 | `stdout/line-2` — the tally line's `%04x:` prefix is the host pid, an environmental value | 0 | 0 |

Issue #112 retired the whole `wine_thread` baseline: no entry in
`baseline/divergences.txt` names it any more, and the x64 and x86 runs
agree line-for-line (the framework line's varying `%04x:` prefix is the
host pid, which normalization already collapses). The rows the two engines
used to disagree on inside the regions rine reaches — the context triple,
the selector-entry rows, the msvcrt math rows, the TLS and active-context
threading rows, the FPU control-word rows, the ideal-processor failure and
the affinity pair — now answer the way wine answers them. Both engines'
runs carry the port's `thread.c:1436` todo cluster and its
`Silenced 58 todos...` line, the x86 run prints the same `thread.c:931`
failure line, and the framework tallies land the same on both engines: 802
tests executed / 3 failures on x64, 856 executed / 4 failures on x86.

## What the new blit/pen/brush case pins, and what it crosses

`blit_pen_brush` calls `BitBlt` for every raster-op spelling the lane can
name — the Windows SDK value, the MinGW w32api spelling of the same
operation, and the DitherBlend spellings that carry the dither and
ditherextend flag bits on top of a stock op — plus `CreatePen` at every
pen style, solid through null, at widths 0, 1, 2, 3, 7 and a negative
width, a `CreateSolidBrush`
selected into the destination DC of a blit, and the previous-object answers
of two fresh memory DCs. No pixel reaches the capture: the gdi32 set both
engines answer carries no way to read a surface back (`GetObject` and
`GetDIBits` are not this lane's to answer), so each of the 59 lines answers
`yes` or `no` for a BOOL or a handle presence, and all 59 agree on both
arches.

Every one of the 31 `BitBlt` calls answers TRUE on both engines, including
the flagged spellings: rine reads the dither bits off the operation
underneath, where it used to fail the call wine answers. The fresh memory
DCs hand back the stock pen, stock brush and 1x1 bitmap they already select
on both engines — the first `SelectObject` of a pen or brush answers the
object it replaced — and `DeleteObject` of an unselected pen or brush
answers TRUE on both.

The run's trace rows carry the crossings this track retired: every
`gdi32.dll` row the case crosses now reads maturity `implemented` —
`BitBlt` on its 31 calls per arch, `CreatePen` on its 10,
`CreateCompatibleDC` and `CreateCompatibleBitmap` on 2 each, beside
`SelectObject`, `CreateSolidBrush` and `DeleteObject` which already carried
the tag. The pen styles and widths and the selected brush's pattern land in
rine's shared drawing implementation, where the unit tests pin them: a
selected pen's width sizes the band a drawing path paints, a `PS_NULL` pen
inks no pixel, the cosmetic dash styles answer solid ink until a
device-fixed pattern exists, and the pattern operations (`MERGECOPY`,
`PATCOPY`, `PATPAINT`, `PATINVERT`) paint the brush selected into the
destination DC onto window surfaces and selected bitmaps alike.

## What the stock-object case pins, and what it crosses

`stock_objects` calls `GetStockObject` twice for every entry of the stock
pen, brush, and font table, plus the gap at index 9, an index past the
table, and the two bitmap faces the track names by hand (`OBM_CHECKBOXES`
and the last face at 32767), and prints one line per index: whether the
object answered, and whether a second call named the same object. No raw
handle reaches the capture — the handle an index answers is
engine-internal — so the two engines agree on all 22 lines on both arches.

The run's trace rows carry the crossing this track retired: every
`gdi32.dll!GetStockObject` row now reads maturity `implemented`, and a
call-pair for one index answers the same handle twice, for example
`65536, 65536` for `WHITE_BRUSH` on x64. The indexes the table leaves out
answer a row returning `0`, which is also how wine answers them. Before
this landing the seven font indexes answered rine's zero while wine
answered a font object, and the case's lines 12 to 18 failed the lane on
both arches.

The font records the objects now carry are the reference engine's own, so
a later fixture reading a stock font back with `GetObject` meets the same
height, weight, character set, pitch flags, and face name on both engines:
`DEFAULT_GUI_FONT` answers `-11` and `MS Shell Dlg`, `SYSTEM_FONT` answers
`16`/`7` and `System`, and the rest land as wine reports them. The palette
index (15), the bitmap faces, and the metafile and printing categories stay
unanswered by rine, and the case leaves them out of the capture for that
reason: wine answers a palette at 15, so pinning that index today would
trade this track's answer for a baseline entry of its own.

## What the new text-extent case pins, and what it crosses

`text_extents` measures `"Hello"` through the extent family —
`GetTextExtentPoint32A`, `GetTextExtentPoint32W`, plain
`GetTextExtentPointA`, and the fourth member the case adds to the
adapter, `GetTextExtentPointW` — under a `CreateFontA` record the case
selects, and prints whether each call answered, whether the four
spellings measure one string the same, whether the extent is positive,
and whether a repeat call names the same extent. A taller `CreateFontA`
record grows the extent's width and height; the stock `DEFAULT_GUI_FONT`
font issue #118 answers selects and measures positive, and `TextOutA`
inks its row into a `CreateCompatibleBitmap` selected into the memory
DC. No raw extent reaches the capture — each engine measures with the
host faces its own font matching picks, so the case pins facts about the
answers the way the stock-object and blit cases pin handle presence and
BOOLs, and the two engines agree on all 15 fact lines on both arches.

The run's trace rows carry the crossings this track retired: the extent
rows now read maturity `implemented` — `GetTextExtentPoint32A` on its
four measuring calls per arch, `GetTextExtentPoint32W`,
`GetTextExtentPointA`, and `GetTextExtentPointW` on one each, beside
`TextOutA` and `GetStockObject` which already carried the tag. Only
`CreateFontA` keeps its `partial` tag on both lanes' import-binding rows:
the `CreateFont*` record itself stays a roadmap R14 pick, and the case's
extent answers ride the record rine already answers. The face those rows
measure against is the one the shared text renderer links a logical
font's name, pitch, and weight onto — the unit tests pin that the matched
host face also answers the line metrics the controls lay their rows by,
and that a control with no `WM_SETFONT` answer draws through the stock
`DEFAULT_GUI_FONT` record.

## Where the rine runs part wine's captures, and what it costs

- `fallback_stub` — the run calls `gdi32!GetStockObject` through the
  registry's fallback stub with the default `terminate` disposition, so
  rine exits 134 where wine exits clean. The boot-level report names the
  exports the run crossed: `kernel32.dll!GetDateFormatA` carries its
  `partial` tag on the x64 and x86 runs alike (issue #113: the wrapper now
  formats the invariant English dates, so the case's date call crosses a
  real answer and not the stub's zero). `GDI32.dll!GetStockObject` keeps
  its `stubbed` import row on both arches **inside this one case**, whose
  config file puts gdi32 on the fallback stub: the export's own maturity
  tag now reads `implemented`, as the `stock_objects` run shows, and the
  forced DLL's import row is the config's answer, not the wrapper's. That
  `exit` entry stays pinned while the run forces the stub through its
  config; issue #32 owns the disposition story, not this track. The x86
  run's msvcrt lane also crosses a `stubbed` row of its own,
  `msvcrt.dll!__C_specific_handler`.
- `wine_thread` — the case now agrees clean on both arches (issue #112):
  the x64 run reaches its framework tally with the same answer as wine's
  (802 tests executed, 3 failures, exit 3), and the x86 run answers 856
  executed / 4 failures / exit 4 on both engines. The rows the two engines
  used to part on landed in this round: the context triple answers a
  synthesized LDT and a fixed selector set (`GetThreadContext`/
  `SetThreadContext`/`GetThreadSelectorEntry` at `thread.c:1164` through
  `thread.c:1330` and `thread.c:2056` through `thread.c:2097`), the
  thread's redirect seam rides its resume so the context lands before the
  entry runs, the msvcrt math rows (`_isnan`, `_clearfp`, `_control87`)
  land in both msvcrt shims, TLS slots are process-global with per-thread
  values and the reserved slot 0 skipped, every thread starts at the
  Windows FPU control word, the activation-context stack is per thread and
  inherits across CreateThread, `SetThreadIdealProcessor` answers the
  failure for a number past the guest's processor space, the
  `RtlGetThreadErrorMode`/`RtlSetThreadErrorMode` pair round-trips the
  kernel32 thread error mode and maps it onto the RTL spelling, the
  terminated-row `ResumeThread` answer and the Vista "any processor"
  affinity flag answer as wine does, and the ntdll wine markers (`wine`,
  `wine_get_version`, `wine_server_call`) land on the gate row with the
  `todo` tag. The port's `thread.c:1436` todos print under the rine run
  with `WINETEST_PLATFORM=wine` in its environment (issue #68's host-env
  allowlist), and the x86 `wine_server_call` row at `thread.c:931` prints
  the same failure line on both engines. The coverage picks earlier
  snapshots named inside these regions retire with the entries: no
  divergence is left in `wine_thread` to steer a pick by.
- `engine_answer` — the case prints `GetTickCount`'s millisecond count at
  `stdout/line-2`, and the two engines read different clocks, so the line
  diverges every run on both arches; the entry pins it as
  engine-environmental, and its boot-level report carries no
  maturity-tagged `crosses` row.

## Baseline entries ready to retire

- x64: none.
- x86: none.

Issue #112 retired the whole `wine_thread` cluster — every entry naming a
`wine_thread` check site left `baseline/divergences.txt` once the two
engines' captures agreed line-for-line — and the refresh at issue #120's
text-metrics answers changed no entry either: the `crosses` tags beside
`fallback_stub` lost nothing, because that case still crosses the export
through the config-forced fallback stub, and the case still diverges only
at the `terminate` disposition. Its `exit` entry stands at 134. The
extent-family retag crossed no baseline entry at all — no entry names an
extent export — and the `text_extents` case agreed clean on both arches.
No other entry answers no divergence today.

No baseline entry was unobserved (no case that never ran), and no
divergence went unbaselined.

## Raw artifacts

The lane kept per-case capture dirs and the machine report beside each
other at `target/conformance/` (`report.json`, format
`conformance-report-v4`: per-case arch, both exit codes, divergence keys
with maturity-tagged `crosses` lists, trace rows, capture paths). The
captures are wiped between runs; this file is the only committed part.
