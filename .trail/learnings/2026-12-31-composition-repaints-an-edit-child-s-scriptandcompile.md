---
title: "Composition repaints an edit child's client area, so its own paint ink never reaches the frame"
author: ScriptAndCompile
date: 2026-12-31
branch: main
id: l-cb8134bd
scope: repo
status: active
src: agent
touches:
  - crates/platform/win-common/rine-common-user32/src/composition.rs
  - crates/platform/win-common/rine-common-user32/src/controls/edit_control.rs
  - crates/platform/win-common/rine-common-user32/src/device_context.rs
---

## Decided
- What the screen shows of an edit control's text row is the composition module's control-text draw, not the control's own paint: composition blits a child control's surface into the top-level frame, then draws that control's chrome over it — for an EDIT child a white client fill, a frame, and the row taken from the window text. The control's own BeginPaint ink therefore lands on the child's own surface and gets covered inside the composed frame; the row appears there only because the control's WM_SETTEXT dual-writes the window text.
- Consequence for the caret and scroll-bar slices that follow: anything drawn through an EDIT child's paint DC is invisible in the frame unless the composition seam learns it too. Verify which seam the visible pixels come from before chasing a paint-path bug.

## In the code:
- crates/platform/win-common/rine-common-user32/src/composition.rs (blit_window_surface then draw_control), crates/platform/win-common/rine-common-user32/src/controls/edit_control.rs (paint_text), crates/platform/win-common/rine-common-user32/src/device_context.rs (begin_paint_on / end_paint_on presents the owning top-level).
