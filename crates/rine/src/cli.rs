//! Command-line argument parsing.

use std::path::{Path, PathBuf};

use clap::Parser;

/// rine — Windows PE executable loader for Linux.
#[derive(Parser, Debug)]
#[command(
    name = "rine",
    // The build identity, not just the package semver: the preflight parses
    // this version string to name the exact build (issue #8).
    version = crate::build_identity::version_string(),
    about,
    override_usage = "rine [OPTIONS] <EXE_PATH> [EXE_ARGS]...\n       rine <--install-binfmt | --uninstall-binfmt | --binfmt-status>\n       rine <--install-desktop | --uninstall-desktop | --desktop-status>\n       rine <--install-context-menu | --uninstall-context-menu | --context-menu-status>"
)]
pub struct Cli {
    /// Path to the Windows .exe to run.
    pub exe_path: Option<PathBuf>,

    /// Show or create the per-app config file instead of running the exe,
    /// when `--config` carries no path. When it carries one, the run's whole
    /// [`AppConfig`](rine_types::config::AppConfig) comes from that file:
    /// the per-app `config.toml` is never consulted for the run (issue #49).
    #[arg(long = "config", num_args = 0..=1, value_name = "PATH")]
    pub config: Option<Option<PathBuf>>,

    /// Register rine with binfmt_misc so .exe files can be executed directly.
    /// Requires root.
    #[arg(long)]
    pub install_binfmt: bool,

    /// Remove the binfmt_misc registration for rine. Requires root.
    #[arg(long)]
    pub uninstall_binfmt: bool,

    /// Show the current binfmt_misc registration status.
    #[arg(long)]
    pub binfmt_status: bool,

    /// Install .desktop file and MIME type for opening .exe files from file managers.
    #[arg(long)]
    pub install_desktop: bool,

    /// Remove .desktop file and MIME type registration.
    #[arg(long)]
    pub uninstall_desktop: bool,

    /// Show the current .desktop integration status.
    #[arg(long)]
    pub desktop_status: bool,

    /// Install right-click context menu entries for file managers.
    #[arg(long)]
    pub install_context_menu: bool,

    /// Remove right-click context menu entries.
    #[arg(long)]
    pub uninstall_context_menu: bool,

    /// Show the current context menu integration status.
    #[arg(long)]
    pub context_menu_status: bool,

    /// Launch the developer dashboard alongside the PE.
    #[arg(long)]
    pub dev: bool,

    /// Arguments to pass to the Windows executable.
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub exe_args: Vec<String>,
}

impl Cli {
    /// The config file `--config <path>` names, when the flag names one. That
    /// file is the whole run's AppConfig, and the per-app `config.toml` is
    /// not consulted for the run (issue #49).
    pub fn named_config(&self) -> Option<&Path> {
        match &self.config {
            Some(Some(path)) => Some(path.as_path()),
            _ => None,
        }
    }

    /// Whether `--config` arrived with no path: the mode that shows or
    /// creates the per-app config file instead of running the exe.
    pub fn shows_config(&self) -> bool {
        matches!(self.config, Some(None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn a_plain_run_names_no_config_source() {
        let cli = Cli::try_parse_from(["rine", "game.exe"]).unwrap();
        assert!(
            cli.config.is_none(),
            "the per-app file stays the run's config"
        );
        assert_eq!(cli.exe_path.as_deref(), Some(Path::new("game.exe")));
    }

    #[test]
    fn the_flag_with_no_path_still_shows_the_config_editor() {
        let cli = Cli::try_parse_from(["rine", "--config"]).unwrap();
        assert!(
            matches!(cli.config, Some(None)),
            "the flag with no path is today's show-the-config-file mode"
        );
        assert!(cli.exe_path.is_none());
    }

    #[test]
    fn a_named_config_file_supplies_the_run_config() {
        // A harness author's `--config <path> <exe>`: the path is the run's
        // whole config, and the exe stays the exe.
        let cli =
            Cli::try_parse_from(["rine", "--config", "/lanes/lane.toml", "game.exe"]).unwrap();
        assert_eq!(
            cli.config.as_ref().and_then(|c| c.as_deref()),
            Some(Path::new("/lanes/lane.toml"))
        );
        assert_eq!(cli.exe_path.as_deref(), Some(Path::new("game.exe")));
    }

    #[test]
    fn the_attached_value_form_names_the_same_file() {
        let cli = Cli::try_parse_from(["rine", "--config=/lanes/lane.toml", "game.exe"]).unwrap();
        assert_eq!(
            cli.config.as_ref().and_then(|c| c.as_deref()),
            Some(Path::new("/lanes/lane.toml"))
        );
        assert_eq!(cli.exe_path.as_deref(), Some(Path::new("game.exe")));
    }

    #[test]
    fn a_path_always_attaches_to_the_flag() {
        // The README shortcut `rine --config ./myapp.exe`, which opened the
        // config editor for an exe, is retired: the token after `--config`
        // is always the config file, and a command that names no exe opens
        // the editor regardless of the flag. The CLI never guesses whether
        // a token is a config path or a guest.
        let cli = Cli::try_parse_from(["rine", "--config", "game.exe"]).unwrap();
        assert_eq!(
            cli.config.as_ref().and_then(|c| c.as_deref()),
            Some(Path::new("game.exe"))
        );
        assert!(cli.exe_path.is_none());
    }

    #[test]
    fn the_flag_after_the_exe_still_supplies_the_config_file() {
        let cli = Cli::try_parse_from(["rine", "game.exe", "--config", "/x.toml"]).unwrap();
        assert_eq!(
            cli.config.as_ref().and_then(|c| c.as_deref()),
            Some(Path::new("/x.toml"))
        );
        assert_eq!(cli.exe_path.as_deref(), Some(Path::new("game.exe")));
        assert!(cli.exe_args.is_empty());
    }

    #[test]
    fn unknown_hyphen_tokens_after_the_exe_stay_the_guests() {
        // README's `rine ./myapp.exe arg1 arg2 --flag`: the guest keeps its
        // own flags, and the config flag stays uninvolved.
        let cli = Cli::try_parse_from(["rine", "game.exe", "arg1", "arg2", "--flag"]).unwrap();
        assert!(cli.config.is_none());
        assert_eq!(cli.exe_args, vec!["arg1", "arg2", "--flag"]);
    }
}
