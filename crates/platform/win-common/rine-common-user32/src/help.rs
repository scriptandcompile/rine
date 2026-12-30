//! The Help entry a guest app's Help menu opens the system Help viewer with.
//!
//! The run has no Help viewer to hand a topic file to, so the entry answers
//! its documented failure value.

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
/// does not. This stub answers `BOOL::FALSE`.
///
/// # Notes
/// Missing implementation features:
/// - The run has no Help viewer and no Help file reader, so the entry answers
///   FALSE. The guest's Help menu then fails the way pressing F1 fails with no
///   viewer installed.
pub fn win_help(_hwnd: HWND, _help_file: LPCSTR, _command: u32, _data: usize) -> BOOL {
    BOOL::FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win_help_without_a_viewer_answers_false() {
        assert_eq!(win_help(HWND::NULL, LPCSTR::NULL, 0, 0), BOOL::FALSE);
    }
}
