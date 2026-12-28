---
title: "R12 picked up as #115: the golden-harness branch is an archive, not a merge source"
author: ScriptAndCompile
date: 2026-12-28
branch: main
id: l-0dd9d9e4
scope: repo
status: active
src: agent
touches:
  - roadmap.md
---

Supersedes only the golden-harness clause of the Dec 2026 R5 note (the branch stays on the shelf): picked up as R12/#115, the branch's scaffolding (PNG compare, JSON assertion engine, matrix-aware golden paths, RenderTheme) transfers to main, and everything welded to its June 2026 internals — user32 composition harness, mismatch reporting, CI wiring — rebuilds over the seams main grew since (current composition module + window/GDI fixture traffic, the RINE_CONFORMANCE_REPORT pattern, the dev-hook run record, wine-11.0 as pinned reference). The canonical-environment pieces are ALREADY on main as crates/rine-types/src/canonical_env.rs — never port the branch's copy. Do not merge or rebase the branch: six commits, 174 behind, and its two-dot diff against main deletes the fixture traffic main needs. R12 serves the objective's reference-app lane, not the Endgame cutover; API coverage picks stay differential-lane-driven.
