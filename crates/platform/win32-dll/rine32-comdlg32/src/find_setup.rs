use rine_common_comdlg32 as common;

/// Creates the Find dialog's font and reports its handle.
///
/// # Arguments
/// * `_lpstrfnm`: The font attributes the Find dialog's controls use.
/// * `_fwstyle`: The flags carried from the Find/Replace dialog's state.
///
/// # Returns
/// A handle to the created font, greater than zero; `0` (NULL) on failure.
/// This stub answers 0.
///
/// # Safety
/// The caller must pass a readable `LOGFONT` block and, for some flags, a
/// readable found-string buffer. The stub reads neither.
///
/// # Notes
/// Missing implementation features:
/// - The run does not mount the Find/Replace dialog, so there is no font for
///   its controls to share and the entry answers NULL.
#[rine_dlls::stubbed]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FindTextA(_lpstrfnm: *mut u8, _fwstyle: u16) -> usize {
    common::find_setup::find_text_font(_lpstrfnm as usize, _fwstyle)
}

/// Shows the Page Setup dialog.
///
/// # Arguments
/// * `_page_setup`: A pointer to the caller's `PAGESETUPDLG` block, seeded
///   with the current margins and the printer defaults the dialog edits.
///
/// # Returns
/// `BOOL::TRUE` when the user accepts the page setup; `BOOL::FALSE` when the
/// block pointer is null. The partial answer seeds the block with stock
/// printer handles instead of editing them through a mounted dialog.
///
/// # Safety
/// The caller must pass a readable and writable `PAGESETUPDLG` block.
///
/// # Notes
/// Missing implementation features:
/// - The run does not mount the Page Setup dialog, so the entry answers the
///   accepted-dialog convention with the stock `DEVMODE` and `DEVNAMES`
///   handles instead of editing them with the user's choices.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PageSetupDlgA(
    _page_setup: *mut core::ffi::c_void,
) -> rine_types::errors::BOOL {
    common::find_setup::page_setup_dlg(_page_setup as usize)
}
