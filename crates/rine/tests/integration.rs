//! Integration tests for the rine PE loader.

#[path = "integration/api_call.rs"]
mod api_call;
#[path = "integration/canonical_env.rs"]
mod canonical_env;
#[path = "integration/cli.rs"]
mod cli;
#[path = "integration/clock.rs"]
mod clock;
#[path = "integration/common.rs"]
mod common;
#[path = "integration/core.rs"]
mod core;
#[path = "integration/dispatch.rs"]
mod dispatch;
#[path = "integration/disposition.rs"]
mod disposition;
#[path = "integration/dll_force_stub.rs"]
mod dll_force_stub;
#[path = "integration/dll_providers.rs"]
mod dll_providers;
#[path = "integration/env_session_control.rs"]
mod env_session_control;
#[path = "integration/errors.rs"]
mod errors;
#[path = "integration/fault_record.rs"]
mod fault_record;
#[path = "integration/filesystem.rs"]
mod filesystem;
#[path = "integration/hang_budget.rs"]
mod hang_budget;
#[path = "integration/host_seam.rs"]
mod host_seam;
#[path = "integration/loader.rs"]
mod loader;
#[path = "integration/logging.rs"]
mod logging;
#[path = "integration/memory_snapshot.rs"]
mod memory_snapshot;
#[path = "integration/random.rs"]
mod random;
#[path = "integration/run_record.rs"]
mod run_record;
#[path = "integration/stdio_buffer.rs"]
mod stdio_buffer;
#[path = "integration/system.rs"]
mod system;
#[path = "integration/ui.rs"]
mod ui;
