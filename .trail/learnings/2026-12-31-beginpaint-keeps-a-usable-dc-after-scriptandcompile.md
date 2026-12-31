---
title: BeginPaint keeps a usable DC after EndPaint retired the region
author: ScriptAndCompile
date: 2026-12-31
branch: main
id: l-8823dcb5
scope: repo
status: active
src: agent
touches:
  - crates/platform/win-common/rine-common-user32/src/device_context.rs
---

- Issue #128 chose a deliberate divergence from Win16/Win3.1: a `BeginPaint` on a
  validated (empty) update region still returns a usable DC with an empty
  `rc_paint` and `f_erase` FALSE, where Windows returned NULL for an empty region.
- Why: rine's queue model posts WM_PAINT from native redraw requests (winit
  RedrawRequested), not only from invalidation. Returning NULL there would make
  the guest pair `EndPaint` over an uninitialised PaintStruct and would leave the
  backend's own redraw lane unpainted. Win95 guests only see WM_PAINT when
  invalidated, so the NULL answer never reaches them.
- The tri-state lives in `device_context::update_regions`: no row = never painted
  (whole client rect, erase TRUE), Some(region) = invalidated, Some(None) =
  validated by `EndPaint`. If a later slice wants the Win16 NULL answer, change
  the Some(None) arm in `begin_paint_on` — but keep the usable DC reachable for
  the backend redraw lane.
