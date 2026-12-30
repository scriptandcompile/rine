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
/// A device-context handle in the single GDI/device-context handle space,
/// naming a registered record the print path can draw through and close.
///
/// # Notes
/// Missing implementation features:
/// - No device driver is mounted, so the answered device context carries no
///   device behind it: every device query against it answers the zero a
///   missing device would, and it starts with the empty selected state a
///   memory device context gets.
pub fn create_dc_a(driver: LPCSTR, device: LPCSTR, output: LPCSTR, dev_mode: *mut c_void) -> usize {
    let _ = (driver, device, output, dev_mode);
    // The handle answers the print path's own handle tests and names a
    // registered record the print path can select into, answer metrics
    // from, and close with `DeleteDC`, like any created memory DC.
    crate::state::with_gdi_state(|state| {
        let hdc = state.alloc_handle();
        state
            .dcs
            .insert(hdc, crate::objects::DeviceContext::default());
        hdc
    })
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
/// - The device context `CreateDCA` answers has no device behind it, so the
///   query never meets a printer whose capabilities it could report.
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
        assert_ne!(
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

    #[test]
    fn the_stub_printer_names_a_metric_answerable_deletable_record() {
        let printer = create_dc_a(
            LPCSTR::NULL,
            LPCSTR::NULL,
            LPCSTR::NULL,
            core::ptr::null_mut(),
        );
        // The answered device context lands in the one DC table like a
        // created memory DC: metrics answer from it, and `DeleteDC`
        // releases the record and recycles the handle slot.
        crate::state::with_gdi_state(|state| {
            assert!(
                crate::ops::text::get_text_metrics(state, printer).is_some(),
                "the print path answers metrics from the printer's record"
            );
            assert_eq!(
                unsafe { crate::ops::object_ops::delete_dc(state, printer) },
                BOOL::TRUE
            );
            assert!(crate::ops::text::get_text_metrics(state, printer).is_none());
        });
    }
}
