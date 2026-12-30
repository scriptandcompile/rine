//! The device-context entries a print path climbs through before a document
//! can open: driver-created DCs, capability queries, the abort hook, and the
//! viewport/window extent entries.
//!
//! The run mounts no device driver, so the creation entries answer the Win32
//! failure value and the query entries never meet a printer DC.

use core::ffi::c_void;

use rine_types::errors::BOOL;
use rine_types::strings::LPCSTR;

/// Creates the device context named by a device driver (`CreateDCA`).
///
/// # Arguments
/// * `driver` - The driver to create the DC through; a print path names the
///   spool driver.
/// * `device` - The device the win.ini `device` value names.
/// * `output` - The port or output file the driver would write to.
/// * `dev_mode` - A `DEVMODE` block picking the printer's settings.
///
/// # Returns
/// `0` (NULL), the failure value for a device-context handle.
///
/// # Notes
/// Missing implementation features:
/// - No device driver is mounted, so every creation answers NULL and the
///   guest's print path fails at its first step.
pub fn create_dc_a(driver: LPCSTR, device: LPCSTR, output: LPCSTR, dev_mode: *mut c_void) -> usize {
    let _ = (driver, device, output, dev_mode);
    0
}

/// Reports one capability of the device behind a device context
/// (`GetDeviceCaps`).
///
/// # Arguments
/// * `hdc` - A handle to the device context to query.
/// * `index` - The capability to report.
///
/// # Returns
/// `0`. Most capability indices answer `0` only as a value, but the entries a
/// print path reads report zero because no device sits behind them.
///
/// # Notes
/// Missing implementation features:
/// - `CreateDCA` answers NULL, so the query never meets a printer whose
///   capabilities it could report.
pub fn get_device_caps(hdc: usize, index: i32) -> i32 {
    let _ = (hdc, index);
    0
}

/// Converts a logical point to device coordinates (`LPtoDP`).
///
/// # Arguments
/// * `hdc` - A handle to the device context whose transform applies.
///
/// # Returns
/// `0`, the Win32 failure value.
///
/// # Notes
/// Missing implementation features:
/// - The run draws one screen whose map modes it does not let a driver
///   change, so the entry has no device transform to apply.
pub fn lp_to_dp(hdc: usize) -> i32 {
    let _ = hdc;
    0
}

/// Hands the print job its abort hook (`SetAbortProc`).
///
/// # Arguments
/// * `hdc` - A handle to the print job's device context.
///
/// # Returns
/// `SP_ERROR` (0), the Win32 failure value.
///
/// # Notes
/// Missing implementation features:
/// - `StartDoc` answers 0, so the abort entry has no job to hook, and no
///   print spool would call the hook back.
pub fn set_abort_proc(hdc: usize) -> i32 {
    let _ = hdc;
    0
}

/// Sets the viewport extent with the size of the change reported back
/// (`SetViewportExtEx`).
///
/// # Arguments
/// * `hdc` - A handle to the device context whose viewport is set.
///
/// # Returns
/// `BOOL::FALSE`, the Win32 failure value.
///
/// # Notes
/// Missing implementation features:
/// - The run draws one screen whose viewport extents no caller changes;
///   the entry answers FALSE and leaves the report pointer untouched.
pub fn set_viewport_ext_ex(hdc: usize) -> BOOL {
    let _ = hdc;
    BOOL::FALSE
}

/// Sets the window extent with the size of the change reported back
/// (`SetWindowExtEx`).
///
/// # Arguments
/// * `hdc` - A handle to the device context whose window extent is set.
///
/// # Returns
/// `BOOL::FALSE`, the Win32 failure value.
///
/// # Notes
/// Missing implementation features:
/// - See [`set_viewport_ext_ex`]: no map-mode seam lets a caller widen the
///   window extent.
pub fn set_window_ext_ex(hdc: usize) -> BOOL {
    let _ = hdc;
    BOOL::FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unmounted_driver_answers_the_failure_convention() {
        assert_eq!(
            create_dc_a(
                LPCSTR::NULL,
                LPCSTR::NULL,
                LPCSTR::NULL,
                core::ptr::null_mut()
            ),
            0
        );
        assert_eq!(get_device_caps(0, 0), 0);
        assert_eq!(lp_to_dp(0), 0);
        assert_eq!(set_abort_proc(0), 0);
        assert_eq!(set_viewport_ext_ex(0), BOOL::FALSE);
        assert_eq!(set_window_ext_ex(0), BOOL::FALSE);
    }
}
