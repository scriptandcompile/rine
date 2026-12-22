//! The run command the binary calls: it spells the CLI's flags and env as
//! run inputs, folds them into a [`GuestSession`], and hands the session the
//! process (issue #66). The env spellings stay the CLI's; the session's own
//! inputs win over them.

use std::path::Path;
use std::process::ExitCode;

use clap::CommandFactory;

use crate::cli::Cli;
use crate::session::{GuestSession, SessionError};
use rine_types::run_record;

use crate::commands::{show_config, show_config_dashboard};

/// Run the CLI's spellings as a session: the `--config <path>` flag and the
/// record destination's `RINE_RUN_RECORD` env spelling become session inputs
/// before the run begins, and everything else the run reads is the guest's
/// own argv.
pub fn run(exe_path: &Path, cli: &Cli) -> Result<std::convert::Infallible, SessionError> {
    let mut session = GuestSession::new(exe_path).with_guest_args(cli.exe_args.clone());
    if let Some(path) = cli.named_config() {
        session = session.with_config_file(path);
    }
    // The destination's env spelling belongs to the CLI, not the session:
    // the value routes to a destination before the session runs it.
    if let Some(value) = std::env::var_os(run_record::DESTINATION_ENV)
        && let Some(destination) = run_record::destination_from_value(&value)
    {
        session = session.with_run_record_destination(destination);
    }
    session.run()
}

/// The run path the binary hands to the lib after it dispatches the
/// installer commands (issue #65): the drag-and-drop `--config` and `--dev`
/// dashboard lanes, the help fallback, the `--config` show and `--dev` child
/// lanes, and the loader run itself.
pub fn run_command(cli: &Cli) -> ExitCode {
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
        return launch_dev_dashboard(None);
    }

    let Some(exe_path) = cli.exe_path.as_deref() else {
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
        return launch_dev_dashboard(Some(exe_path));
    }

    match run(exe_path, cli) {
        Ok(infallible) => match infallible {},
        Err(e) => {
            // The failed run answers with a user-facing report, not a log
            // line. It stays on stderr whatever `RUST_LOG` says (issue #9).
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// Launches the `rine-dev` dashboard binary, passing the guest path as an
/// `--exe` argument when the lane has one, and reports the child's exit.
#[cfg(feature = "dev")]
fn launch_dev_dashboard(exe: Option<&Path>) -> ExitCode {
    let dev_bin = std::env::current_exe()
        .ok()
        .and_then(|p| {
            let sibling = p.with_file_name("rine-dev");
            sibling.is_file().then_some(sibling)
        })
        .unwrap_or_else(|| std::path::PathBuf::from("rine-dev"));

    let mut command = std::process::Command::new(&dev_bin);
    if let Some(exe_path) = exe {
        command.arg("--exe").arg(exe_path);
    }

    match command.status() {
        Ok(status) => {
            if status.success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            eprintln!(
                "failed to launch rine-dev ({}): {e}\n\
                 hint: make sure rine-dev is built (`cargo build -p rine-dev`)",
                dev_bin.display()
            );
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rine_types::config::AppConfig;

    #[test]
    fn equal_configs_hash_the_same_hatever_the_environment_order() {
        let mut first = AppConfig::default();
        first
            .environment
            .insert("SECOND".to_owned(), "b".to_owned());
        first.environment.insert("FIRST".to_owned(), "a".to_owned());
        let mut second = AppConfig::default();
        second
            .environment
            .insert("FIRST".to_owned(), "a".to_owned());
        second
            .environment
            .insert("SECOND".to_owned(), "b".to_owned());

        let digest = |config: &AppConfig| {
            run_record::sha256_hex(&run_record::canonical_config_bytes(config))
        };
        assert_eq!(
            digest(&first),
            digest(&second),
            "the map-backed config hashes serialize in key order"
        );

        let text = String::from_utf8(run_record::canonical_config_bytes(&first))
            .expect("the canonical bytes are UTF-8");
        let first_key = text.find("\"FIRST\"").expect("the key lands in the bytes");
        let second_key = text.find("\"SECOND\"").expect("the key lands in the bytes");
        assert!(
            first_key < second_key,
            "the canonical bytes order map keys, not the map's order: {text}"
        );
    }
}
