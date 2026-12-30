---
title: "Stubbing a guest's missing imports lands in three crates and two checks"
author: ScriptAndCompile
date: 2026-12-30
branch: main
id: l-720e4d3f
scope: repo
status: active
src: agent
touches:
  - crates/platform/win-common/rine-common-comdlg32/src/lib.rs
  - crates/platform/win-common/rine-common-gdi32/src/lib.rs
  - crates/platform/win-common/rine-common-gdi32/src/ops.rs
  - crates/platform/win-common/rine-common-gdi32/src/ops/object_ops.rs
  - crates/platform/win-common/rine-common-user32/src/lib.rs
  - crates/platform/win32-dll/rine32-comdlg32/src/lib.rs
  - crates/platform/win32-dll/rine32-gdi32/src/ops.rs
  - crates/platform/win32-dll/rine32-user32/src/lib.rs
  - crates/platform/win64-dll/rine64-comdlg32/src/lib.rs
  - crates/platform/win64-dll/rine64-gdi32/src/ops.rs
---

## Decided
- A guest import that is only missing at load time gets the three-layer stub: one safe `snake_case` function per entry in the common crate (`crates/platform/win-common/rine-common-<dll>/src/…`), re-exported to the crate root and via `ops.rs`, plus a thin `#[rine_dlls::stubbed]` wrapper in each bitness crate (`extern "win64"` for x64, `extern "stdcall"` for x86). The wrapper converts pointer args to the common signature; the common function ignores them and answers the documented Win32 failure value (0/NULL/`BOOL::FALSE`/`-1`), never a fake success.
- The doc comment must carry a `Missing implementation features:` block or `scripts/check-attribute-metadata.py` fails; the wrapper's doc repeats it.

## Checks to run
- `python3 scripts/check-attribute-metadata.py` and `python3 scripts/generate-dll-support.py` (writes `docs/data/dll-support.json`, the coverage map).
- `cargo clippy -p rine{32,64}-<dll> --target i686-unknown-linux-gnu --all-targets -- -D warnings`: clippy::too_many_arguments fires on Win32 signatures with >7 params, so wrappers like `TabbedTextOutA` need `#[allow(non_snake_case, clippy::too_many_arguments)]`.
- `./scripts/build-rine.sh` then `objdump -T target/{debug,i686-unknown-linux-gnu/debug}/librine32_<dll>.so` confirms the exports reach the staged provider `.so`.

## How to find the list
- `objdump -p` the guest binary, then diff its import names against `docs/data/dll-support.json` per arch: `MISSING` rows are what block the load. Windows 95 notepad reached 0 missing after this batch (127 imports: 28 implemented, 58 partial, 41 stubbed).
