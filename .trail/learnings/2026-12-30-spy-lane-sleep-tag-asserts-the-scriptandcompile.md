---
title: "Spy-lane Sleep tag asserts the built-in's own tag per arch"
author: ScriptAndCompile
date: 2026-12-30
branch: main
id: l-b94652a4
scope: repo
status: active
src: agent
touches:
  - ".github/workflows/ci.yml"
  - crates/rine/tests/integration/dll_providers.rs
  - scripts/full_build.sh
  - crates/platform/win32-dll/rine32-kernel32/src/thread.rs
  - crates/platform/win64-dll/rine64-kernel32/src/thread.rs
---

## Decided
- The dll_providers spy-lane test now expects the built-in `Sleep` tag of the arch whose fixtures the run rides: `implemented` on x64, `partial` on x86. The 32-bit `Sleep` stays `partial` until the thread-seam park-seam work (issue #112) promotes it — that retag is a roadmap call, and the fix for issue #121 deliberately left the tag alone.
- Both build gates ride x86 fixture integration now: `scripts/full_build.sh` runs the integration suite twice (x64 then x86), and the ci.yml x86 step's filter gained `dll_providers::`, so a cross-arch export-tag drift fails a gate instead of landing on main.

## Tried and ruled out
- Retagging the 32-bit `Sleep` to `implemented` so both arches matched the old hardcoded assertion: ruled out. The tag names a missing implementation feature (the sleep's seam reads no instruction pointer), not a fixture tag.

## Watch out
- If the thread-seam work promotes the 32-bit `Sleep` tag, update the per-arch `expected_tag` branch in the spy-lane test at the same time — its x86 assertion goes red the day the tag changes.
- The x86 integration suite passed in full at issue #121's fix (155 lanes, two known ignores), which is why full_build.sh rides the whole x86 suite unfiltered; if x86 lanes go flaky again, ci.yml's filtered x86 step is the narrower gate.

In the code:
- crates/rine/tests/integration/dll_providers.rs — per-arch `expected_tag` in the spy-lane Sleep assertion
- crates/platform/win32-dll/rine32-kernel32/src/thread.rs — the x86 `Sleep` `partial` attribute that stays
- crates/platform/win64-dll/rine64-kernel32/src/thread.rs — the x64 `implemented` attribute
- .github/workflows/ci.yml — x86 step filter includes dll_providers::
- scripts/full_build.sh — integration suite runs for both fixture arches
