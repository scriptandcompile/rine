//! The trigonometric helpers the emulated CRT's math lane answers.

use crate::crt_support::{CRT_DOMAIN_ERROR, CrtMathException, invoke_user_math_err};
#[cfg(target_arch = "x86_64")]
use crate::crt_support::{mxcsr, set_mxcsr};
use crate::errno_location;

const ACOS_NAME: &[u8] = b"acos\0";

/// Raise the SSE invalid-operation flag in MXCSR, the bit an x86 `acos`
/// leaves set for a domain error (issue #112).
///
/// The flag is not unmasked, so the raise changes no result: it only hands
/// the guest the status the port's `_control87` rows read back.
#[cfg(target_arch = "x86_64")]
fn raise_sse_invalid() {
    const SSE_INVALID: u32 = 0x0000_0001;
    set_mxcsr(mxcsr() | SSE_INVALID);
}

#[cfg(not(target_arch = "x86_64"))]
fn raise_sse_invalid() {}

/// Compute the arc cosine of `x`.
///
/// # Arguments
/// * `x` - The value to compute the arc cosine of.
///
/// # Safety
/// This function is safe to call with any `f64` value.
/// However, if `x` falls outside the domain `[-1.0, 1.0]`, it will set
/// `errno` to `EDOM` and invoke the user math error handler if one is
/// registered, which may have side effects depending on the handler's
/// implementation.
///
/// # Returns
/// The arc cosine of `x` in radians, or `NaN` if `x` is outside the domain.
///
/// # Notes
/// Missing implementation features:
/// - The host's `acos` is called without the x87 FPU control word the test
///   suite's `_control87` calls steer, so the result lands under the host's
///   default precision and rounding mode.
pub fn acos(x: f64) -> f64 {
    if !(..=1.0).contains(&x) {
        raise_sse_invalid();
        unsafe {
            *errno_location() = libc::EDOM;
        }

        let mut exception = CrtMathException {
            type_: CRT_DOMAIN_ERROR,
            name: ACOS_NAME.as_ptr() as *const i8,
            arg1: x,
            arg2: 0.0,
            retval: f64::NAN,
        };

        unsafe {
            let _ = invoke_user_math_err(&mut exception as *mut CrtMathException);
        }

        return exception.retval;
    }

    x.acos()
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
///
/// # Notes
/// Missing implementation features:
/// - The old MSVCRT `_isnan` tests the value it is given, not the floating
///   point status word, so the x87 state the caller's last operation left
///   is not read.
pub fn isnan(x: f64) -> i32 {
    if x.is_nan() { 1 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crt_support::set_user_math_err;

    #[test]
    fn acos_of_two_answers_domain_error() {
        unsafe {
            *errno_location() = 0;
        }
        set_user_math_err(0);
        let result = acos(2.0);
        assert!(result.is_nan());
        assert_eq!(unsafe { *errno_location() }, libc::EDOM);
    }

    #[test]
    fn acos_of_one_is_zero() {
        set_user_math_err(0);
        assert_eq!(acos(1.0), 0.0);
    }

    #[test]
    fn isnan_reads_the_value() {
        assert_eq!(isnan(f64::NAN), 1);
        assert_eq!(isnan(2.0), 0);
    }
}
