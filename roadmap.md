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
> gets a GitHub issue (`scriptandcompile/rine`) with the design; done tracks
> are removed from the matrix and their decisions land as code + notes here.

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

R1 makes this testable; the cutover definition-of-done (§Endgame) replays it.

## Status matrix

| # | Track | Area | Blocked by | Next step |
|---|-------|------|-----------|-----------|
| R9 | **Differential conformance runner** — Wine and rine run the same cases; the diffs steer coverage | `crates/rine/tests`, new `conformance/` harness | R2, R3, R4 | the thread port's baseline entries retire behind #104, picked from the lane's own report (#104 lists the run in `conformance/RESULTS.md`) |

## Ordering rationale

- **R1 first** because it is the acceptance gate for everything else and
  costs a day — an oracle nobody can version-stamp is unusable regardless of
  coverage.
- **R2–R3 before breadth**: these are the APIs calxgloss's *harness itself*
  calls (map a DLL, read exports, RWX trampolines, bounded pointer probes,
  exception filter). Without them no real harness EXE loads — they buy the
  instrument, not just coverage. Fixing `GetModuleHandleExW(FROM_ADDRESS)`
  also deletes a workaround calxgloss carries for Wine's own bug.
- **R4 runs in parallel from day one** — it is the highest-leverage item and
  independent of the loader family; every future conformance drop then emits
  a captured trace for free.
- **R5 before any baseline is trusted** (hermetic + provenance = reproducible
  captures); **R6 after R2** (per-export mocks need ordinal/forwarder
  semantics to be meaningful).
- **R7–R8** turn the CLI product into an embeddable instrument once the
  events (R4) and hermetic config (R5) exist to expose.
- **R9** makes conformance work self-steering: divergence diffs pick the next
  API targets, and each divergence carries its exact call + maturity tag.
- **R10** is long-horizon; do the singleton audit early, the refactor late.
- **R11** rides R8's snapshot lane rather than waiting on it: the hex view, the
  blob and the region dropdown all exist, and the only datum missing is where a
  header field sits in the region. It is dashboard ergonomics, not engine work.

## Track briefs

The matrix names the tracks; the briefs carry their designs. Pick up a
track by checking what the code answers today — status lives in the code
and the issues, not in this file.

### R4 — API-call recording

Optional recording wrapper emitted by `generate_metadata_code()` around
every registered export: name, scalar args, return value, and the
`implemented`/`partial`/`stubbed` maturity tag; stream as a new
`DevEvent::ApiCall` on the existing socket (`rine-channel`) and/or write
`trace.json` beside the run.

Landed (#34, #35, #36, #38): the wrapper is `rine_dlls::recorded_export!`, and
codegen registers it in place of the bare function for implemented exports
and inside the `stubs()` and `partials()` lists for exports whose
signatures are plain scalars or pointers; the wrapper carries its lane's
maturity tag (`implemented`, `partial`, `stubbed`) and the event streams on
the socket as `DevEvent::ApiCall`. A wrapable export's ordinal-keyed entry
cites one shared wrapper beside its named entry, so a call resolved by
ordinal — through an import-table number or `GetProcAddress`'s
MAKEINTRESOURCE argument — records the same event, naming the export. The
wrapper follows the existing bitness split too: 32-bit targets compile it
with pointer-sized scalar slots, so an x86 guest's calls recorded by the
i686 helper land the same events over the dev socket's follow-up stream,
pinned by the x86 test lane.
Issues #39, #40 and #41 carried it over the named seams. The handle
spellings, the string pointers, the locale and time spellings and the
module-path scalars now cross the wrapper on both arches. Issue #43 added
the diverging lane: an export the guest never returns from records its
event before the call-through, so `ExitProcess` crosses too.
Issues #44, #45 and #46 carried the classifier's last two refusals over a
typed-slot lane: the wrapper declares the real parameter types the plugin
wrote, forwards them whole to the tail call, and records float-class and
by-value `Point` slots through their bits. The classification reports are
empty now — every plugin export crosses a recording wrapper. The dashboard
lane landed with #47: `apply_event` folds every `ApiCall` into a capped call
lane the snapshot serves, and a Calls tab renders DLL, export, maturity tag,
hex slots, return value, and thread id — live and from a reloaded snapshot.
`CreateThread` answers its `ThreadCreated` event with the OS thread id read
from inside the child, the same number the `ApiCall` stamp and
`GetCurrentThreadId` answer. Calls rows then join Threads rows on one
number.

### R5 — Hermetic runs + determinism knobs

Picked up as #48. In-memory config/registry option (no `$HOME` writes;
today state is keyed by the guest's absolute path, `config.rs:240-277`);
scratch-root override landed as #49;
#51 moved the `PathTranslator` into `rine-types::filesystem` and published the
run's config file through `RINE_CONFIG_FILE`, so `[filesystem.drives]`,
`default_root` and non-ASCII host paths map a guest drive letter in the guest
file layer; the `[determinism]` section — fixed clock epoch and seed knob —
and the virtual clock behind it landed as #52, the kernel32 time exports
answering from one clock instead of the host wall clock; a `[runtime]` hang
budget landed as #53, the exec seam stopping a guest that outlives the
budget through the launcher's failure exit, and the x86 helper runtime
arming the same budget for the dispatch lane; and the `golden-harness`
branch's canonical-environment manifest landed as #54, its three
`RINE_CANONICAL_*` knobs pinning the OS build, locale and code page the
guest reads from the registry defaults and the guest environment,
validated at startup on both launchers. The golden standard theme
harness stays on that branch for its own track.

### R6 — Provider ABI as hook/mock framework

Picked up as #56, sliced into its sub-issues #57–#63 in dependency order. Extend the dynamic-provider ABI (`dynamic_provider.rs`) with **per-export
override** and a typed **call-through spy** (wrap one export, keep the
DLL's rest); wire `DllConfig { search_order, force_stub }` (`config.rs:181`,
parsed but never read) so a DLL can be forced to stub mode from config;
post-load IAT re-patch utility for tests that hook after bind.

Landed (#57–#63): an override entry owns a slot ahead of the DLL's own
export, and an ordinal-keyed entry answers a guest that binds the export by
import-table number or `GetProcAddress`' MAKEINTRESOURCE argument; a
call-through spy tail-calls the winner the registry resolved first, written
into the entry's original-function slot at resolve time; `dll.force_stub`
forces a whole DLL onto the fallback stub, whose disposition the run obeys;
a provider registered after the bind re-patches the guest's bound import
table; and a hooked export rides the recording wrapper, its `ApiCall` event
tagged `override` or `spy` for the hook lane beside the built-in lanes'
`implemented`/`partial`/`stubbed` tags.

### R7 — Embedding API

`crates/rine` gains `src/lib.rs`: a session builder (guest path, env
allowlist, hermetic opts, dev-event callback, provenance out, exit code
in); driver code is typed Rust, no stdin/stdout wire protocol needed; keep
process-per-guest as the isolation boundary.

Picked up as #64, sliced into sub-issues #65–#69 in dependency order (lib
target first, then the typed session, the event callback, the environment
lane, and the x86 helper bridge). Two seams pin it: the CLI process seam, where the binary
delegates to the session so today's integration lanes exercise the engine for
free, and one new self-re-exec seam driving the typed embedding API in-process
(callback, provenance out, env control) with no dev socket. The session is the
GLOSSARY's planned session object: one session per process; the planned
per-run registries moved inside the session when roadmap R10 closed (issue #85).

### R8 — State snapshots + queries

Picked up as #71. Generalize `rine-memory-snapshot-v1` into a query format over
the dev socket / embedding API: handle table, virtual-region map, window/GDI
registries, TEB/PEB; session-scoped enumeration of guest threads/child
processes (so consumers stop sniffing `/proc`). One session-side state
provider folds the global dev hook's rows into typed answers — the socket
lane answers query frames on the connection the events ride, and the session
answers in-process for drivers with no socket. First slice: the query schema
plus the region-map answer; then handles, threads and children (the `/proc`
sniff replacement), then TLS/TEB scalars, then window/GDI once the traffic
reports those registries. Plugin-image registry ownership stayed R10's.

Landed so far: the region-map answer (#72, #73 — R8a, R8b), the handle-table
answer (#74 — R8c), the threads and children answers (#75 — R8d), the TLS
slots and fake TEB/PEB answers (#77 — R8f), the richer region records the
rows carry (#78 — R8g), and the windows and GDI objects answers that carry
each window's class, title and parent link and each GDI object's kind beside
the device context that selects it (#79 — R8h), each on both consumer lanes
for both guest arches, and the dashboard memory tab reading its live rows
from the region-map answer beside the manifest fields it names (#76 — R8e).

Closed as #71: every answer family the track scoped — region map, handle
table, threads and children, TLS slots, fake TEB/PEB, windows and GDI objects
— answers on both consumer lanes, and the `/proc` sniff the Endgame's item 3
names is replaced. What the track deliberately left out stays out: plugin-image
registry ownership was left to R10, closed as issue #85, and the
differential runner that drives these query lanes is R9's.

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


### R10 — Per-session context

Closed as #85: every family the track scoped sits inside the session's
state bundle now — the kernel handle space, TLS bitmap and values, region
table and default heap, module table and plugin image registry, and version
globals (#87–#89); the dev bridge's provider tables (#90); the window and
GDI family the plugin images keep (#91); the environment store, hermetic
registry store, clock and CRT tables (#92) — and with the last slice, the
run's fake thread-id space. The `GuestAlreadyRan` run-claim guard lifted at
the contract step (#93), after every state family sat inside the session — a
retry would else have read the first attempt's still-process-wide
environment, registry and CRT state. The interim global-state rule and the
moved-family `TEST_MUTEX` serializations retired with it: the unit tests for
the moved registries construct two state structs directly and drive
`&State` seams through them, the way the `GdiState` tests do. What stays
process-wide is inventoried with its reason in
`docs/singleton-inventory.md`. The bundle is what a later snapshot/restore
or replay-from-recorded-events track restores into.

### R11 — Dashboard field maps

Picked up as #99. The memory tab's snapshot viewer already renders a
region's bytes — address, hex, ASCII — for the region the dropdown names, and the
region list comes from the region-map answer (#76). For one region, the loader's
own image, those bytes are a header the loader just parsed; nothing names them.

The spec: give the snapshot viewer a **field map** beside the hex grid — a list of
`{name, offset, size}` descriptors for the region's known layout, where hovering a
row highlights the bytes it names in the hex and ASCII columns. The value each
field carries reads out of the blob the viewer already fetches, so only the
descriptors cross the wire and no guest byte does — the bytes-lane rule holds.

Only two regions have a layout worth mapping, and both are already known by
construction:

- **PE Image** — the mapped main image. The loader read DOS header, signature,
  file header, optional header, data directories and the section table to map it,
  and `DevEvent::PeLoaded` already streams image base, image size, entry RVA,
  relocation delta and the section list. What is missing is the offset of each
  header field inside the region: today nothing spells it. The map is a list the
  loader computes once at map time, beside the parse it already performs.
- **The fake TEB and PEB blocks** — the x86 helper's threading layer writes these
  at offsets it chooses itself, so a descriptor list is a few lines at the single
  site that fills them. For a CRT-startup divergence this is more diagnostic value
  per byte of work than the PE map.

Everything else — heap blocks, `VirtualAlloc` regions, the stack, section
contents — has no layout to name. Those keep the plain offset and line selection
the hex view already implements, and no generic "annotate any region" mechanism
grows for them.

Half the UI already exists: each byte is its own span with `data-byte-offset`,
each row carries `data-line-start`/`data-line-end`, and a selection state tags
byte, line and address with the selection classes the hover would drive
(`crates/rine-dev/frontend/dist/js/memory-tab.js`, selection helpers). The hover
replaces a click's trigger, not the mechanism.

The cost is elsewhere: the viewer caps a rendered region at 2048 bytes, so a
field beyond the rendered window needs the viewer to scroll to the field's range
or fetch another chunk through `read_memory_snapshot_chunk`. That is the work,
along with the loader emitting the list.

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
