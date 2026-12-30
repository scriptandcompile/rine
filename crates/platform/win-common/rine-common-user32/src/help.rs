//! The Help entry a guest app's Help menu opens the system Help viewer with.
//!
//! The run has no Help viewer to hand a topic file to, so topic commands
//! answer their documented failure value; unquitting the Help system,
//! which was never registered, answers TRUE.

use rine_types::errors::BOOL;
use rine_types::windows::HWND;

use rine_types::strings::LPCSTR;

/// Shows Help for a window and a topic (`WinHelpA`).
///
/// # Arguments
/// `hwnd` - A handle to the window that needs help.
/// `help_file` - The Help file that documents the topic.
/// `command` - How to find the topic, e.g. `HELP_CONTENTS` or `HELP_KEY`.
/// `data` - The value the command means, such as the topic's index.
///
/// # Returns
/// `BOOL::TRUE` when the Help viewer shows the topic; `BOOL::FALSE` when it
/// does not. The run answers `BOOL::TRUE` for the `HELP_QUIT` command, which
/// unregisters the Help system, and `BOOL::FALSE` for every command that
/// would need to show a topic.
///
/// # Notes
/// Missing implementation features:
/// - The run has no Help viewer and no Help file reader, so topic commands
///   answer FALSE. The guest's Help menu then fails the way pressing F1 fails
///   with no viewer installed.
/// - `HELP_QUIT` answers TRUE because unregistering a Help system the run
///   never registered cannot fail; answering FALSE there makes an exiting
///   guest such as the Windows 95 notepad treat its own cleanup as an error
///   and pop its own error box before it quits.
pub fn win_help(_hwnd: HWND, _help_file: LPCSTR, command: u32, _data: usize) -> BOOL {
    // HELP_QUIT is the value 2 for the 16-bit WinHelp entries.
    if command == 2 {
        BOOL::TRUE
    } else {
        BOOL::FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win_help_without_a_viewer_answers_false() {
        assert_eq!(win_help(HWND::NULL, LPCSTR::NULL, 0, 0), BOOL::FALSE);
    }

    #[test]
    fn win_help_quitting_the_help_system_answers_true() {
        assert_eq!(win_help(HWND::NULL, LPCSTR::NULL, 2, 0), BOOL::TRUE);
    }
}
