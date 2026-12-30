---
title: x86 fixture spy integration fails on main since issue 112 Sleep retag
author: ScriptAndCompile
date: 2026-12-30
branch: main
id: l-6412c4bc
scope: repo
status: active
src: agent
touches:
  - scripts/full_build.sh
  - AGENTS.md
  - crates/rine/tests/integration/dll_providers.rs
  - crates/platform/win32-dll/rine32-kernel32/src/thread.rs
---

## Gotcha
- `RINE_FIXTURE_ARCH=x86 cargo test -p rine` fails
  `dll_providers::a_call_through_a_spy_records_exactly_one_api_call_event_per_lane`
  on pushed main (issue #63's test): it asserts the built-in `Sleep`
  wrapper event keeps maturity `implemented`, true only for the x64
  built-in. Issue #112 (commit c3fb060, 2026-12-27) retagged the 32-bit
  `Sleep` to `partial` for its park-seam note, and the x86 lane has
  diverged since.
- `scripts/full_build.sh` never catches it: step 7 runs
  `cargo test --test integration -p rine` without RINE_FIXTURE_ARCH, so
  the integration suite only ever rides x64 fixtures in CI while AGENTS.md
  promises both arches.

## Why this matters
- An agent bisecting an x86 integration failure may waste a run-cycle on
  this known pre-existing divergence. It is not a #120 / R14 text track
  regression.

## In the code:
- crates/rine/tests/integration/dll_providers.rs (spy lane assertions)
- crates/platform/win32-dll/rine32-kernel32/src/thread.rs (x86 Sleep
  partial attribute), crates/platform/win64-dll/rine64-kernel32 (x64
  Sleep implemented)

## Watch out
- Fixing it is either making the spy test arch-aware or retagging x86
  Sleep — roadmap call, worth its own GitHub issue.
