---
title: "roadmap.md is the whole project's roadmap, the calxgloss oracle one objective in it"
author: ScriptAndCompile
date: 2026-12-28
branch: main
id: l-1f05928c
scope: repo
status: active
src: agent
touches:
  - roadmap.md
  - AGENTS.md
  - conformance/RESULTS.md
  - conformance/baseline/divergences.txt
---

## Decided
roadmap.md indexes the whole rine project, not just the calxgloss oracle. The run objective — standard Windows programs working — heads the file; the oracle objective and its wire contract are the second objective, which the run objective feeds. A track aimed at either objective gets a row when opened.

## Tried and ruled out
Treating roadmap.md as the oracle file alone. The user corrected it: coverage work for standard programs (ws2_32's empty placeholder crate, no comctl32 crate at all, shell32 answering only drag-drop and ShellExecute exports) belongs on the same matrix, and AGENTS.md's roadmap blurb was updated to match.

## Watch out
Coverage picks steer from two directions now: the differential lane's reports (`conformance/RESULTS.md`, `conformance/baseline/divergences.txt`), and what stops a standard program cold at load. Naming a frontier DLL in the file is not yet a track: opening it as a GitHub issue is what puts a row in the matrix.

## In the code:
- roadmap.md header and coverage-picks paragraph
- AGENTS.md, roadmap.md blurb
