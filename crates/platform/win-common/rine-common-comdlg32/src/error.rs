use core::sync::atomic::{AtomicU32, Ordering};

// Owner: the common-dialog runtime's extended-error cell, which
// `CommDlgExtendedError` answers. It addresses no handle space. The run's
// session state bundle owns the cell (issue #91, roadmap R10d;
// docs/singleton-inventory.md).
#[derive(Default)]
struct DialogLastError(AtomicU32);

fn dialog_last_error() -> &'static DialogLastError {
    rine_types::session_state::state_cell(DialogLastError::default)
}

/// Common dialog extended error codes (subset).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum DialogErrorCode {
    None = 0,
    CderrInitialization = 0x0002,
    CderrDialogFailure = 0xFFFF,
    FnerrBufferTooSmall = 0x3003,
}

/// Retrieves the extended error code from the common dialog operations.
///
/// # Returns
/// The extended error code as a `u32`. This will be one of the values from the `DialogErrorCode` enum,
/// or potentially other values if additional error codes are defined in the future.
/// The caller can compare the returned value against the `DialogErrorCode` enum to determine the
/// specific error that occurred during the common dialog operation.
#[allow(non_snake_case)]
pub fn last_error() -> u32 {
    dialog_last_error().0.load(Ordering::Relaxed)
}

/// Sets the extended error code for common dialog operations.
///
/// # Arguments
/// * `code`: The `DialogErrorCode` value to set as the last error.
///
/// This function updates the dialog last-error cell with the provided error
/// code. It should be called by the common dialog implementations whenever
/// an error occurs, to allow callers to retrieve the extended error
/// information using the `last_error()` function. The error code should be
/// set according to the specific error that occurred, using the values
/// defined in the `DialogErrorCode` enum or any additional error codes that
/// may be defined in the future.
pub fn set_last_error(code: DialogErrorCode) {
    dialog_last_error().0.store(code as u32, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serial_test::serial;

    #[test]
    #[serial]
    fn set_and_read_each_code() {
        for code in &[
            DialogErrorCode::None,
            DialogErrorCode::CderrInitialization,
            DialogErrorCode::CderrDialogFailure,
            DialogErrorCode::FnerrBufferTooSmall,
        ] {
            set_last_error(*code);
            assert_eq!(last_error(), *code as u32);
        }
    }

    #[test]
    #[serial]
    fn last_error_overwrites_previous() {
        set_last_error(DialogErrorCode::CderrInitialization);
        assert_eq!(last_error(), 0x0002);

        set_last_error(DialogErrorCode::FnerrBufferTooSmall);
        assert_eq!(last_error(), 0x3003);
    }

    #[test]
    #[serial]
    fn error_persists_until_overwritten() {
        set_last_error(DialogErrorCode::CderrDialogFailure);
        // read it multiple times — it should stay the same
        for _ in 0..10 {
            assert_eq!(last_error(), 0xFFFF);
        }
    }
}
