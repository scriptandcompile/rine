---
title: "NOTEPAD.exe first-frame probe: caption chain runs but the caption lands empty"
author: ScriptAndCompile
date: 2026-12-31
branch: main
id: l-42a1c9d8
scope: repo
status: active
src: agent
touches:
  - crates/rine/examples/dev_listen.rs
---

- Manual NOTEPAD.exe run (loader a53ac3d, dev-socket lane, example
  crates/rine/examples/dev_listen.rs): the guest reaches its own
  GetMessage/TranslateMessage/DispatchMessageA loop — no stall — and
  calls SetWindowTextA [partial] -> TRUE right before ShowWindow, after
  a caption-building chain LoadStringA -> LocalAlloc -> lstrcmpA/
  lstrcpyA/lstrcatA.
- Observed on the X display (DISPLAY=:0, WM_CLASS "rine32" client
  window): WM_NAME/​_NET_WM_NAME exist but are empty STRINGs, and stay
  empty through the pump. The same display shows the notepad_frame
  fixture's caption live ("Notepad Caption Answer"), so the
  guest-set-caption-to-WM_NAME mechanism (SetWindowTextA before
  ShowWindow, pending native title) works; only the real guest's caption
  CONTENT stays empty.
- Suspicious row beside it: the HeapAlloc serving the caption chain's
  LocalAlloc is size:1. Not yet pinned down: whether the guest's string
  chain writes into that one-byte buffer (our LocalAlloc size handling
  suspect) or the SetWindowTextA targets the edit child — the ApiCall
  lane does not record pointer arguments for partial exports, so hwnd
  and string are invisible there.
- Next slice entry point: pin the caption chain with a fixture that
  builds a title via LoadStringA+LocalAlloc+lstrcatA and assert the
  buffer size the LocalAlloc answered.
