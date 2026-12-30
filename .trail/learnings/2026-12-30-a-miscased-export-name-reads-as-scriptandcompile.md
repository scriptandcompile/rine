---
title: A miscased export name reads as a missing import to the loader
author: ScriptAndCompile
date: 2026-12-30
branch: main
id: l-59cdcb7f
scope: repo
status: active
src: agent
touches:
  - docs/data/dll-support.json
  - crates/platform/win64-dll/rine64-kernel32/src/strings.rs
  - crates/platform/win32-dll/rine32-kernel32/src/strings.rs
---

## Decided
- Import-name matching against a guest's import table is case-sensitive, so an export whose name carries the wrong letter case is invisible to the loader even though the function works. Windows 95 notepad died on kernel32 `lstrcmpA`: both bitness crates spelled it `lstrcmpa` (the snake_case common-crate name leaking past the boundary), so the load failed on a function that was fully implemented.
- Check: `objdump -p` the guest binary's imports and diff against `docs/data/dll-support.json` function names. The diff named it among the thirteen `lstrcmpa`-like gaps.

## In the code:
- crates/platform/win64-dll/rine64-kernel32/src/strings.rs
- crates/platform/win32-dll/rine32-kernel32/src/strings.rs
- The `# [allow(non_snake_case)]` exports keep the exact Win32 PascalCase name; only the common crate spells things snake_case.
