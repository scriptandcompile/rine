---
title: plugin log lines are invisible to integration tests
author: ScriptAndCompile
date: 2026-12-18
branch: main
id: l-4a2fcd48
scope: repo
status: active
src: agent
touches:
  - GLOSSARY.md
  - crates/platform/win-common/rine-common-kernel32/src/process.rs
  - crates/platform/win32-dll/rine32-kernel32/src/process.rs
  - crates/platform/win64-dll/rine64-kernel32/src/process.rs
  - crates/rine-runtime-core/src/pe/exports.rs
  - crates/rine/tests/integration/loader.rs
  - roadmap.md
  - scripts/build-integration-prereqs.sh
---

## Watch out
Dlopened DLL plugin .so images link their own copy of tracing with no dispatcher installed, so their log lines never reach the host's stderr subscriber. `registry_get_proc_address`'s maturity-wording lines ("plugin export answers by address") are therefore invisible in integration runs: no integration test can assert plugin-image log lines.

## Decided
Up through 2026-12-18 the env var for rine's own logs was `RUST_LOG`: main.rs built its EnvFilter with the tracing-subscriber default name, and a `RINE_LOG=trace` run left stderr empty. **Updated 2026-12-28:** the knob was renamed — both launchers read `RINE_LOG` (`rine_types::config::LOG_ENV`) and no longer read `RUST_LOG`, so an export meant for another tool cannot change what a rine run puts on the guest's stderr channel. Only host-image and x86-helper-image lines reach stderr.

## Tried and ruled out
For issue #20's AC3 ("maturity tag reported") I tried a `run_rine_with_env(..., RINE_LOG=trace)` stderr assertion on the loader fixture for forwarded exports; it can never pass. The loader fixture instead proves callability through the DLL registry on guest stdout; the tag wording stays untested, as for every other plugin log line.
