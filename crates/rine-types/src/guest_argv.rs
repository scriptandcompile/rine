//! The run's guest argv: the argument strings the launcher hands the guest
//! (GLOSSARY: guest argv). The session publishes it before the guest's
//! entry point, and every argv seam — the CRT's `main` argv arrays, the
//! `_wcmdln` data cell and the `GetCommandLine*` pair — reads the same row,
//! so the guest sees one argument vector rather than the host's own.
//!
//! Follows the version-cell precedent (issue #89, roadmap R10b): the row
//! lives in the run's session state bundle, and where no host accessor
//! resolves — a unit test, a statically linked tool — the row lives in this
//! image's private bundle and answers the host process's own argv, the
//! behavior a tool that *is* the guest reads today. The x86 helper's
//! provider images keep that process-static behavior (issue #88's note in
//! `session_state`), so the publish rides an environment variable beside
//! the cell, the way `RINE_CONFIG_FILE` and `RINE_APP_DIRECTORY` cross
//! (issues #51 and #15).

use std::sync::RwLock;

use crate::session_state::state_cell;

/// The arguments one run hands its guest: argv[0] names the guest image and
/// the rest are the launcher's trailing `EXE_ARGS`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GuestArgv(Vec<String>);

impl GuestArgv {
    /// The argument strings, in order.
    pub fn args(&self) -> &[String] {
        &self.0
    }
}

/// The run's guest-argv cell: the argv row the guest's CRT startup, its
/// `_wcmdln` data cell and the `GetCommandLine*` pair read.
///
/// Owner: the launcher, or the x86 helper runtime, which names the guest
/// image and its trailing arguments before the guest's entry point runs
/// (issue #96). The row addresses no handle space: one string vector.
#[derive(Debug, Default)]
struct GuestArgvCell(RwLock<GuestArgv>);

/// The environment variable carrying the guest argv to the images that keep
/// a private bundle, the way the published config file rides
/// `RINE_CONFIG_FILE` (issue #51). The arguments join with `0x1f`, the
/// Unicode unit separator no argv string carries.
const GUEST_ARGV_ENV: &str = "RINE_GUEST_ARGV";

/// The run's guest-argv cell: the installed bundle's row while a session
/// owns the run, and this image's private bundle's row where no host
/// accessor resolves, as [`state_cell`] spells out.
fn guest_argv_cell() -> &'static GuestArgvCell {
    state_cell(GuestArgvCell::default)
}

/// Publish the arguments the run hands its guest: the guest image path
/// first, then the launcher's trailing `EXE_ARGS`. Must be called before the
/// guest's entry point, and a session run lands it in the bundle that
/// session installed. Where no session bundle is installed — a unit test, a
/// statically linked tool, or the x86 helper's provider images — the row
/// rides the environment every image of the run reads.
pub fn set_guest_argv<I, S>(args: I)
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let argv = GuestArgv(args.into_iter().map(Into::into).collect());

    // SAFETY: the launcher publishes before PE entry, while no other
    // thread reads the environment since; see `publish_config_file`.
    unsafe { std::env::set_var(GUEST_ARGV_ENV, argv.0.join("\u{1f}")) };

    *guest_argv_cell().0.write().unwrap() = argv;
}

/// Read the run's guest argv: the row the launcher published, or the host
/// process's own argv where no launcher published one.
///
/// The fallback keeps the argv a tool builds for its own process, so a
/// statically linked tool that *is* the guest, or a unit test that names no
/// guest at all, answers its own arguments today unchanged.
pub fn guest_argv() -> Vec<String> {
    let published = guest_argv_cell().0.read().unwrap().clone();
    if !published.0.is_empty() {
        return published.0;
    }

    // The x86 helper's provider images answer the row through the
    // environment, their private bundle never seeing the helper's cell.
    match std::env::var(GUEST_ARGV_ENV) {
        Ok(row) if !row.is_empty() => row.split('\u{1f}').map(str::to_owned).collect(),
        _ => std::env::args().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_published_argv_answers_its_own_row_and_an_empty_one_answers_the_host() {
        // One cell and one environment row are shared by the test
        // binary's images, so this test owns them for its whole turn:
        // publish, read back, clear, read again.
        set_guest_argv(["guest.exe".to_string(), "thread".to_string()]);
        assert_eq!(
            guest_argv(),
            vec!["guest.exe".to_string(), "thread".to_string()]
        );

        set_guest_argv(std::iter::empty::<String>());
        // The cleared row answers the host process's own argv, which always
        // names at least argv0.
        assert_eq!(guest_argv(), std::env::args().collect::<Vec<_>>());
    }
}
