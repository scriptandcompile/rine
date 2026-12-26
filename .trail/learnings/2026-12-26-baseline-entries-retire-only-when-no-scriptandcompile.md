---
title: baseline entries retire only when no arch diverges; a vacuous match never retires alone
author: ScriptAndCompile
date: 2026-12-26
branch: main
id: l-3f3e7f16
scope: repo
status: active
src: agent
touches:
  - conformance/RESULTS.md
  - crates/platform/win-common/rine-common-kernel32/src/thread.rs
  - crates/platform/win32-dll/rine32-kernel32/src/thread.rs
  - crates/platform/win64-dll/rine64-kernel32/src/thread.rs
  - crates/rine-types/src/handles/handle_tables.rs
  - crates/rine-types/src/threading.rs
  - docs/data/dll-support.json
  - roadmap.md
  - conformance/baseline/divergences.txt
---

- `conformance/baseline/divergences.txt` keys entries by case + check site, one entry shared by every arch; the lane reports ready-to-retire rows per arch, and the lane test `ready_to_retire_rows_land_per_arch_never_hiding_a_retirement_behind_the_other_archs_divergence` pins the rule: cut an entry only when no arch diverges at that site.
- A site can report ready on one arch vacuously: x64 flags `wine_thread:stdout/line-50` only because the x64 wine reference capture itself ends at line 49, so `<no line>` matches `<no line>` past both captures. Cutting it would unbaseline x86 still-diverging line-50 and fail the lane. Do not retire on a single-arch flag.
