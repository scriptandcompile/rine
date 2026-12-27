---
title: "issue #112: wine_thread retires, the pins and the reserved TLS slot"
author: ScriptAndCompile
date: 2026-12-27
branch: main
id: l-e483afe0
scope: repo
status: active
src: agent
touches:
  - crates/rine/tests/conformance.rs
  - crates/rine/tests/embed_session.rs
  - conformance/baseline/divergences.txt
---

Issue #112 closed the last wine_thread divergence entries: rine's live
captures under target/conformance/wine_thread{,.x86}/ now answer wine's own
run line-for-line on both arches (x64: 802 tests executed / 3 failures,
x64 exit 3; x86: 856 / 4 failures, exit 4; the whole baseline cluster
retired). Two facts the code can't tell the next person:

- The pins are wine-11.0's own output for conformance/wine thread.c: a
  fresh WINEPREFIX run per arch. The rine leg only prints the port's
  thread.c:1436 todo cluster and its `Silenced 58 todos...` line when
  WINETEST_PLATFORM=wine reaches the guest env — the conformance lane
  injects it via RINE_GUEST_ENV_HOST_ALLOWLIST (the issue #68 knob), so a
  lane rerun without that env var silently changes what diverges.
- tls_alloc() and fls_alloc() in session_state.rs skip index 0 (Windows
  reserves TLS slot 0 for loader data), so the tls_query fixture's live
  slots are indices 1, 2 and 3 — the embed_session TLS lanes pin those
  numbers. A guest TlsAlloc never hands the app index 0.
