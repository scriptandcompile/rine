mod build_identity;
mod cli;
mod commands;
mod compat;
mod config;
mod integration;
mod pe;
mod subsys;

use std::process::ExitCode;

use clap::{CommandFactory, Parser};
use tracing_subscriber::filter::{EnvFilter, LevelFilter};

use crate::cli::Cli;
use crate::commands::*;

/// Accessor for the one device-context state (issue #2).
///
/// The loader dlopens each reimplemented DLL as its own shared object; the
/// provider images resolve their device-context table and GDI handle
/// allocator through this symbol so a window DC acquired by user32's
/// `GetDC` is recognized by gdi32's object operations. The contract and its
/// safety conditions are documented on
/// [`rine_common_gdi32::host_gdi_state_cell`].
#[unsafe(no_mangle)]
pub extern "C" fn rine_gdi_state_acquire() -> *const core::ffi::c_void {
    rine_common_gdi32::host_gdi_state_cell() as *const _ as *const core::ffi::c_void
}

/// Accessors for the one last-error value (issue #5).
///
/// Every reimplemented DLL image resolves the calling thread's last-error
/// value through these host exports, so a failure reported by the user32 or
/// gdi32 image is visible to a guest calling `GetLastError` in the kernel32
/// image. The storage, its fallback rules, and the accessors' safety
/// contract are documented on [`rine_types::last_error`].
#[unsafe(no_mangle)]
pub extern "C" fn rine_last_error_set(error_code: u32) {
    rine_types::last_error::set_thread_last_error(error_code);
}

/// Read the calling thread's last-error value; see [`rine_last_error_set`].
#[unsafe(no_mangle)]
pub extern "C" fn rine_last_error_get() -> u32 {
    rine_types::last_error::get_thread_last_error()
}

fn main() -> ExitCode {
    // rine's own logs are opt-in (issue #9). The default directive is `off`,
    // so a default run puts the guest's output on stderr only. `RUST_LOG`
    // brings the log lines back, per level or per target, and they keep
    // landing on stderr.
    let log_filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::OFF.into())
        .from_env_lossy();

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

    // A `--config` that names no exe, with or without a path, opens the
    // drag-and-drop config editor.
    if cli.config.is_some() && cli.exe_path.is_none() {
        return show_config_dashboard();
    }

    // Warn if --dev is used without the dev feature.
    #[cfg(not(feature = "dev"))]
    if cli.dev {
        eprintln!(
            "--dev requires rine to be built with the `dev` feature: cargo build --features dev"
        );
        return ExitCode::FAILURE;
    }

    // --dev without EXE: open the developer dashboard in drag-and-drop mode.
    #[cfg(feature = "dev")]
    if cli.dev && cli.exe_path.is_none() && std::env::var_os("RINE_DEV_SOCKET").is_none() {
        let dev_bin = std::env::current_exe()
            .ok()
            .and_then(|p| {
                let sibling = p.with_file_name("rine-dev");
                sibling.is_file().then_some(sibling)
            })
            .unwrap_or_else(|| std::path::PathBuf::from("rine-dev"));

        match std::process::Command::new(&dev_bin).status() {
            Ok(status) => {
                return if status.success() {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                };
            }
            Err(e) => {
                eprintln!(
                    "failed to launch rine-dev ({}): {e}\n\
                     hint: make sure rine-dev is built (`cargo build -p rine-dev`)",
                    dev_bin.display()
                );
                return ExitCode::FAILURE;
            }
        }
    }

    let Some(ref exe_path) = cli.exe_path else {
        let _ = Cli::command().print_help();
        return ExitCode::FAILURE;
    };

    // `--config` with no path prints/creates the per-app config and exits.
    // With a path it falls through to the run: that file is the whole
    // AppConfig, and the run never consults the per-app file (issue #49).
    if cli.shows_config() {
        return show_config(exe_path);
    }

    // --dev: launch rine-dev which will spawn us back as a child with
    // piped stdout/stderr for output capture.
    #[cfg(feature = "dev")]
    if cli.dev && std::env::var_os("RINE_DEV_SOCKET").is_none() {
        let dev_bin = std::env::current_exe()
            .ok()
            .and_then(|p| {
                let sibling = p.with_file_name("rine-dev");
                sibling.is_file().then_some(sibling)
            })
            .unwrap_or_else(|| std::path::PathBuf::from("rine-dev"));

        match std::process::Command::new(&dev_bin)
            .arg("--exe")
            .arg(exe_path)
            .status()
        {
            Ok(status) => {
                return if status.success() {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                };
            }
            Err(e) => {
                eprintln!(
                    "failed to launch rine-dev ({}): {e}\n\
                     hint: make sure rine-dev is built (`cargo build -p rine-dev`)",
                    dev_bin.display()
                );
                return ExitCode::FAILURE;
            }
        }
    }

    match run(exe_path, &cli) {
        Ok(infallible) => match infallible {},
        Err(e) => {
            // The failed run answers with a user-facing report, not a log
            // line. It stays on stderr whatever `RUST_LOG` says (issue #9).
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
