---
title: "thread suspension rides cooperative seams, not host signals"
author: ScriptAndCompile
date: 2026-12-26
branch: main
id: l-dc03c0a6
scope: repo
status: active
src: agent
touches:
  - crates/platform/win-common/rine-common-kernel32/src/thread.rs
  - crates/rine-types/src/threading.rs
---

## Decided

- A guest thread is never stopped mid-instruction: no POSIX signal, no ptrace.
  The thread row's `ThreadSuspension` (crates/rine-types/src/threading.rs)
  answers the `SuspendThread`/`ResumeThread` pair with its suspend count, and
  rine parks a host thread only at a seam it already owns: the spawn body waits
  the start gate a `CREATE_SUSPENDED` row closes before its handle enters the
  handle table, and `SuspendThread(GetCurrentThread())` parks the caller inside
  the call until a resume answers zero. A host thread running guest code past a
  seam finds no stop at the call.
- `ThreadSuspension::terminate()` is the first-to-land flag the spawn body's
  natural exit and `TerminateThread` share: whoever lands first owns the
  exit-code store, the `on_thread_exited` dev event, and the completed-signal,
  and the other returns without touching those. The `CREATE_SUSPENDED` ordering
  is load-bearing: closing the gate before inserting the handle means a parent's
  suspensions never race a body that has not parked, and a parked body can
  never miss a resume.
- The `GetCurrentThread` pseudo-handle (`HANDLE::from_raw(-2)`) resolves
  through the thread-local `CURRENT_THREAD_ROW`, set in the spawn body, because
  only a row can be suspended.
- A host thread the run never started (the guest main thread) has no row, so
  `SuspendThread(GetCurrentThread())` there answers `(DWORD)-1` with
  `ERROR_INVALID_HANDLE`; the port never exercises that shape.
