---
title: "Text render pitch bit follows the stock-record pitch spelling, not Win32 PITCH_*"
author: ScriptAndCompile
date: 2026-12-29
branch: main
id: l-bf5c55ee
scope: repo
status: active
src: agent
touches:
  - crates/platform/win-common/rine-common-gdi32/src/fonts.rs
  - crates/platform/win-common/rine-common-gdi32/src/global.rs
  - crates/platform/win-common/rine-common-gdi32/src/lib.rs
  - crates/platform/win-common/rine-common-gdi32/src/ops.rs
  - crates/platform/win-common/rine-common-gdi32/src/ops/object_ops.rs
  - crates/platform/win-common/rine-common-gdi32/src/ops/text.rs
  - crates/platform/win-common/rine-common-user32/src/composition.rs
---

## Decided
- The shared text renderer's pitch field carries the `lfPitchAndFamily` low
  byte verbatim, and its fixed-pitch test uses the bit the issue #118 stock
  font records spell it with (`FIXED_PITCH = 0x01`, alongside `FF_MODERN`).
  The Win32 `CreateFont*` spelling of the same request (`PITCH_FIXED =
  0x0002`) was ruled out: the stock records landed before with the legacy
  spelling, and one encoding across stock records and `WM_GETFONT` answers
  keeps the fixed fonts (which are stock records) resolving down the
  monospace chain.
## Watch out
- `DEFAULT_GUI_FONT` carries `FF_SWISS | VARIABLE_PITCH` (0x22), so a pitch
  test that reads `0x02` as fixed would send the default GUI font down the
  monospace chain.
- The stock `DEFAULT_GUI_FONT` answer feeding a control's default text
  render lives in the user32 composition path, not in the controls'
  `WM_GETFONT` answer: a `WM_GETFONT` handle is engine-internal, so the
  differential lane can never compare the stock handle across engines, and
  the composition fallback is where the draw actually reads the record.
## In the code:
- crates/platform/win-common/rine-common-gdi32/src/fonts.rs (TextRender
  pitch field, `PITCH_FIXED`, `linked_families`)
- crates/platform/win-common/rine-common-user32/src/composition.rs
  (`control_text_render`, `control_text_position`)
