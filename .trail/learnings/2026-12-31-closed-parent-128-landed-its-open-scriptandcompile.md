---
title: "closed parent #128 landed its open slices #129-#131 whole; audit acceptance against HEAD first"
author: ScriptAndCompile
date: 2026-12-31
branch: main
id: l-f846d2ea
scope: repo
status: active
src: agent
touches:
  - crates/platform/win-common/rine-common-user32/src/controls/edit_control.rs
  - tests/fixtures/src/ui/notepad_frame.c
  - crates/rine/tests/integration/ui/window.rs
---

Decided: picking up open issue #129 (the edit control's text store) found it already fully landed: a53ac3d ("closed #128") carried the acceptance of #129 and of its sibling slices #130/#131 wholesale — the parent closed with one mega-commit that landed three slices before their issues were picked up, and the sub-issues stayed open with unchecked boxes (sub-issues-completed stayed 0/3). #129 closed 2026-12-31 with evidence: the trio answers on the edit control's default-proc route (crates/platform/win-common/rine-common-user32/src/controls/edit_control.rs, WM_SETTEXT stores and invalidates through the window-text seam, WM_GETTEXT/WM_GETTEXTLENGTH read the store back with the window-text fallback for the never-set answer, all pinned by unit tests there); the notepad_frame fixture sends the trio on an edit child in both RINE_FIXTURE_ARCH lanes; EditTextStore sits beside EditFontStore in the session state bundle; both bitness DefWindowProc wrappers delegate unchanged. Both integration lanes answered 162 passed each, clippy/fmt/attribute-validator green.

Watch out: before implementing an open sub-issue under a closed parent, diff its acceptance list against HEAD first — the parent's mega-commit may already carry the slice, and re-implementing a landed one breeds churn. #130 (first paint inks the stored text) and #131 (live-X-display notepad probe) look landed the same way in HEAD (edit_control.rs WM_PAINT/paint_text and its tests; crates/rine/tests/integration/ui/window.rs test_notepad_frame_probe watching probe_window_geometry) — audit them the same way and close with evidence.

Decided: the "(A and W shapes)" acceptance phrasing survived audit by reading as guest entry shapes, not message-route decoding: GetWindowTextA/W both answer the stored row because WM_SETTEXT on the control dual-writes the window text (window_text.rs get_window_text_a_on/get_window_text_w_on); the raw UTF-16 buffers the W entry points hand into message arguments remain a run-wide limitation, recorded in the a53ac3d commit body and in def_window_proc's doc comment, out of that slice's scope.
