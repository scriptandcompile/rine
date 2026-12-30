use rine_common_user32 as common;
use rine_types::errors::BOOL;
use rine_types::strings::LPCSTR;
use rine_types::windows::HWND;

/// Shows Help for a window and a topic.
///
/// # Arguments
/// * `_hwnd`: A handle to the window that needs help.
/// * `_help_file`: The Help file that documents the topic.
/// * `_command`: How to find the topic, e.g. `HELP_CONTENTS` or `HELP_KEY`.
/// * `_data`: The value the command means, such as the topic's index.
///
/// # Returns
/// `BOOL::TRUE` when the Help viewer shows the topic; `BOOL::FALSE` when it
/// does not. The run answers `BOOL::TRUE` for the `HELP_QUIT` command, which
/// unregisters the Help system, and `BOOL::FALSE` for every command that
/// would need to show a topic.
///
/// # Safety
/// The caller must pass a window handle of the run and, unless `_command` asks
/// for a command rather than a topic, a readable Help file name. The stub
/// reads neither.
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
#[rine_dlls::stubbed]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WinHelpA(
    _hwnd: HWND,
    _help_file: LPCSTR,
    _command: u32,
    _data: usize,
) -> BOOL {
    common::win_help(_hwnd, _help_file, _command, _data)
}
