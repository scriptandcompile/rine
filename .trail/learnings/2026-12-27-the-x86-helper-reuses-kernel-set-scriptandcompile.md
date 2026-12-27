---
title: the x86 helper pins its fake-TEB fs to kernel slot 13, not per-thread slots
author: ScriptAndCompile
date: 2026-12-27
branch: main
id: l-6af51503
scope: repo
status: active
src: agent
touches:
  - crates/platform/win32-dll/rine32-kernel32/src/thread.rs
  - crates/rine32/src/main.rs
  - crates/rine/src/subsys/threading.rs
---

## Decided
- The x86 thread helper's fake-TEB install pins guest threads to an explicit kernel `set_thread_area` slot: every per-guest-thread install names slot 13, the i386 user slot the run-time loader leaves alone (glibc/ld.so owns ≤12). The wine thread port's threading region spawns nested guest threads; per-thread kernel auto-allocations start where the creating thread's allocator state left off and exhaust the two kernel slots, asserting the helper mid-capture (issue #111).
- Only the process's main-thread fake TEB (crates/rine32/src/main.rs and the x64 threading subsys site) keeps the kernel auto-allocator: one install per process cannot exhaust.
## Facts (confirmed by probe on this host)
- An explicit `set_thread_area` install onto a slot that already answers a descriptor always lands — the kernel replaces the entry — and every OS thread gets its own GDT/LDT copy on context switch, so each guest thread installing slot 13 privately never sees the others' installs.
- The kernel's auto-allocator hands out only the user slots free at install time (13 then 14 here) and answers ENOSPC on a third; explicit install onto 15 (and below 13) answers EINVAL, and sweep-installing a slot ≤12 corrupts glibc's TLS and segfaults the probe.
- The valid free spelling is a user_desc with base_addr = 0 and limit = 0; a non-zero `contents` flag answers EINVAL on this kernel. Auto-allocations are never recycled.
## Watch out
- A guest thread's fs selector must be loaded after the slot-13 install; i386 host TLS rides gs, so the fs segment stays guest-TEB-only.
- Slot ≤12 must never be touched from a helper thread: the run-time loader already answers a descriptor there for the host's own TLS.
In the code: crates/platform/win32-dll/rine32-kernel32/src/thread.rs (`setup_child_teb`, `GDT_TLS_SLOT`)
