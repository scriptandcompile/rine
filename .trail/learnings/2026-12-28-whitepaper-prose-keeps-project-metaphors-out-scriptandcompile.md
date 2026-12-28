---
title: Whitepaper prose keeps project metaphors out
author: ScriptAndCompile
date: 2026-12-28
branch: main
id: l-0b830e03
scope: repo
status: active
src: agent
touches:
  - docs/conformance.html
  - docs/crash-handling.html
  - docs/dll-machinery.html
  - docs/pe-loader.html
  - docs/windows-host.html
---

## Decided
- In docs/windows-host.html, docs/dll-machinery.html, docs/conformance.html, docs/crash-handling.html and docs/pe-loader.html the body prose avoids the repo's own metaphors: no "lane" for the conformance test or the test suites (the differential check is now "the check"), no "seam", no "rides/rides on", no "stamps", no "IAT" or "arch" in prose (say "import table", "bitness"), no "spells it" (say "names it"). The user flagged these as a verbal tic.
- A word quoted from a code comment is fine: crash-handling.html §4 keeps "no exception dispatch for it to ride" because the sentence marks it as the source being blunt.
- conformance.html names its differential test "the check" throughout, matching how §1 introduces it.
