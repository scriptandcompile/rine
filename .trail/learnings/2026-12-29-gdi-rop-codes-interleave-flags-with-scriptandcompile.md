---
title: GDI rop codes interleave flags with the ternary-logic byte
author: ScriptAndCompile
date: 2026-12-29
branch: main
id: l-36e18a84
scope: repo
status: active
src: agent
touches:
  - conformance/RESULTS.md
  - crates/platform/win-common/rine-common-gdi32/src/objects.rs
  - crates/platform/win-common/rine-common-gdi32/src/ops.rs
  - crates/platform/win-common/rine-common-gdi32/src/ops/constants.rs
  - crates/platform/win-common/rine-common-gdi32/src/ops/drawing.rs
  - crates/platform/win-common/rine-common-gdi32/src/ops/object_ops.rs
  - crates/platform/win32-dll/rine32-gdi32/src/ops.rs
  - crates/platform/win64-dll/rine64-gdi32/src/ops.rs
  - docs/data/dll-support.json
---

GDI rop codes interleave flags with the ternary-logic byte: DITHER (0x00000080) shares its bit with the ternary-logic field, so stock spellings like SRCCOPY (0x00CC0020) and SRCAND (0x008800C6) already carry it. Never mask DITHER before matching the rop table — mask it out of an exact miss, and strip DITHER_EXTEND (0x01000000) alone before stripping both flags, since SRCAND|DITHER_EXTEND with both bits stripped no longer matches SRCAND. Order: exact table, strip ditherextend, strip both. Found the hard way in canonical_raster_op, drawing.rs.
