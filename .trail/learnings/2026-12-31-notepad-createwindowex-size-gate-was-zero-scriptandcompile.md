---
title: "notepad CreateWindowEx size gate was zero, not the CW_USEDEFAULT sentinel"
author: ScriptAndCompile
date: 2026-12-31
branch: main
id: l-f055d4d6
scope: repo
status: active
src: agent
touches:
  - crates/platform/win-common/rine-common-user32/src/window_lifecycle.rs
---

decided   resolve_window_rect now treats a top-level CreateWindowEx that passes 0 for nWidth or nHeight as asking for the system default size (500x250), alongside the CW_USEDEFAULT sentinel it already mapped.

   the windows 95 notepad creates its main window with WS_OVERLAPPEDWINDOW (0xcf0000), x=CW_USEDEFAULT, and literally 0 for width and height — Win16 shipped CW_USEDEFAULT as 0, and the notepad carries that habit. The old seam only recognized 0x8000_0000 as the sentinel, so the guest window came up 500x0 and the backend clamp turned it into the 500x1 stub the WM happily mapped.

watch out   the size bug hid behind the frame-extent work: _NET_FRAME_EXTENTS on this desktop is 0,0,32,0 and the native fit loop was answering correctly — the guest model itself was wrong. A temporary RINE_DIAG_CREATE eprintln in the rine32 CreateWindowExA export printed the raw guest arguments and named the gate in one run; reach for that before measuring X geometry again.

ruled out   WM frame extents and the create_window pending_outer_fit path were fine — the probe fixture calling CreateWindowExA with all four CW_USEDEFAULT opened 500x250 on screen.
