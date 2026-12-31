# Singleton inventory — every process-wide mutable static (roadmap R10a, issue #86)

This is the inventory the R10 audit (issue #86, parent issue #85) names as its
first step: every mutable static in the shipped crates, its owner, what it
records, and exactly one planned disposition. It exists so the full cost of
the per-session refactor is visible before any behavior changes, and so the
owner-comment rule under "How to keep this true" stays true straight from the
code: every static in this table carries its owner comment beside its
definition.

## How to keep this true

- A new process-wide mutable static lands only with an `// Owner:` comment
  naming its owner and its handle space (or stating that it addresses none),
  plus its disposition. Add its row to this file in the same PR.
- An R10 slice that moves a family per-session flips the family's rows to
  `moved` and drops the owner comments' "process-wide today" wording, in that
  slice's PR.

## Reading the dispositions

- **per-session (slice)** — moves inside the session's state bundle when that
  family's slice lands: R10b kernel/CRT-side families, R10c the state
  provider, R10d the window/GDI family, R10e the remaining families.
- **process-wide (reason)** — stays a process static; the reason is named.
- **thread-local** — already per thread by design (Win32 contract or host
  accessor ownership); R10 does not move these.
- **already threaded** — a resolved pointer or accessor seam over another
  row's state, not state itself.

Test-only statics — the `TEST_MUTEX` lane serializations and test counters —
are not inventoried here: they serialize tests over shared state, not run
state. The interim global-state rule that asked for them retired with the
issue #93 contract slice, and the moved-family lanes retired their
serializations with it: they construct two state structs directly and drive
`&State` seams through them, the way the `GdiState` tests do, so no test
needs a shared-static guard for a moved registry (story 17 of the
per-session spec). The one `TEST_MUTEX` the workspace keeps —
`crates/rine-dlls/src/registry.rs` — guards the published-config seams,
which are legitimately process-wide. Immutable statics (the
bitness loaders' `LOADER_ABI`, the published accessor function pointers in
`crates/rine/src/main.rs`, the built-once provider descriptors) hold no
mutable state and carry no rows. The fixture providers under
`tests/fixtures/` keep their statics to themselves.

## The kernel handle space

| Static | Module | What it records | Disposition |
|---|---|---|---|
| `HANDLE_TABLE` | retired with issue #87; the space now lives in the session's bundle (`crates/rine-types/src/session_state.rs`), and `handle_table()` resolves it | The kernel handle space itself: every `HANDLE` → `HandleEntry` row the guest's file, waitable, process, heap, registry-key, window, and accelerator APIs open or create, plus the three pre-registered I/O handles | moved (R10b, issue #87) |
| `NEXT_THREAD_ID` | retired with issue #85; the counter answers from the session's bundle through `thread_id_cell()` (`crates/platform/win-common/rine-common-kernel32/src/thread.rs`) | The counter that hands out the run's fake thread ids | moved (R10b, issue #85) |

## TLS slots

| Static | Module | What it records | Disposition |
|---|---|---|---|
| `TLS_BITMAP` | retired with issue #87; the bitmap now lives in the session's bundle (`crates/rine-types/src/session_state.rs`) | The `TlsAlloc` slot-index allocation bitmap | moved (R10b, issue #87) |
| `TLS_VALUES` | same, retired with issue #87; the bundle's TLS values map keeps a thread key per entry | Each thread's TLS slot values | moved (R10b, issue #87) — the bundle owns the values and keys them by the calling thread, so `TlsGetValue` still names the calling thread |

## Region table and default heap

| Static | Module | What it records | Disposition |
|---|---|---|---|
| `VIRTUAL_REGIONS` | retired with issue #88; the table now answers from the session's bundle through `region_table()` (`crates/platform/win-common/rine-common-kernel32/src/memory.rs`) | Every region of the guest address space the memory APIs and the loader know about; `VirtualQuery` answers from it | moved (R10b, issue #88) |
| `MAIN_IMAGE_REGION` | retired with issue #88; the guard rides the region table cell, seeding the main image's row once per bundle | Once-guard inserting the main image's record into the table | moved (R10b, issue #88; guard travels with the table) |
| `DEFAULT_HEAP` | retired with issue #88; `default_heap()` answers the run's row | The default heap's `HANDLE` — one row of the kernel handle space, taken at the first `HeapAlloc` | moved (R10b, issue #88) |

## Module table and plugin image registry

| Static | Module | What it records | Disposition |
|---|---|---|---|
| `MODULE_TABLE` | retired with issue #88; the loader answers from the session's bundle through `module_table()` (`crates/platform/win-common/rine-common-kernel32/src/process.rs`) | The loader's mapped modules; its handle space is the module handles, whose value is the module base address | moved (R10b, issue #88) |
| `DLL_PLUGINS` | retired with issue #88; the run's copy of the registry is built once into the bundle and answered through `dll_plugins()` | This image's copy of the `DllRegistry`: plugin-backed DLLs and their providers | moved (R10b, issue #88) |
| `PLUGIN_EXPORT_ADDRESSES` | retired with issue #88; `plugin_export_addresses()` answers the run's index | Plugin export address → owning module handle, the `GetModuleHandleExW(FROM_ADDRESS)` index | moved (R10b, issue #88) |
| `PLUGIN_EXPORT_INDEXED_DLLS` | retired with issue #88; `plugin_indexed_dlls()` answers which names the index has filled | Which DLL names that index has already filled | moved (R10b, issue #88) |
| `REPATCHED_PROVIDER_INSTALLS` | retired with issue #88; the counter rides the plugin registry cell (`dll_plugins_cell()`) | Provider installs the lazy re-patch pass last saw | moved (R10b, issue #88) |
| `LAST_UNIMPLEMENTED_SLOT` | retired with issue #88; `last_unimplemented_slot()` answers the run's row (`crates/rine-dlls/src/registry.rs`) | The last unimplemented lookup the registry served, named for the fault record | moved (R10b, issue #88) |

The process-wide keeps in this family — `MAIN_IMAGE`/`MAIN_IMAGE_SIZE`,
`STUB_DISPOSITION`, `UNIMPLEMENTED_EXPORT_FAULT`, and the `HOST_DEV_HOOK`,
`HOST_PROCESS_EXIT_HOOK`, and `HOST_DLL_PROVIDER_CONFIG` install slots in
`crates/rine-dlls/src/dynamic_provider.rs` — each carry exactly one row in
"Statics that stay process-wide" below.

## Version globals

| Static | Module | What it records | Disposition |
|---|---|---|---|
| `VERSION` | retired with issue #89; `set_version`/`get_version` answer the run's row through its session state bundle (`crates/rine-types/src/os.rs`) | The spoofed `VersionInfo` every version API answers from | moved (R10b, issue #89) |

## Window, class, GDI, device-context, paint, accelerator, and message registries

| Static | Module | What it records | Disposition |
|---|---|---|---|
| `WINDOW_MANAGER` | retired with issue #91; the bundle's window cell answers through `window_manager()` (`crates/rine-types/src/windows/user32.rs`) | The window handle space: `HWND` → window state, control ids, the next-hwnd counter, focus and foreground rows | moved (R10d, issue #91) |
| `WINDOW_CLASS_REGISTRY` | retired with issue #91; the bundle's class cell answers through `window_class_registry()` | The registered window classes keyed by name | moved (R10d, issue #91) |
| `PAINT_SESSIONS` | retired with issue #91; the bundle's `PaintSessions` cell answers its run's paint rows (`crates/platform/win-common/rine-common-user32/src/device_context.rs`) | Live paint sessions: `HDC` → window begun for | moved (R10d, issue #91) |
| `UPDATE_REGIONS` | the bundle's `UpdateRegions` cell beside the paint rows (`crates/platform/win-common/rine-common-user32/src/device_context.rs`) | The update region an `InvalidateRect` recorded per window: `HWND` → region + erase flag, answered by `BeginPaint` and retired by `EndPaint` (issue #128) | session-state cell |
| `ACCELERATOR_CACHE` | retired with issue #91; the bundle's `AcceleratorState` cell caches its run's loaded tables (`crates/platform/win-common/rine-common-user32/src/accelerator.rs`) | Loaded accelerator tables, keyed by owning image + ordinal base | moved (R10d, issue #91) |
| `SHIFT_DOWN` / `CONTROL_DOWN` / `ALT_DOWN` | retired with issue #91; the modifier snapshot rides the same `AcceleratorState` cell | The modifier-key snapshot accelerator matching reads | moved (R10d, issue #91) |
| `REGISTERED_MESSAGES` | retired with issue #91; the bundle's `RegisteredMessages` cell owns its run's id space (`crates/platform/win-common/rine-common-user32/src/message_registration.rs`) | `RegisterWindowMessage` names → assigned message ids | moved (R10d, issue #91) |
| `STORE` (edit: fonts + text rows; static: fonts; button: font + pressed) | retired with issue #91; each control module's store rides its own bundle cell (`EditFontStore`, `EditTextStore`, `StaticFontStore`, `ButtonStateStore`) | Control state keyed by `HWND` | moved (R10d, issue #91; text row gained by issue #128) |
| `INIT` | retired with issue #91; the bundle's `ClassRegistrationGuard` cell guards its own class registry (`crates/platform/win-common/rine-common-user32/src/class_registration.rs`) | Once-guard registering the built-in classes into the class registry | moved (R10d, issue #91; guard travels with the registry) |
| `LOCAL_GDI_STATE` | retired with issue #91; the bundle's `Mutex<GdiState>` cell answers through `host_gdi_state_cell()` and the `rine_gdi_state_acquire` accessor (`crates/platform/win-common/rine-common-gdi32/src/state.rs`) | The single GDI/device-context handle space: the DC table, the object handle allocator, selected objects, window surfaces | moved (R10d, issue #91) |
| `SHARED` → `LOCATED` | retired with issue #91; the fn-local resolves the host's accessor once and re-calls it on each use | This image's resolved pointer to the host's `rine_gdi_state_acquire` accessor | already threaded (accessor seam over the bundle's GDI cell) |
| `CACHE` (font faces) | `crates/platform/win-common/rine-common-gdi32/src/fonts.rs` | Host font faces by family/weight/italic | process-wide — a pure cache of host font faces; no GDI handle-space rows live here |
| `LAST_ERROR` (dialogs) | retired with issue #91; the bundle's `DialogLastError` cell answers the run's `CommDlgExtendedError` cell (`crates/platform/win-common/rine-common-comdlg32/src/error.rs`) | `CommDlgExtendedError` cell | moved (R10d, issue #91) |
| `ANSI_CODE_PAGE` | retired with issue #92; the bundle's `OnceLock<u32>` cell answers the ACP through `ansi_code_page()` (`crates/platform/win-common/rine-common-user32/src/char_navigation.rs`) | The ACP cached from the hermetic registry's `Nls\CodePage` key | moved (R10e, issue #92) |
| `THREAD_MESSAGE_QUEUE` | `crates/platform/win-common/rine-common-user32/src/queue_core.rs` (thread_local) | Each thread's message queue | thread-local (Win32 contract) |
| `WINIT_BACKEND` | `crates/platform/win-common/rine-common-user32/src/backend/runtime.rs` (thread_local) | Each thread's window-backend state | thread-local |

This family's process-wide keeps — `CURSOR_PROVIDER` and the two `ENABLED`
debug-log switches in `message_queue.rs` and `backend/logging.rs` — each
carry exactly one row in "Statics that stay process-wide" below.

## Environment and hermetic registry store

| Static | Module | What it records | Disposition |
|---|---|---|---|
| `ENV` | retired with issue #92; the bundle's `Mutex<EnvStore>` cell answers through `env_store()` (`crates/platform/win-common/shared/environment-runtime/src/lib.rs`) | The run's environment store: host allowlist seeds plus injected config/session values | moved (R10e, issue #92) |
| `ENV_BLOCK_W` | retired with issue #92; the bundle's `EnvironmentBlockCell` answers through `environment_block_cell()` (`crates/platform/win-common/rine-common-kernel32/src/environment.rs`) | The cached wide environment block `GetEnvironmentStringsW` answers | moved (R10e, issue #92) |
| `REGISTRY_STORE` | retired with issue #92; the bundle's `RegistryCell` answers through `registry_store()` (`crates/platform/win-common/shared/registry-runtime/src/lib.rs`) | The hermetic registry store the `Reg*` APIs answer from | moved (R10e, issue #92) |

## Virtual clock

| Static | Module | What it records | Disposition |
|---|---|---|---|
| `CLOCK` | retired with issue #92; the bundle's `VirtualClock` cell answers through `clock()` (`crates/platform/win-common/rine-common-kernel32/src/date_time.rs`) | This image's `VirtualClock`, built from the config the launcher published | moved (R10e, issue #92) |
| `PROCESS_START` | retired with issue #92; the run-start instant rides the cell's `VirtualClock` | The run's start instant, the `GetTickCount` baseline when no clock epoch is spelled | moved (R10e, issue #92) |

## CRT tables

| Static | Module | What it records | Disposition |
|---|---|---|---|
| `MAIN_ARGS` / `WIDE_MAIN_ARGS` | retired with issue #92; the bundle's `ArgsCell` answers through `cached_main_args()` and `cached_wide_main_args()` (`crates/platform/win-common/rine-common-msvcrt/src/args.rs`) | The `argc`/`argv`/`envp` arrays `main` gets | moved (R10e, issue #92) |
| `CMD_LINE` | retired with issue #92; the bundle's `CmdLineCache` cell answers through `cached_cmd_line()` (`crates/platform/win-common/rine-common-kernel32/src/process.rs`) | The `GetCommandLine*` strings cached from argv | moved (R10e, issue #92) |
| `COMMODE_PTR` / `FMODE_PTR` / `INITENV_PTR` / `WINITENV_PTR` / `WCMDLN_STRING` / `WCMDLN_PTR` | retired with issue #92; the bundle's `DataCells` answers through `data_cells()` (`crates/platform/win-common/rine-common-msvcrt/src/data_cells.rs`) | The CRT data cells: `_commode`, `_fmode`, `_environ`, `_wenviron`, `_wcmdln` | moved (R10e, issue #92) |
| `ONEXIT_HANDLERS` / `ONEXIT_DRAINED` | retired with issue #92; the bundle's `OnExitChain` answers through `on_exit_chain()` (`crates/platform/win-common/rine-common-msvcrt/src/crt_support.rs`) | The `_onexit` chain and its drain flag | moved (R10e, issue #92) |
| `CRT_LOCKS` | retired with issue #92; the bundle's lock table answers through `crt_locks()` (`crates/platform/win-common/rine-common-msvcrt/src/crt_support.rs`) | The CRT `_lock`/`_unlock` table | moved (R10e, issue #92) |
| `FAKE_IOB_32` / `FAKE_IOB_64` | retired with issue #92; the bundle's `FakeIobTables` answers through `fake_iob_tables()` (`crates/platform/win-common/rine-common-msvcrt/src/crt_support.rs`) | The fake `FILE` structs standing in for stdin/stdout/stderr | moved (R10e, issue #92) |
| `APP_TYPE` | retired with issue #92; the bundle's `AppTypeCell` atomic answers through `app_type_cell()` (`crates/platform/win-common/rine-common-msvcrt/src/crt_support.rs`); the tree's one `static mut` retired | The `_get_app_type`/`_set_app_type` cell — the tree's one `static mut` | moved (R10e, issue #92) |
| `USER_MATH_ERR_HANDLER` | retired with issue #92; the bundle's `MathErrHookCell` answers through `user_math_err_hook()` (`crates/platform/win-common/rine-common-msvcrt/src/crt_support.rs`) | The CRT math error hook slot | moved (R10e, issue #92) |
| `SHARED_STREAM` | retired with issue #92; the bundle's `Mutex<RandStream>` cell answers through `shared_stream()` (`crates/platform/win-common/rine-common-msvcrt/src/random.rs`) | The run's seeded `rand`/`srand` stream | moved (R10e, issue #92) |
| `LCONV` | retired with issue #92; the bundle's `LconvCell` answers through `lconv_cell()` (`crates/platform/win-common/rine-common-msvcrt/src/locale.rs`) | The C-locale `lconv` table | moved (R10e, issue #92) |
| `LC_CODEPAGE` | retired with issue #92; the bundle's `SyncPtr` data cell answers through `lc_codepage_cell()` (`crates/platform/win-common/rine-common-msvcrt/src/locale.rs`) | The `_get_current_lc_code_cp` data cell | moved (R10e, issue #92) |
| `CRT_ALLOCATIONS` | retired with issue #92; the bundle's `AllocationTracker` cell answers through `crt_allocations()` (`crates/platform/win-common/rine-common-msvcrt/src/memory.rs`) | The CRT allocation tracker dev tools read | moved (R10e, issue #92) |
| `STRERROR_BUF` | `crates/platform/win-common/rine-common-msvcrt/src/string.rs` (thread_local) | Each thread's `strerror` buffer | thread-local |

## State-provider tables (dev bridge)

The dev bridge's provider tables fold the run's traffic into rows the dev
socket answers (issue #73's pattern). They now live in the session's
state bundle as one `ProviderStore` cell (issue #90, roadmap R10c): the
cell keys the rows to the session that owns the run, the (host-local,
key) lanes inside each table keep the launcher's address space and the
x86 helper's separate, and rows relayed from the helper fold into the
relaying session's store, where that session's typed queries and
dev-socket query frames answer them beside its own.

| Static | Module | What it records | Disposition |
|---|---|---|---|
| `MEMORY_REGIONS` | `crates/rine-dev-bridge/src/provider.rs` | Region rows folded from the run's alloc/free traffic | moved into the bundle as the `ProviderStore` cell (R10c, issue #90); no process-wide static remains |
| `HANDLE_TABLE` (bridge) | same file | Kernel-handle rows, with the kind naming the handle space | same fold |
| `WINDOW_TABLE` | same file | Window rows folded from the run's window traffic | same fold |
| `GDI_TABLE` | same file | GDI object rows folded from the run's object traffic | same fold |
| `THREAD_TABLE` | same file | Thread rows stamped beside the run's `GetCurrentThreadId` answers | same fold |
| `CHILD_TABLE` | same file | Child-process rows folded from `CreateProcess` handle traffic | same fold |
| `TLS_TABLE` | same file | Allocated TLS slot indices | same fold |
| `FAKE_BLOCKS` | same file | The run's fake TEB/PEB block addresses | same fold |

## The session's state bundle (R10b, issue #87)

The two families above moved inside it. The statics that reach it, in order
of how they get there:

| Static | Module | What it records | Disposition |
|---|---|---|---|
| `ACTIVE_SESSION_STATE` | `crates/rine-types/src/session_state.rs` | The install slot holding the active session's bundle, so the host's `rine_session_state_acquire` accessor hands it out | process-wide (the one install slot the family keeps; it addresses no handle space itself, and the session owns what it points at) |
| `LOCAL_SESSION_STATE` | same file (fn-local) | This image's private bundle, standing in for the retired R10b statics where no host accessor resolves: unit tests, statically linked tools, and provider images the host never installs a run for | process-wide (fallback of the retired statics) |
| `LOCATED` (session accessor) | same file (fn-local) | This image's resolved pointer to the host's session accessor | already threaded (accessor seam over `ACTIVE_SESSION_STATE`; the bundle address itself is never cached, so the answer follows the installed session) |
| `cells` (`SessionState`'s type-keyed map) | same file | The bundle's family cells: the region table, default heap, module table, plugin image registry, spoofed Windows version and the dev state provider's row tables, each family naming its rows with its own cell type (`SessionState::cell`) | the bundle owns it (R10b, issues #88 and #89; R10c, issue #90); no process-wide static remains for the family |

The run-claim guard `FIRST_SESSION_RUN` (`crates/rine/src/session.rs`) retired with the contract step (issue #93): every registry it stood over now lives in the bundle above, a process attempts another run after one failed before entry, and an entered guest still ends the process at the exit seam.

## Statics that stay process-wide (named reasons)

| Static | Module | Reason it stays process-wide |
|---|---|---|
| `DEV_HOOK` | `crates/rine-types/src/dev_hooks.rs` | The one global dev hook (glossary: one per process); R10 does not split it |
| `HOST_CHANNEL_HOOK` | `crates/rine-dev-bridge/src/lib.rs` | The dev bridge/socket: one bridge serves the process's providers |
| `VERSION` (build identity) | `crates/rine/src/build_identity.rs` | Build identity: one stamp describes the build, not a run |
| `DIALOG_POLICY` | `crates/rine/src/subsys/dialogs.rs` | Published config seam: resolved before PE entry, read by the dialog images after |
| `TRANSLATOR` | `crates/rine-types/src/filesystem.rs` | Published config seam: the path translator is built once from the run config file's drive mappings, before any file opens |
| `DLL_PROVIDER_CONFIG` + `HOST_DLL_PROVIDER_CONFIG` | `crates/rine-types/src/dll_providers.rs`, `crates/rine-dlls/src/dynamic_provider.rs` | Published config seam (issue #59): the launcher publishes the run's dll config before opening providers |
| `PROCESS_EXIT_HOOK` + `HOST_PROCESS_EXIT_HOOK` | `crates/rine-types/src/process_exit_hook.rs`, `crates/rine-dlls/src/dynamic_provider.rs` | Published seam (ADR-0001): the host's exit-code stage, installed into each plugin image |
| `STUB_DISPOSITION`, `UNIMPLEMENTED_EXPORT_FAULT` | `crates/rine-dlls/src/registry.rs` | Published config seams (ADR-0001, issue #32): published before the guest runs, read at fallback-slot call time |
| `HOST_DEV_HOOK` | `crates/rine-dlls/src/dynamic_provider.rs` | Published seam: each provider installs a copy of the host's one dev hook |
| `STAGED_RECORD`, `RECORD_WRITTEN`, `EXIT_SEAM` | `crates/rine-types/src/run_record.rs` | The run-record staging slot that feeds the exit seam: staged once before PE entry, written at the exit call |
| `UNHANDLED_EXCEPTION_FILTER`, `FAULT_HANDLER_GUARD`, `FAULT_DISPATCHER_CLAIMED` | `crates/platform/win-common/rine-common-kernel32/src/process.rs` | One fault dispatcher per process: the harness crash path (`SetUnhandledExceptionFilter` → `TerminateProcess`, exit 133) rides the process signal chain |
| `MAIN_IMAGE` / `MAIN_IMAGE_SIZE` | same file | The launcher's published environment names this process's main image; one image per process |
| `CURSOR_PROVIDER`, `ENABLED` (user32 log toggles) | user32 files above | Host-environment switches, chosen outside the run; no run-state rows |
| `HOST_ACCESSORS` | `crates/rine-types/src/last_error.rs` | Already threaded: one host binary owns the shared thread-local last-error storage per process |
| `SNAPSHOT_WRITE_SEQ` | `crates/rine-dev-bridge/src/provider.rs` | Counter disambiguating the exit-time snapshot's temp directories inside one process: one run writes its snapshot at the exit seam, and two writers inside the suite (the manifest lanes, issue #100) must never share a directory |
| `STDOUT_UNBUFFERED` + `STDERR_UNBUFFERED` | `crates/platform/win-common/rine-common-msvcrt/src/stdio.rs` | The msvcrt stdio `_IONBF` flag (issue #106) names its answer on the host libc's own buffers for the process's standard streams: the host libc owns what the flag steers, so the mode state stays with it |


## Already-threaded last-error storage

`LOCAL_LAST_ERROR` (`crates/rine-types/src/last_error.rs`, thread_local) is
each thread's Win32 last-error value in this image's storage; the host
accessors export one shared value per thread across all images (issue #5).
Disposition: thread-local — R10 does not move it.
