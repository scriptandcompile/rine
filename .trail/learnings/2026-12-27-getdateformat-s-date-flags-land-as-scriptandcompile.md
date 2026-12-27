---
title: "GetDateFormat's DATE flags land as wine 11 probes them"
author: ScriptAndCompile
date: 2026-12-27
branch: main
id: l-87f6bcf1
scope: repo
status: active
src: agent
touches:
  - crates/platform/win-common/rine-common-kernel32/src/date_time.rs
  - crates/rine-types/src/errors.rs
---

## Decided
- The pattern-selecting flags for GetDateFormat are DATE_SHORTDATE 0x1, DATE_LONGDATE 0x2, DATE_YEARS_MONTHS 0x8 (the SDK name is DATE_YEARMONTH); 0x10 is DATE_LTRREADING and no-ops, and the 0x0010 plus two-digit-year-shortening rule an earlier issue-#113 draft leaned on does not exist in the oracle.

## Facts (confirmed by probe on this host, wine 11)
- DATE_YEARS_MONTHS beside a null lp_format answers the year-over-month pattern (en-US: 'July 2026'), and the flag answers ERROR_INVALID_FLAGS (1004) beside DATE_SHORTDATE, DATE_LONGDATE, or a non-null lpFormat.
- A too-small GetDateFormat buffer answers ERROR_INSUFFICIENT_BUFFER, which is 122, not 135 (135 is an unrelated wait code); the kernel32 strings.rs copy already spelled it 122 and caught the rine-types export stale.
- A quoted pattern run closes only at the quote that is not doubled: 'it''s' inside single quotes formats as it's.
- GetDateFormatA leaves the time tokens (H m s t) as literals in the format string, while issue #113's acceptance criteria demand they expand — the AC wins, and no differential lane case pins the wine answer.
- Guest-fixture catch: a wrong Win32 error constant passes every Rust unit test because the tests import the same constant — probe wine (or the mingw SDK header) for the value first.
