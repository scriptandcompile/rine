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
/// does not. This stub answers `BOOL::FALSE`.
///
/// # Safety
/// The caller must pass a window handle of the run and, unless `_command` asks
/// for a command rather than a topic, a readable Help file name. The stub
/// reads neither.
///
/// # Notes
/// Missing implementation features:
/// - The run has no Help viewer and no Help file reader, so the entry answers
///   FALSE. The guest's Help menu then fails the way pressing F1 fails with no
///   viewer installed.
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
