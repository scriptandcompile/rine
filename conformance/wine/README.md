# Vendored Wine sources — provenance and license audit

This directory carries the one ported case of the differential lane that is
not synthetic: Wine's own thread test suite, vendored from upstream under a
license audit recorded **before** the bytes were copied in (issue #83,
roadmap R9c). Everything here stays under the licenses the upstream files
carry; the audit notes below are the provenance record.

## Upstream pin

- Upstream repository: <https://gitlab.winehq.org/wine/wine>
- Pinned revision: tag **wine-10.0** — tag object `2e9cb99369e5ead9d7fe9836dcd43c05e42890bc`,
  peeled commit `b073859675060c9211fcbccfd90e4e87520dc2c2`.
- Why this tag: its `include/wine/test.h` is self-contained. The
  `STANDALONE` build carries the whole framework (`START_TEST`, `ok()`,
  `todo_wine`, `win_skip`, and a `main()` that runs the registered test
  list), and the header inline-defines `broken()`. wine-11.x's header
  splits those implementations into externs (`wine_get_thread_data` and
  friends) and drops the inline `broken()`. A vendored case on the newer
  header would then drag in Wine-internal link machinery this harness
  does not carry.

## License audit — recorded before vendoring

Both files were fetched from the pinned tag's raw URLs
(`https://gitlab.winehq.org/wine/wine/-/raw/wine-10.0/<path>`), hashed
as fetched, and read through for licensing before any copy landed here:

| Upstream path (wine-10.0) | sha256 of upstream bytes | License notice in file | Vendored as |
| --- | --- | --- | --- |
| `dlls/kernel32/tests/thread.c` | `4252b073f2e14dd3b23856e5eb22a7e15b4c451d78d7c0bb8300229547d3b1c1` | GNU LGPL 2.1-or-later, `Copyright 2002 Geoffrey Hausheer` | `thread.c` |
| `include/wine/test.h` | `5c9519b4a787e091b2dc1ee5e6199d2b70b9bc2b1a66802e20d595e5283c149e` | GNU LGPL 2.1-or-later, `Copyright (C) 2002 Alexandre Julliard` | `include/wine/test.h` |

Neither file carries a non-LGPL sub-notice, export clause, or attribution
rider; both are plain LGPL-2.1-or-later library text, pure ASCII, and
neither imports any non-LGPL code the port needs. The vendored copies keep
the upstream LGPL 2.1 headers untouched at the top of each file.

## Port notes — compile guards and trims

The vendored files compile **unchanged upstream** only against Wine's own
headers. Against this harness's MinGW cross-toolchain
(`x86_64-w64-mingw32-gcc`), each deviation sits behind an
`#if defined(__MINGW32__)` / `#if !defined(__MINGW32__)` guard whose
comment names this issue. Every guard is anchored below; no other line of
either file differs from upstream.

### `include/wine/test.h` — one guard, line 29

Upstream includes `<wine/debug.h>` only for the `__WINE_PRINTF_ATTR`
annotation. MinGW carries no `wine/debug.h`, so under `__MINGW32__` the
port defines the attribute inline and chains `winnt.h`/`wingdi.h`/
`wincon.h` instead — `wincon.h` is where this toolchain's `STANDALONE`
main's console-color block gets `ENABLE_PROCESSED_OUTPUT` and
`ENABLE_VIRTUAL_TERMINAL_PROCESSING`, and `wincon.h` needs `winnt.h` and
`wingdi.h` (for `LF_FACESIZE`) in front of it.

### `thread.c` — trims where MinGW's w32api spells no name

Wine-private spellings MinGW does not declare, per site:

1. **WoW64 TEB peek** (`test_thread_processor`): `TEB64`/`PEB64` and the
   `GdiBatchCount` field they hang off are Wine's private WoW64 layout;
   the probe runs x64 only, so the port compiles the peek out.
2. **ntdll group-information demo** (`test_thread_processor`): the
   `ThreadGroupInformation` enumerator the access-violation demo passes
   to `NtSetInformationThread` is not declared by w32api; only that one
   demonstration is compiled out — the rest of the group-affinity checks
   ride kernel32's own spellings.
3. **`test_GetCurrentThreadStackLimits`**: two checks read the TEB's
   `DeallocationStack` and `Tib.StackBase`; the port keeps the API call
   and compiles the two TEB-field checks out.
4. **`test_SetThreadStackGuarantee` — trimmed whole**: every assertion
   reads `NtCurrentTeb()->GuaranteedStackBytes`, which w32api's TEB does
   not name.
5. **`test_fpu`**: one check reads MSVC's `_SW_INVALID` fenv flag, which
   MinGW's `float.h` spells nowhere; the rest of the FPU test stays.
6. **`test_thread_info` — trimmed whole**: its ntdll information-length
   table names `THREAD_BASIC_INFORMATION` and the i386-only
   `THREAD_DESCRIPTOR_INFORMATION`, undeclared by w32api.
7. **`test_thread_description` + `THREADNAME_INFO` helper — trimmed
   whole**: `EXCEPTION_WINE_NAME_THREAD` is a Wine-private exception code
   and the `ThreadNameInformation` spellings the test queries are not in
   w32api.
8. **`test_stack` thread proc — the two `Tib.StackBase` checks
   compiled out**: the proc sits in upstream's `#ifdef __i386__` block,
   so only the x86 cross-build (issue #95) compiles it at all. Its two
   checks read the same Wine-private `Tib` spelling item 3's
   `test_GetCurrentThreadStackLimits` pair already trims, so the port
   compiles them out the same way; the stack-data check beside them
   stays.

Trimmed tests are trimmed at their **call sites** in the
`START_TEST(thread)` body as well as their definitions, so the test list
the framework `main()` drives stays consistent with what's compiled.

## How the port runs in the lane

`conformance/build.sh` cross-builds `thread.c` as
`conformance/bin/x64/wine_thread.exe` — the upstream source name compiles
unchanged under the `STANDALONE` framework `main()` the vendored header
carries, so no ported `main()` exists. The lane names the case
`wine_thread` and passes the registered test name `thread` as a guest
argument on **both** engines: the framework `main()` runs the named test
cleanly that way, and the lane's line-by-line diff stays pinned to a
stable reference 49 lines. Today the rine side cannot load the case's
import table at all, so it answers no stdout lines and exit 1, while
wine's framework prints its 49-line chatter and exits 3; every line and
the exit code ride the baseline as the coverage work retires them. The
reference engine installed here is wine 11.0; the vendored sources pin
wine-10.0 and the binary runs under it unchanged.
