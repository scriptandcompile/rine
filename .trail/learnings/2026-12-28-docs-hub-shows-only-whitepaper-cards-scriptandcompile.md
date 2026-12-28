---
title: Docs hub shows only whitepaper cards
author: ScriptAndCompile
date: 2026-12-28
branch: main
id: l-252cca5b
scope: repo
status: active
src: agent
touches:
  - docs/technical.html
  - docs/windows-host.html
  - crates/rine/tests/integration/fault_record.rs
  - crates/rine/tests/integration/disposition.rs
---

## Decided
- docs/technical.html's hub-grid carries only the Whitepaper walkthrough cards; the DLL support matrix and dev app tour stay linked from every page's site-nav instead. A user removed those two cards; re-adding them re-does removed work.
- Each whitepaper (windows-host, dll-machinery, conformance, crash-handling, pe-loader) cross-links its siblings exactly once, and its meta chips name only the version and date written against.

## Bug cause found in docs
- docs/windows-host.html first claimed a crashed guest exits 133. Wrong: the crash lane exits 128 plus the fatal signal's number — access violation 139, illegal instruction 132, trap 133 (crates/rine/tests/integration/fault_record.rs); only the aborting fallback-stub lane leaves 134 (FAULT_ENDED_EXIT_CODE in crates/rine/tests/integration/disposition.rs). A new page quoting crash exit codes should copy from crash-handling.html §8, not the hosting paper.
