---
title: Figure tables in the docs whitepapers are real HTML tables
author: ScriptAndCompile
date: 2026-12-28
branch: main
id: l-f3d0e587
scope: repo
status: active
src: agent
touches:
  - docs/conformance.html
  - docs/crash-handling.html
  - docs/pe-loader.html
  - docs/css/whitepaper.css
---

## Decided
- In the docs-site whitepapers, aligned figure data (the signal-mapping and exit-code tables, the conformance capture, the relocation types) is a real <table class="wp-table"> inside <div class="wp-table-shell"> — never a <pre> block with hand-aligned fake columns. The styles already live in docs/css/whitepaper.css.
- Why: the user flagged the hand-aligned versions twice — wrapping rows and loose leading in a code block read as wrong vertical spacing. A code block stays for actual code samples only.
