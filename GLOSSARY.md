# Glossary

The words this repo uses for its own domain. Use them exactly in code, doc
comments, log messages, commit messages, and issue text; do not invent
synonyms. Architecture vocabulary (module, interface, seam, adapter, depth,
leverage, locality) comes from the codebase-design standards and is not
repeated here.

## Runtime

| Term | Meaning |
|---|---|
| guest | The Windows PE executable rine loads and runs, and the code inside it. |
| host | The Linux process and OS that rine runs on. |
| loader | The part of rine that maps the guest image, applies relocations, and resolves imports. |
| import resolution | Matching a guest's imported DLL functions to rine's implementations, then writing the pointers into the guest's IAT. Fails before entry if an import is unimplemented; a delay-loaded import is the exception, stubbed into the summary instead. |
| entry point | The guest address execution starts at, after import resolution succeeds. |
| app directory | The directory of the guest executable. The launcher publishes it (`RINE_APP_DIRECTORY`) so every image can name it; the loader searches there first when naming a DLL. |
| module handle | The `HMODULE` rine returns for a DLL module: its guest-visible image base when the loader mapped it, or the address of a leaked copy of its name when a plugin backs it. The one handle space whose handle value is an allocation's address — Win32 promises the base, not an allocator id. |
| module table | The kernel32 image's registry of module handles to mapped regions. A record owns its mapping: `FreeLibrary` drops the record and unmaps the image once the module's last load reference has run its detach notification. |
| region table | The kernel32 image's record of every region of the guest's address space the memory APIs and the loader know about: what `VirtualAlloc` allocated, the main image, and each DLL the module table mapped. `VirtualQuery` answers a record from it; process-wide today, per-session per roadmap R10. |
| plugin-backed module | A DLL module an implemented DLL plugin already carries in the process: its handle names no mapped image, and `GetProcAddress` answers the plugin's own exports through the DLL registry. |
| export address index | The loader's map from the registered export addresses of every plugin-backed module to that module's handle, filled once per DLL name. It answers `GetModuleHandleExW(FROM_ADDRESS)` for an export address without resolving each export name on every query. |
| attach notification | The `DLL_PROCESS_ATTACH` call a zero-flag `LoadLibrary` makes to a mapped DLL's entry point. It runs after the DLL's imports bind; in a chain of dependencies it runs deepest first, before the importing module's. |
| detach notification | The `DLL_PROCESS_DETACH` call the `FreeLibrary` that drops a mapped DLL's last load reference makes to its entry point, while the image is still mapped. A module that never ran an attach notification — plugin-backed, or mapped with `DONT_RESOLVE_DLL_REFERENCES` — runs no detach. |
| load reference | One successful `LoadLibrary` of a DLL name; the module table record counts them, and `FreeLibrary` drops one per call. |
| exception dispatch path | The chain a fault walks: the fault stage, the filter stage, the exit-code stage. Owner per stage and the exact contract live in ADR-0001. |
| dispatcher | The fault-handler half of `rine-common-kernel32`'s process module once a host fatal signal reaches it: it names the fault record, runs the guest's filter, and drives the exit-code stage. ADR-0001 fixes what it owns. |
| dev socket | The socket `rine-channel` streams its dev events to, opened by `RINE_DEV_SOCKET`; rine-dev and the integration tests read it. |
| event sink | The seam a run's dev events stream into: a `DevEventSink` in `rine-dev-bridge`, one structured row at a time. A run names none, one, or both: the dashboard socket (issue #34's lane) and the session callback a driver registers with `GuestSession::with_dev_event_sink` (issue #67). The dev channel answers every registered sink with each event, and one global dev hook per process feeds them all, so a driver registering both seams gets each row on both. |
| fault record | The named description of one fault: a Windows exception code, a fault address, and a disposition, plus the offending DLL and function when a stubbed export synthesized it. Streams on the dev socket as a `FaultRecord` event. |
| recording wrapper | The function a generated export table registers in place of the bare export for a wrapable function export (issues #34 and #35): the implemented, partial, and stubbed lanes all register one, each carrying its own maturity tag. It calls through to the real export and reports the call to the dev bridge, which streams one `ApiCall` event on the dev socket. A hooked export rides the wrapper too, and its maturity tag names the hook lane: `override` for an override entry, `spy` for a call-through entry whose wrapper sits over its spy. A call-through spy spelled bare leaves the recording to the wrapper under its tail call, which keeps that export's own maturity tag (issue #63). |
| call lane | The snapshot's accumulated list of recorded `ApiCall` events, served by `get_state` and capped to the newest rows; the dashboard's Calls tab renders one row per call (issue #47). |
| scalar slot | One parameter of a recording wrapper, typed `u64` on 64-bit targets and pointer-sized on 32-bit ones, so the guest's own calling convention passes the value it carries. A plain-scalar export (fixed-width integer, alias, or pointer) has one slot per parameter. |
| named seam | The `from_raw` constructor and `as_raw` widening the handle spellings in rine-types carry (`HANDLE`, `HWND`, `BOOL`, `HMODULE`, …). A recording wrapper for an export spelled on one builds the parameter from its scalar slot through `from_raw`. A seam return widens through `as_raw` before the slot type carries it (issue #39). |
| seam vocabulary | The table `rine-dll-build` keeps of the named seams: a list of bare rine-types newtype spellings. The plugin file's imports supply each construction path (issue #42). Spellings it names cross the recording wrapper. Spellings it does not name, or that a plugin file never resolves, keep the bare registration and the issue #37 report. |
| construction path | The path the generated text builds a seam type from its scalar slot through `from_raw` at. The plugin file's imports resolve it: an exact import names it, a single whole-module glob borrows it, and a module-qualified signature spells it (issue #42). A seam whose path stays unresolved keeps the bare registration. |
| float-class | A parameter or return spelled `f32`, `f64`, `c_float`, or `c_double`: it travels the architecture's float registers, so no scalar slot carries it and no wrapper guesses its ABI (issue #37). |
| bare registration | A function export the generated table registers as the bare function because its signature keeps it out of a recording wrapper: float-class, by-value struct parameters, receiver parameters, or other non-scalar shapes, plus variadic signatures and exports missing an extern ABI (issue #37). Codegen reports the full list as build warnings naming DLL, export, maturity, and reason, so an oracle maintainer sees which slice of the API surface the trace does not cover yet. |
| disposition | Two senses, kept apart by context: the `EXCEPTION_*` value a guest's top-level filter returns, and the configured outcome for a call into a stubbed or unimplemented export (`terminate`, `return-zero`, `raise`) that the config file's runtime section names. |

## DLL layer

| Term | Meaning |
|---|---|
| DLL plugin | One crate that reimplements a Windows DLL and registers its exports. |
| export | A single Windows API function a DLL plugin offers. |
| wrapper (ABI) crate | `rine64-<dll>` or `rine32-<dll>`: reads guest pointers, decodes `A`/`W` strings, calls the common implementation. Holds no logic. |
| common crate | `rine-common-<dll>`: the bitness-neutral, safe-Rust implementation of one DLL's behavior. |
| maturity | An export's declared state: `implemented`, `partial`, or `stubbed`. Declared with an attribute and parsed by codegen. |
| dynamic provider | The C-ABI seam a DLL plugin `.so` exposes so the loader can load it at runtime. |
| host seam accessor | A `#[no_mangle]` export the launcher binary carries so DLL plugin images resolve one shared piece of state: the device-context cell (`rine_gdi_state_acquire`, issue #2) and the thread last-error (`rine_last_error_set`, `rine_last_error_get`, issue #5). The definitions live in the `crates/rine` lib target (issue #65); the binary pins them into its own dynamic symbol table, and a consumer that drives the run embeds the lib and re-exports them for its own image. |
| config-file provider | A dynamic provider the config file's `dll.providers` entries register, supplying a DLL's exports. The config file's `dll.search_order` names the DLLs whose slots the config-file provider wins over the built-ins (issue #57). A run hands its providers to every plugin image it opens, so the plugin's own runtime `GetProcAddress` and `LoadLibrary` answer the same providers and their override entries (issue #59). |
| forced DLL | A DLL the config file's `dll.force_stub` list pins. Every export of it resolves to the registry's fallback stub, and a call into the stub obeys the disposition the runtime section names. The DLL registers no provider or built-in implementation ahead of its slots (issue #61). |
| export role | The word a dynamic provider ABI v2 export entry carries beside `kind` and `status`, spelling how the entry declares the DLL slot: `Provider` supplies the DLL's own export, `Override` replaces a named export ahead of every supplier of it, and `CallThrough` wraps one export with a spy that tail-calls the original-function slot the entry carries. Malformed role values the enum does not spell are rejected at load with the field named (issue #58). |
| override entry | An ABI v2 export entry whose role is `Override`: it claims one export of a DLL — keyed by its name or by its ordinal number — ahead of whatever supplies that DLL's other exports. A named entry answers only the name lane, an ordinal-keyed entry only the number lane: the pair of entries replaces both spellings of one export. The registry keeps the override entries of a DLL in a per-DLL override table consulted ahead of the DLL's own exports, however those were supplied, and a forward chain naming an overridden export lands on the override at the real module (issues #58, #59). |
| call-through entry | An ABI v2 export entry whose role is `CallThrough`: its spy owns one export's slot and tail-calls the original-function slot the entry carries. The host validates the entry at load, writes the first-resolved winner — built-in or provider — into its original-function slot at resolve time, and the spy's target takes the slot ahead of the export it wraps. The DLL's remaining exports keep their suppliers, and the spy answers with the maturity mark it spells (issue #60). |
| hook lane | The slot a provider's `Override` or `CallThrough` entry claims over an export. A guest call to a hooked export still crosses a recording wrapper, whose maturity tag names the lane: `override` for an override entry, `spy` for a wrapped call-through entry (issue #63). |
| original-function slot | The pointer an ABI v2 export entry carries for the function its spy tail-calls. The host writes the winner the registry resolved first into it at resolve time: null where nothing had resolved the slot yet (issue #60). |
| re-patch pass | The import pass a plugin image runs over an image whose imports already bound: it reruns resolution with the providers registered since the bind, rewriting the slots the guest calls through. The main exe and every module the loader mapped answer their own pass, the IAT page ranges flip to writable for the writes and back to their section protections after them, and the pass keeps its counts comparable with the load-time pass it repeats. A provider that registers after the bind — the run's plugin directory carrying one the launcher's specs never opened — owns the slots for the guest's later calls (issue #62). |
| late provider | A provider a plugin image registers after the launcher bound the guest's imports, answering a DLL name the launcher's own provider list left out. Its override entries land on slots the guest already calls through the re-patch pass. |
| forwarder | An export that resolves to a function in another DLL. `GetProcAddress` follows it through the module table or the DLL registry, chains included; a chain rine cannot complete answers `ERROR_PROC_NOT_FOUND`. |
| ordinal lookup | An export asked for by number instead of name: `GetProcAddress`'s `MAKEINTRESOURCE` integer argument, or an import table entry carrying the number. The export table's own base counts the number into its function table. |
| ordinal export | The number a `#[ordinal]` attribute declares for an implemented export, registered beside the export's name so the DLL registry answers either one with the same function. |
| hand-built fixture | A checked-in binary DLL assembled byte by byte, never emitted by a toolchain: its export table carries forwarded exports no GNU ld link can produce. |

## Handles & state

| Term | Meaning |
|---|---|
| handle | An opaque id from an allocator, never a host pointer. Each handle space documents its base and its owner. |
| handle space | One allocator's range of handles: kernel objects, HWNDs, GDI objects, device contexts. |
| registry | A table mapping handles to records. Process-wide today; per-session per roadmap R10. |
| session | `GuestSession`: the one typed entry point a driver calls to run a guest, holding the run inputs (roadmap R7b). The planned per-run bundle of registries (roadmap R10) still waits inside it: one session per process, and a process that ran a guest rejects a second run attempt by name. The Device Context module takes received state as its first step. |
| state provider | The session-side store a run's dev alloc/free, handle-created/closed, and thread-created/exited traffic folds into, answering typed state queries (issue #72, roadmap R8a). Today it owns the run's region rows — base address, size, and mapping source — that the exit-time memory snapshot writes from and region map queries answer live, the run's handle rows — handle value, kind, and detail — that handle table queries answer live (issue #74, roadmap R8c), and the run's thread rows — thread id, handle, entry point, exit code — and child rows — host pid, handle, exit code — that threads and children queries answer live (issue #75, roadmap R8d). Rows relayed from the x86 helper, whose bytes and objects live in that child process, answer queries but join no snapshot. |
| region map query | The first state query (issue #72, roadmap R8a): it asks the state provider for the run's live region rows, answered in-process by a typed method on the session, callable from a driver thread while the run is in flight. The run also answers it over the dev socket, where the query travels as a frame beside the events and its answer frame lands between them (issue #73, roadmap R8b); every runtime owning a dev socket answers from the region rows its own dev hooks fold, and a query it cannot answer comes back as a typed refusal. The answer names its format version and the row budget it caps at, and spells the manifest fields the exit-time snapshot named — the run's pid and its regions' total bytes — beside the rows (issue #76, roadmap R8e); guest memory bytes never ride it. The dashboard's memory tab renders its live rows from the answer and no longer folds the alloc/free events itself. |
| bytes lane | The file-backed half of the memory answer: the blob and manifest the exit-time `MemorySnapshotReady` row names paths to. The dashboard's hex viewer opens them and reads the blob in chunks through `load_memory_snapshot_meta` and `read_memory_snapshot_chunk`, so region rows and the manifest fields answer queries while the bytes themselves stay in the lane's files — a query frame carries none of them (issue #76, roadmap R8e). |
| handle table query | The second state query (issue #74, roadmap R8c): it asks the state provider for every live handle in the run's kernel-object handle space — handle value, the kind the handle traffic spelled (thread, event, mutex, semaphore, process, heap, file, registry key, window, accelerator table), and the detail that traffic carries. The fold drops a handle the moment the run closes it, so a query issued after a `CloseHandle` answers without it. Both consumer lanes answer it — the session's typed method and a query frame on the dev socket — and every runtime owning a dev socket answers from the handle rows its own dev hooks fold, keyed to the lane whose process owns the object. The answer names its format version and the row budget it caps at. |
| threads query | The third state query's first half (issue #75, roadmap R8d): it asks the state provider for the run's thread rows — thread id, handle, entry point, exit code. The thread id is the OS number the `ApiCall` rows stamp beside their rows, so a consumer that saw an `ApiCall` event can name the thread that answered. A thread that exited keeps its row with the exit code stamped, and the main thread answers with the run's no-handle spelling, handle −2. Both consumer lanes answer it — the session's typed method and a query frame on the dev socket — replacing the `/proc` sniff. The answer names its format version and the row budget it caps at. |
| children query | The third state query's second half (issue #75, roadmap R8d): it asks the state provider for the run's child rows — host pid, handle, exit code — folded from the run's `CreateProcess` handle traffic, whose detail spells `pid=`, and stamped with the exit code the kernel32 image's `reap_child` streams beside the child's host pid. The fold drops a row the moment the run closes that child handle, while the same run's thread rows answer on. Both consumer lanes answer it — the session's typed method and a query frame on the dev socket. The answer names its format version and the row budget it caps at. |
| state tree | The whole state directory and everything under it: per-app state directories, the per-app and per-version registry JSON, the filesystem drive root, and each run's default record destination. |
| state root | The directory that roots the state tree: `~/.rine` by default, or the scratch root when one names it. |
| scratch root | The directory `RINE_STATE_DIR` names in place of `~/.rine`, holding the whole state tree. Unset, resolution is today's `~/.rine` byte for byte. |
| per-app config file | The `config.toml` in an app's state directory that keys its state. A bare `--config` shows or creates it. |
| named config file | The whole AppConfig that `--config <path>` reads for one run; the run consults no per-app config file, and its record names the file it read. |
| hermetic run | A run whose config arrives as a named config file, so it reads and persists no state tree: no per-app config file, no registry JSON, no win.ini import. Its record refuses the app state directory fallback and demands an explicit `RINE_RUN_RECORD` destination. |
| drive mapping | A `[filesystem.drives]` entry: the host directory one drive letter lands on. Mapped letters honor it, unmapped letters hang off the config's `default_root`, and a run with no filesystem section hangs every letter off the state tree's drive root. A launcher publishes the config file it read through `RINE_CONFIG_FILE`, so the guest file layer translates with the same mapping. |
| determinism section | The named config file's `[determinism]` section (issue #52): the fixed clock epoch the virtual clock starts at, and the seed driving every random value the runtime hands out (issue #55). |
| virtual clock | The one clock a kernel32 image's time exports answer from (issue #52): when the determinism section names a clock epoch, the clock starts at that epoch and steps forward one fixed stride per read, so two runs of one read sequence answer byte-identically. A run spelling no epoch answers from the host wall clock, the way the exports did before the clock landed. |
| seeded random stream | The one stream an msvcrt image's `rand` and `srand` share (issue #55): seeded at the image's first call from the determinism section's seed, when spelled, and from the host wall clock when not, then restarted by a guest's own `srand` call. One seed answers one stream twice. |
| canonical environment manifest | The three knobs `RINE_CANONICAL_OS_BUILD`, `RINE_CANONICAL_LOCALE` and `RINE_CANONICAL_CODE_PAGE` name (issue #54): the pinned OS build, locale and code page the guest reads. Both launchers validate the manifest at startup, and a malformed or contradictory knob fails the run with a diagnostic naming the offending variable. The registry runtime seeds the pinned build into `CurrentBuild` and `CurrentBuildNumber` and the pinned code page into `ACP`; the environment runtime seeds the pinned locale into the guest's `LANG`. An unset knob keeps today's default. |
| environment control | What a session hands the guest's environment view besides the store's seeded Windows variables (issue #68, roadmap R7d): the entries the session injects, and the host variables it names. The launchers publish both as `;`-separated names on `RINE_GUEST_ENV_INJECTED` and `RINE_GUEST_ENV_HOST_ALLOWLIST`, and the environment runtime reads those names while it seeds the guest store, so the kernel32 environment APIs answer them. A host variable the session leaves out hides from the guest's view while the launcher keeps it. A run naming neither knob reads the seeded Windows variables alone. |

## Windowing (user32)

| Term | Meaning |
|---|---|
| window | A top-level or child window record in the window registry, addressed by HWND. |
| top-level window | A window with no parent window; owns a backend host window. |
| child window | A window hosted inside a top-level window; never creates its own host window. |
| window class | A registered class: style bits, default procedure, background, and the control identity when the class is a built-in control. |
| built-in control | A control whose class rine registers itself: BUTTON, EDIT, STATIC. |
| control identity | Which built-in control a window is. Recorded at class registration; must not be re-derived by matching class-name strings. |
| window procedure | The guest (or rine) callback that receives a window's messages. |
| default procedure | rine's window procedure for a window whose class registered the internal default. |
| message queue | The per-thread queue of messages for a guest thread. |
| paint session | The `BeginPaint`/`EndPaint` pair: validate the update region, fill `PAINTSTRUCT`, trigger present. |
| backend adapter | The window host behind the windowing seam: `native` (winit + X11) or `emulated` (socket to an external host process). Chosen at compile time. |
| present | Publishing a window's surface to the screen. |
| composition | The path that assembles a top-level frame from window and control surfaces. |

## Graphics (gdi32)

| Term | Meaning |
|---|---|
| device context (DC) | The drawing target a guest selects objects into and draws through. Every DC has exactly one surface. |
| window DC | A DC obtained by `GetDC`/`GetWindowDC`, bound to a window's client or whole window surface. |
| paint DC | The DC `BeginPaint` hands out, valid for one paint session. |
| memory DC | A DC created by `CreateCompatibleDC`, drawing into a bitmap the guest selects. |
| surface | The pixels a DC draws into. |
| GDI object | A selectable drawing object: bitmap, brush, pen, or font. |
| selected object | The GDI object a DC currently draws with. One per kind per DC. |
| stock object | A predefined GDI object addressable by a fixed id, such as `WHITE_BRUSH`. |

## Docs & process

| Term | Meaning |
|---|---|
| export docs | The doc comment on an export: summary, `# Arguments`, `# Safety`, `# Returns`, and for `partial`/`stubbed` a "Missing implementation features" block. Parsed by tooling, so the shape is load-bearing. |
| dll-support data | The generated JSON describing per-DLL function coverage, consumed by the project website. |
| fixture | A C program under `tests/fixtures/src`, compiled to PE and run as a guest to assert end-to-end behavior. |
| build revision | The short git SHA a build stamps into its binary at compile time; `unknown` when no git tree backs the build. Carries `-dirty` when the tree carried uncommitted changes. |
| version string | The stamped version `--version` prints, as semver build metadata: `<semver>+<build revision>`. One line, stdout only; the launcher's `src/build_identity.rs` pattern describes it, and a preflight parses it to name the exact build. |
| run record | The JSON document a guest run writes. `RINE_RUN_RECORD` routes it to one of four destinations: a file path, a directory, standard output (`-`), or the app state directory (no variable set). Inside a directory the record keeps the fixed name `run-record.json`. A clean run writes it at the exit call that ends the run; a run that import resolution sinks writes it at the launcher's failure exit; and a guest that faults to a fatal signal writes it from the fault handler before `libc::_exit`. Its schema tag leads: `rine-run-record/v1`. Keys are `snake_case`. A field the run cannot name is `null`, never omitted. |
| app state directory | The directory `~/.rine/apps/<app-hash>` holds a guest's configuration, registry state, and the default run record. `config::app_dir` in `rine-types` names it for every runtime; the launcher's `ConfigManager::app_dir` names the same directory under its own root. |
| helper runtime | The 32-bit runtime (`crates/rine32`) that serves an i386 guest: the launcher hands it the x86 image and the record destination, and the helper writes its own run record with its own build identity, the i686 host triple naming it as the runtime that served the run. |
| exit seam | The libc `on_exit` callback that staged record arms. It writes the run record at the exit call that ends the run, carrying the status `exit` was called with; `atexit` cannot see that status. A fatal-signal handler writes first and leaves by `libc::_exit`, which skips the seam. |
| exec seam | Where control crosses to the guest entry point: `entry::execute` under the launcher's exception filter. The hang budget's watchdog bounds it, and the x86 helper runtime arms its own at the same crossing. Not the exit seam, which writes the run record. |
| hang budget | The seconds `[runtime] hang_budget_secs` gives the guest at the exec seam: when the budget expires with the entry point still running, rine stops the run through its own failure exit — stop report on stderr, failure exit code, staged run record — instead of waiting forever. Unset means unbounded. |
| config identity | Two runs share a config identity when their config digests match. The run record's `config` section names the config file on disk and hashes its bytes; with no file, the digest covers the default config's canonical serialization, and the same fixture and state keep the digest the same across runs. |
| log line | rine's own output from a `tracing` macro, rendered by the fmt subscriber. The lines are opt-in (issue #9). The default directive is `off`. A default run emits none. `RUST_LOG` brings them back, per level or per target. |
| user-facing report | What a failed rine command says to whoever ran it. The launcher prints one with `eprintln!`, so the log filter cannot silence it. Not a log line. |
