//! The dialog entries a guest app opens its Find/Replace and Page Setup
//! windows with.
//!
//! The run does not mount those dialogs, so both entries answer the Win32
//! failure value and the guest's menu item fails without opening a window.

use rine_types::errors::BOOL;

/// Creates the Find dialog's font and reports its handle (`FindTextA`).
///
/// # Arguments
/// * `found_font` - The font attributes the Find dialog's controls use.
/// * `flags` - The flags carried from the Find/Replace dialog's state.
///
/// # Returns
/// A handle to the created font, greater than zero; `0` (NULL) on failure.
///
/// # Notes
/// Missing implementation features:
/// - The run does not mount the Find/Replace dialog, so there is no font for
///   its controls to share and the entry answers NULL.
pub fn find_text_font(found_font: usize, flags: u16) -> usize {
    let _ = (found_font, flags);
    0
}

/// Shows the Page Setup dialog (`PageSetupDlgA`).
///
/// # Arguments
/// * `page_setup` - The caller's `PAGESETUPDLG` block, seeded with the current
///   margins and the printer defaults the dialog would edit.
///
/// # Returns
/// `BOOL::TRUE` when the user accepts the page setup; `BOOL::FALSE` when the
/// dialog is not mounted or the user cancels.
///
/// # Notes
/// Missing implementation features:
/// - The run does not mount the Page Setup dialog, so the entry answers FALSE
///   and leaves the caller's block untouched. A print path that needs a
///   `DEVMODE` from the dialog then fails at its printer entries.
pub fn page_setup_dlg(page_setup: usize) -> BOOL {
    let _ = page_setup;
    BOOL::FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unmounted_dialogs_answer_the_failure_values() {
        assert_eq!(find_text_font(0, 0), 0);
        assert_eq!(page_setup_dlg(0), BOOL::FALSE);
    }
}
