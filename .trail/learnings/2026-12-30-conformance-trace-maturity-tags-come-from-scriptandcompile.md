---
title: "Conformance trace maturity tags come from the staged provider .so, not source"
author: ScriptAndCompile
date: 2026-12-30
branch: main
id: l-cf77427d
scope: repo
status: active
src: agent
touches:
  - scripts/build-rine.sh
  - crates/rine/tests/conformance.rs
---

## Gotcha
- After retagging an export attribute (`#[rine_dlls::partial]` ->
  `#[rine_dlls::implemented]`), the differential lane's trace rows keep
  naming the old maturity until `./scripts/build-rine.sh` rebuilds and
  stages the provider `.so` files (`target/debug/librine64_gdi32.so`, the
  i686 ones beside `rine32`): the launcher reads the tag off the built
  DLL's export metadata, not the crate under `cargo test`. A lane run
  that looks green can be pinning stale tags.
- In the trace rows, import-binding rows only name non-implemented
  bindings; implemented exports surface on their `api-call` rows instead.
  `CreateFontA` stayed on the import-binding lane (partial); the retagged
  extent rows moved to implemented api-call rows.

## In the code:
- scripts/build-rine.sh (stages provider .so files for both arches)
- crates/rine/tests/conformance.rs (trace_rows carry the maturity tags)

## Why this matters
- The next agent verifying a retag crossed on the lane must rebuild the
  plugins first, or the report.json tags and RESULTS.md snapshot describe
  the old maturity while the source says otherwise.
