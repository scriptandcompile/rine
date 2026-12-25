//! kernel32 activation-context exports: the `CreateActCtxW` family the CRT
//! startup walks before the guest reaches its entry point.

use rine_common_kernel32::actctx as common;
use rine_types::handles::HANDLE;

/// Create an activation context from a manifest description.
///
/// # Arguments
/// * `act_ctx`: Pointer to the guest's `ACTCTXW` structure describing the
///   manifest.
///
/// # Safety
/// `act_ctx` must point to a readable `ACTCTXW` block of the guest's own
/// bitness.
///
/// # Returns
/// A context handle, or `INVALID_HANDLE_VALUE` — see
/// [`common::create_act_ctx`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateActCtxW(act_ctx: *const u8) -> HANDLE {
    common::create_act_ctx(act_ctx)
}

/// Push a context onto the current thread's activation stack.
///
/// # Arguments
/// * `context`: The context handle from `CreateActCtxW` to activate.
/// * `cookie`: Receives the activation cookie.
///
/// # Safety
/// `cookie` must be a writable slot for the activation cookie.
///
/// # Returns
/// `BOOL::TRUE` on success — see [`common::activate_act_ctx`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ActivateActCtx(
    context: HANDLE,
    cookie: *mut usize,
) -> rine_types::errors::BOOL {
    common::activate_act_ctx(context, unsafe { cookie.as_mut() })
}

/// Pop an activation from the context stack by cookie.
///
/// # Arguments
/// * `index`: Which activation to pop.
/// * `cookie`: The cookie `ActivateActCtx` handed the activation.
///
/// # Safety
/// The cookie must name an activation the run is holding.
///
/// # Returns
/// `BOOL::TRUE` on success — see [`common::deactivate_act_ctx`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DeactivateActCtx(
    index: u32,
    cookie: usize,
) -> rine_types::errors::BOOL {
    common::deactivate_act_ctx(index, cookie)
}

/// Read the context the run has innermost activated.
///
/// # Arguments
/// * `context`: Receives the innermost activated context handle.
///
/// # Safety
/// `context` must be a writable slot when given.
///
/// # Returns
/// `BOOL::TRUE` on success — see [`common::get_current_act_ctx`].
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCurrentActCtx(context: *mut usize) -> rine_types::errors::BOOL {
    common::get_current_act_ctx(unsafe { context.as_mut() })
}

/// Release an activation context handle.
///
/// # Arguments
/// * `context`: The context handle to release.
///
/// # Safety
/// `context` must name a handle `CreateActCtxW` handed out and not yet
/// released.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ReleaseActCtx(context: HANDLE) {
    common::release_act_ctx(context)
}
