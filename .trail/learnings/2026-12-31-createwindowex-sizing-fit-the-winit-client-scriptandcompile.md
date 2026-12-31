---
title: "CreateWindowEx sizing: fit the winit client to the decorated frame"
author: ScriptAndCompile
date: 2026-12-31
branch: main
id: l-3139b297
scope: repo
status: active
src: agent
touches:
  - Cargo.lock
  - crates/platform/win-common/rine-common-user32/src/backend/native.rs
  - crates/rine/Cargo.toml
  - crates/rine/tests/integration/ui/window.rs
---

Win32 spells CreateWindowEx width/height as the whole window, but winit 0.30 sizes only the undecorated client and dropped set_outer_size entirely — so a 640x480 guest window came up 640x480-plus-titlebar on screen. Fix in backend/native.rs: create_window queues the requested size in pending_outer_fit, and fit_outer_sizes runs from the pump app's about_to_wait: once the window maps, it reads _NET_FRAME_EXTENTS straight from X (x11rb) and shrinks the winit client by the decorated frame; set_window_rect and the Resized handler then add frame_extents back so guest-side window/client rects keep answering at the requested size. A run with no window manager (CI uses a bare Xvfb) gains no extents at all, and after OUTER_FIT_ATTEMPTS pumps the client just keeps the requested size — visible size equals requested size either way, which is the invariant. The regression guard is the window_geometry fixture: the probe holds a visible 320x240 window for ~2s of PeekMessage/Sleep beats while the test process itself polls the X display (x11rb dev-dep in crates/rine) for outer size == client + _NET_FRAME_EXTENTS == 320x240. That test only bites the WM fit path on machines that run a window manager; on CI's bare Xvfb it pins the fallback. Both arches share this single common-crate path; the emulated socket window host (winit 0.28, which still has set_outer_size) was left alone.
