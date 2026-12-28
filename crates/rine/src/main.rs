//! The `rine` binary: parses the CLI, installs the opt-in log subscriber,
//! runs the CLI-only installer commands, and hands the run to the library.
//! The binary is the run's first consumer (issue #65).

use std::process::ExitCode;

use clap::Parser;
use tracing_subscriber::filter::{EnvFilter, LevelFilter};

use rine::cli::Cli;
use rine::commands::{
    binfmt_status_cmd, context_menu_status_cmd, desktop_status_cmd, install_binfmt_cmd,
    install_context_menu_cmd, install_desktop_cmd, run_command, uninstall_binfmt_cmd,
    uninstall_context_menu_cmd, uninstall_desktop_cmd,
};

/// Pins the host-seam accessors the DLL plugin images resolve (the GDI
/// state cell and last-error value from issues #2 and #5, the session's
/// state bundle from issue #87) into this executable's symbol table.
/// Nothing here calls them, so an unused lib-target definition would
/// otherwise fall out of the link; the plugin images resolve them by name
/// against the launcher image that dlopens them, so they must land in the
/// dynamic symbol table the build script's `--export-dynamic` argument
/// publishes.
#[used]
static GDI_STATE_ACCESSOR: extern "C" fn() -> *const core::ffi::c_void =
    rine::rine_gdi_state_acquire;
#[used]
static SESSION_STATE_ACCESSOR: extern "C" fn() -> *const core::ffi::c_void =
    rine::rine_session_state_acquire;
#[used]
static LAST_ERROR_SET_ACCESSOR: extern "C" fn(u32) = rine::rine_last_error_set;
#[used]
static LAST_ERROR_GET_ACCESSOR: extern "C" fn() -> u32 = rine::rine_last_error_get;

fn main() -> ExitCode {
    // The x64 guest rides this process, which starts its first thread at
    // the x87 word a Windows process hands it (issue #112).
    rine_types::fpu_default::set_fpu_default();

    // rine's own logs are opt-in (issue #9). The default directive is `off`,
    // so a default run puts the guest's output on stderr only. `RINE_LOG`
    // brings the log lines back, per level or per target, and they keep
    // landing on stderr. rine reads no `RUST_LOG`: the tracing-subscriber
    // default would let an export meant for another tool change the run's
    // stderr channel, which the wire contract reserves for the guest.
    let log_filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::OFF.into())
        .parse_lossy(std::env::var(rine_types::config::LOG_ENV).unwrap_or_default());

    tracing_subscriber::fmt()
        .with_env_filter(log_filter)
        .with_target(false)
        .with_writer(std::io::stderr)
        .init();

    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => e.exit(),
    };

    // Handle binfmt_misc commands (no exe_path required).
    if cli.binfmt_status {
        return binfmt_status_cmd();
    }
    if cli.install_binfmt {
        return install_binfmt_cmd();
    }
    if cli.uninstall_binfmt {
        return uninstall_binfmt_cmd();
    }
    if cli.desktop_status {
        return desktop_status_cmd();
    }
    if cli.install_desktop {
        return install_desktop_cmd();
    }
    if cli.uninstall_desktop {
        return uninstall_desktop_cmd();
    }
    if cli.context_menu_status {
        return context_menu_status_cmd();
    }
    if cli.install_context_menu {
        return install_context_menu_cmd();
    }
    if cli.uninstall_context_menu {
        return uninstall_context_menu_cmd();
    }

    // Hand the run to the library: the config and dev dashboard lanes and the
    // loader run itself live there now (issue #65).
    run_command(&cli)
}
