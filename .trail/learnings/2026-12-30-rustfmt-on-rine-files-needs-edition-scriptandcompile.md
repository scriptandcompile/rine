---
title: Rustfmt on rine files needs --edition 2024 and still churns some committed hunks
author: ScriptAndCompile
date: 2026-12-30
branch: main
id: l-1f94f292
scope: repo
status: active
src: agent
touches:
  - crates/platform/win-common/rine-common-gdi32/src/lib.rs
  - crates/platform/win-common/rine-common-gdi32/src/ops.rs
  - crates/platform/win-common/rine-common-gdi32/src/ops/print_job.rs
  - crates/platform/win32-dll/rine32-gdi32/src/ops.rs
  - crates/platform/win64-dll/rine64-gdi32/src/ops.rs
  - docs/data/dll-support.json
  - crates/platform/win-common/rine-common-gdi32/src/state.rs
---

## Decided
- Format single files with `rustfmt --edition 2024 <file>` — the 2024-12-26 learning's `--edition 2021` command no longer resolves the workspace: `crates/platform/win-common/rine-common-gdi32/src/state.rs` uses a let-chain that edition 2021 cannot parse, so rustfmt bails without writing anything.
- Even file-scoped, current rustfmt churns committed hunks in this crate: the `pub use global` block in `src/lib.rs`, `src/fonts.rs`, and `src/ops/drawing.rs` get rewrapped. Revert those hunks by hand after formatting, as the older learning says.

## Tried and ruled out
- `cargo fmt` whole-crate: churns far more, ruled out already.
