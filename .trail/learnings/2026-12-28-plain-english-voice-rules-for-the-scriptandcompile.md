---
title: Plain-English voice rules for the docs whitepapers
author: ScriptAndCompile
date: 2026-12-28
branch: main
id: l-48d3f85d
scope: repo
status: active
src: agent
touches:
  - docs/dev-app-tour.html
  - docs/dll-support.html
  - docs/index.html
---

## Decided
- Pin the whitepaper prose in `docs/technical.html`, `docs/windows-host.html`, `docs/dll-machinery.html` to plain English about how the system works now: no issue numbers, no roadmap or track names, no repo-coined phrases in the body; `GuestSession`, file paths and Windows API names are fair game.
- Keep `wp-kicker` markers inside the `h2` at the heading's own size and colour: outside the heading they read as small yellow labels beside big white headers.
- Frame code figures as `wp-code` panels with hand-marked rust token spans in `docs/css/whitepaper.css`; `.terminal-card` chrome made the prose read oddly highlighted.
- Limit a whitepaper hero to the version and date the page was written against: the user removed a currency claim after it began ageing, so hero copy never states how current the described behavior is.
- Let every docs header read Home Technical | DLL Support Dev App Tour; long prose pages add `.site-header-solid` and `html` `scroll-padding-top` so the sticky bar neither frosts text through nor hides anchor jumps.

## Tried and ruled out
- Drafting the first whitepaper with issue numbers and roadmap track names in the prose: the user rejected it and the rules above replaced it.
- Terminal-window framing for the code figures: replaced by `wp-code`.

## In the code:
- `docs/css/whitepaper.css` — `wp-code`, `wp-kicker`, `site-header-solid`, `scroll-padding-top`
