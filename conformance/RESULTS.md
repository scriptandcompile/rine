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

Snapshot taken at `0bef83e` plus issue #105's fix, wine-11.0, both arches
built (the x64 guests ride the CLI process seam, the x86 guests the
helper runtime). Report format `conformance-report-v4`.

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
| `wine_thread` | x64 | `exit`, `stdout/line-1` … `stdout/line-49` | 3 | 139 |
| `wine_thread` | x86 | `exit`, `stdout/line-1` … `stdout/line-50` | 4 | 139 |

The site-by-site list for `wine_thread` stands exactly as written in
`baseline/divergences.txt`; the two captures have drifted apart from
line 1 on, so every numbered line through the run's length diverges.
Wine's x86 run prints one more chatter line (line 50, the framework's
tally) and exits 4, not 3, because the cross-build registers the
upstream `#ifdef __i386__` tests (issue #95).

## Where the rine runs die, and what it costs

- `fallback_stub` — the run calls `gdi32!GetStockObject` through the
  registry's fallback stub with the default `terminate` disposition, so
  rine exits 134 where wine exits clean. The boot-level report names the
  exports the run crossed: `GDI32.dll!GetStockObject` and
  `kernel32.dll!GetDateFormatA` carry `stubbed` tags — those two are the
  coverage picks this case puts on the table.
- `wine_thread` — on both arches rine's run survives its first ~31 lines
  and then dies: at `thread.c:902` it calls a `pNtSetInformationThread`
  the port pulls by `GetProcAddress`, ntdll answers 0, and the guest
  takes an `unhandled exception c0000005` at address 0 (x64 fault
  address `0000000000000000`, x86 `00000000`), exiting 139. Before that,
  both arches' captures name thread-test failures wine doesn't show —
  starting at `thread.c:494` (the TLS test's `GetLastError` answer): the
  `thread.c:480` failures are gone, because the created guest threads now
  answer the id their creation handed out (issue #105) —
  and the x86 leg crosses `stubbed`-tagged `GetThreadContext`,
  `GetThreadSelectorEntry`, `SetThreadContext`, `_isnan`, `_clearfp` and
  `setvbuf`/`fflush` rows. Issue #104 (R9h) carries the ordering of the
  coverage picks these sites name, and the ntdll thread family the exit
  entry waits on.
- The `wine_thread` stdout captures also show interleaved line fragments
  on the rine side (`thread.c:536` on x64, `thread.c:594`/`thread.c:603`
  bleeding into one another on x86), a capture-interleaving artifact that
  shifts the positional `stdout/line-N` sites and inflates the divergence
  list.

## Baseline entries ready to retire

- x64: `wine_thread:stdout/line-50` — the x64 run stopped diverging at
  that site; **do not cut it**, because the x86 run still lists it.
- x86: none.

No baseline entry was unobserved (no case that never ran), and no
divergence went unbaselined.

## Raw artifacts

The lane kept per-case capture dirs and the machine report beside each
other at `target/conformance/` (`report.json`, format
`conformance-report-v4`: per-case arch, both exit codes, divergence keys
with maturity-tagged `crosses` lists, trace rows, capture paths). The
captures are wiped between runs; this file is the only committed part.
