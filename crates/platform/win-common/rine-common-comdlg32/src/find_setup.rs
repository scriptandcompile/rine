//! The dialog entries a guest app opens its Find/Replace and Page Setup
//! windows with.
//!
//! The run does not mount the Find/Replace dialog, so that entry answers the
//! Win32 failure value and the guest's menu item fails without opening a
//! window. The Page Setup entry answers the accepted-dialog convention with
//! stock printer handles instead of mounting the dialog (issue #126), so a
//! guest's print path keeps walking into its metrics and drawing entries.

use core::ptr;

use rine_common_kernel32::memory::{global_alloc, global_free};
use rine_types::errors::BOOL;

use crate::PageSetupDlgA;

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

/// The size of the `DEVMODE` block the entry answers, the Win32 `DEVMODEA`
/// size. The print path hands the block to `CreateDCA` without reading its
/// fields, so a zeroed block carries the stock printer settings.
const DEVMODE_BLOCK_SIZE: usize = 0xDC;

/// The `DEVNAMES` block layout: three `WORD` offsets into the block, one
/// `WORD` default, and then a single device-name string all three name.
const DEVNAMES_DEFAULT_OFFSET: usize = 0x06;
const DEVNAMES_STR_OFFSET: usize = 0x08;
const DEVNAMES_BLOCK_SIZE: usize = DEVNAMES_STR_OFFSET + 5;

/// The device name the answered `DEVNAMES` block carries.
const PRINTER_NAME: &[u8] = b"RINE\0";

/// Shows the Page Setup dialog (`PageSetupDlgA`).
///
/// # Arguments
/// * `page_setup` - The caller's `PAGESETUPDLG` block, seeded with the current
///   margins and the printer defaults the dialog would edit.
///
/// # Returns
/// `BOOL::TRUE` when the user accepts the page setup; `BOOL::FALSE` when the
/// block pointer is null or the handles cannot be allocated.
///
/// # Notes
/// Missing implementation features:
/// - The run does not mount the Page Setup dialog, so the entry answers the
///   accepted-dialog convention with the stock `DEVMODE` and `DEVNAMES`
///   handles instead of editing them with the user's choices.
///
/// # Safety
/// The caller must pass null or a writable `PAGESETUPDLGA` block whose
/// `hDevMode` and `hDevNames` fields the entry overwrites. The handles the
/// entry writes come from the process heap the guest's `GlobalFree` frees.
// This common entry touches guest memory because it is the write seam of a
// guest struct, like the open and save entries' `OPENFILENAME` writes: the
// block arrives as a pointer, and the entry answers through it.
pub unsafe fn page_setup_dlg(page_setup: usize) -> BOOL {
    if page_setup == 0 {
        return BOOL::FALSE;
    }
    let block = page_setup as *mut PageSetupDlgA;

    // Read the block the way the open and save entries read theirs, so a
    // guest struct at any alignment is safe to read and write.
    let mut local = unsafe { ptr::read_unaligned(block) };
    if (local.lStructSize as usize) < core::mem::size_of::<PageSetupDlgA>() {
        return BOOL::FALSE;
    }

    let dev_mode = unsafe { global_alloc(0, DEVMODE_BLOCK_SIZE) };
    let dev_names = unsafe { global_alloc(0, DEVNAMES_BLOCK_SIZE) };
    if dev_mode.as_raw() == 0 || dev_names.as_raw() == 0 {
        if dev_mode.as_raw() != 0 {
            unsafe { global_free(dev_mode) };
        }
        if dev_names.as_raw() != 0 {
            unsafe { global_free(dev_names) };
        }
        return BOOL::FALSE;
    }

    // The DEVNAMES block names one device string, and every WORD offset in
    // the header aims at it.
    let names = dev_names.as_raw() as *mut u8;
    unsafe {
        for word in 0..3 {
            std::ptr::write_unaligned(names.add(word * 2) as *mut u16, DEVNAMES_STR_OFFSET as u16);
        }
        std::ptr::write_unaligned(names.add(DEVNAMES_DEFAULT_OFFSET) as *mut u16, 0);
        std::ptr::copy_nonoverlapping(
            PRINTER_NAME.as_ptr(),
            names.add(DEVNAMES_STR_OFFSET),
            PRINTER_NAME.len(),
        );
    }

    // The accepted dialog answers its printer handles where the dialog
    // would have edited them, and the write back over the block's prefix
    // leaves the fields behind the prefix alone.
    local.hDevMode = dev_mode.as_raw() as usize;
    local.hDevNames = dev_names.as_raw() as usize;
    unsafe { ptr::write_unaligned(block, local) };

    BOOL::TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use rine_types::handles::HGLOBAL;
    use rine_types::windows::HWND;

    #[test]
    fn the_unmounted_dialogs_answer_the_failure_values() {
        assert_eq!(find_text_font(0, 0), 0);
        assert_eq!(unsafe { page_setup_dlg(0) }, BOOL::FALSE);
    }

    #[test]
    fn the_page_setup_answers_the_accepted_dialog_with_stock_handles() {
        let mut block = PageSetupDlgA {
            lStructSize: core::mem::size_of::<PageSetupDlgA>() as u32,
            hwndOwner: HWND::NULL,
            hDevMode: 0,
            hDevNames: 0,
        };

        assert_eq!(
            unsafe { page_setup_dlg(&mut block as *mut PageSetupDlgA as usize) },
            BOOL::TRUE
        );

        let dev_mode = block.hDevMode;
        let dev_names = block.hDevNames;
        assert_ne!(dev_mode, 0);
        assert_ne!(dev_names, 0);

        // The DEVNAMES block aims every header WORD at its one name string.
        let names = dev_names as *const u8;
        for word in 0..3 {
            let offset = unsafe { std::ptr::read_unaligned(names.add(word * 2) as *const u16) };
            assert_eq!(offset as usize, DEVNAMES_STR_OFFSET);
        }
        assert_eq!(
            unsafe { std::ptr::read(names.add(DEVNAMES_STR_OFFSET)) },
            b'R',
        );

        // The handles come from the process heap the guest frees them from.
        unsafe { global_free(HGLOBAL::from_raw(dev_mode as isize)) };
        unsafe { global_free(HGLOBAL::from_raw(dev_names as isize)) };
    }
}
