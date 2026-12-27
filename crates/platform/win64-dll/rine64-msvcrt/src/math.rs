//! msvcrt math functions.

use rine_common_msvcrt as common;

/// Compute the square root of `x`.
///
/// # Arguments
/// * `x` - The value to compute the square root of.
///
/// # Safety
/// This function is safe to call with any `f64` value.
/// However, if `x` is negative, it will set `errno` to `EDOM` and invoke the user math error handler if one is registered,
/// which may have side effects depending on the handler's implementation.
///
/// # Return values
/// The square root of `x`, or `NaN` if `x` is negative.
/// In the case of a negative input, `errno` is set to `EDOM` and the user math error handler is invoked if one is registered.
#[rine_dlls::implemented]
pub unsafe extern "win64" fn sqrt(x: f64) -> f64 {
    common::sqrt(x)
}

/// Compute the arc cosine of `x`.
///
/// # Arguments
/// * `x` - The value to compute the arc cosine of.
///
/// # Safety
/// This function is safe to call with any `f64` value.
/// However, if `x` falls outside the domain `[-1.0, 1.0]`, it will set
/// `errno` to `EDOM` and invoke the user math error handler if one is
/// registered.
///
/// # Returns
/// The arc cosine of `x` in radians, or `NaN` if `x` is outside the domain.
#[rine_dlls::implemented]
pub unsafe extern "win64" fn acos(x: f64) -> f64 {
    common::acos(x)
}

/// Check whether the value names a NaN, as the old MSVCRT `_isnan` does.
///
/// # Arguments
/// * `x` - The value to test.
///
/// # Safety
/// The value carries no guest-memory contract.
///
/// # Returns
/// `1` when `x` is a NaN, `0` otherwise.
#[rine_dlls::implemented]
pub unsafe extern "win64" fn _isnan(x: f64) -> i32 {
    common::isnan(x)
}
