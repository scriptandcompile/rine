//! Activation contexts: the `CreateActCtxW`/`ActivateActCtx` family the CRT
//! startup walks before the guest reaches its entry point.
//!
//! The run answers the family from one state cell in the session bundle:
//! a live set of context handles `CreateActCtxW` handed out, and the stack
//! of contexts the run has activated. Windows keeps that stack per thread;
//! rine keeps one stack for the run and says so below.

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use rine_types::errors::{BOOL, ERROR_INVALID_HANDLE};
use rine_types::handles::HANDLE;

use crate::process::set_last_error;

/// The run's activation-context state: the live handles and the activation
/// stack, in one cell of the session bundle.
#[derive(Default)]
struct ActCtxCell {
    /// The next context handle, a process-unique tagged pointer stand-in.
    next_handle: AtomicUsize,
    /// Handles `CreateActCtxW` handed out and `ReleaseActCtx` has not seen.
    live: Mutex<HashSet<usize>>,
    /// The run's activation stack, innermost context last.
    stack: Mutex<Vec<usize>>,
}

fn act_ctx_cell() -> &'static ActCtxCell {
    rine_types::session_state::state_cell(ActCtxCell::default)
}

/// Create an activation context from a manifest description.
///
/// # Arguments
/// * `_act_ctx`: Pointer to the guest's `ACTCTXW` structure describing the
///   manifest, its source file, and its flags.
///
/// # Safety
/// `_act_ctx` must point to a readable `ACTCTXW` block of the guest's own
/// bitness when a real manifest is honored; the stub reads none of it.
///
/// # Returns
/// A live context handle. Windows answers `INVALID_HANDLE_VALUE` only when
/// it cannot load the manifest; rine reads no manifest, so every call
/// lands a live handle.
///
/// # Notes
/// Missing implementation features:
/// - The `ACTCTXW` block — `lpSource` manifest, `lpAssemblyDirectory`,
///   `lpResourceName`, flags — is not read: the run answers a live handle
///   that carries no manifest.
/// - A released context keeps its handle cell; no manifest store frees it.
pub fn create_act_ctx(_act_ctx: *const u8) -> HANDLE {
    let handle = act_ctx_cell().next_handle.fetch_add(1, Ordering::Relaxed);
    // A context handle is a small odd number, never a pointer the guest
    // dereferences; `0` and `-1` stay clear of the space.
    let handle = (handle << 4) | 0xB;
    act_ctx_cell().live.lock().unwrap().insert(handle);
    HANDLE::from_raw(handle as isize)
}

/// Activate the current thread's context stack by pushing a context.
///
/// # Arguments
/// * `context`: The context handle from `CreateActCtxW` to activate.
/// * `cookie`: Receives the activation cookie `DeactivateActCtx` matches.
///
/// # Safety
/// `cookie` must be a writable slot for the activation cookie.
///
/// # Returns
/// `BOOL::TRUE` with `cookie` written for a live context handle;
/// `BOOL::FALSE` with `ERROR_INVALID_HANDLE` for any other value.
///
/// # Notes
/// Missing implementation features:
/// - The stack is the run's, not the calling thread's: Windows keeps one
///   activation stack per thread.
/// - No manifest lookup or assembly resolution rides the activation.
pub fn activate_act_ctx(context: HANDLE, cookie: Option<&mut usize>) -> BOOL {
    let cell = act_ctx_cell();
    if !cell
        .live
        .lock()
        .unwrap()
        .contains(&(context.as_raw() as usize))
    {
        set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    }

    if let Some(cookie) = cookie {
        *cookie = context.as_raw() as usize;
    }
    cell.stack.lock().unwrap().push(context.as_raw() as usize);
    BOOL::TRUE
}

/// Pop an activation from the context stack by cookie.
///
/// # Arguments
/// * `index`: Which activation to pop; only `0` (the innermost) is honored.
/// * `cookie`: The cookie `ActivateActCtx` handed the activation.
///
/// # Safety
/// The cookie must name an activation the run is holding.
///
/// # Returns
/// `BOOL::TRUE` when the cookie names a live context; `BOOL::FALSE` with
/// `ERROR_INVALID_HANDLE` otherwise.
///
/// # Notes
/// Missing implementation features:
/// - `index` other than `0` is not honored: Windows deactivates a context
///   at a stack depth, rine only pops the innermost.
pub fn deactivate_act_ctx(index: u32, cookie: usize) -> BOOL {
    let cell = act_ctx_cell();
    if !cell.live.lock().unwrap().contains(&cookie) {
        set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    }
    let _ = index;

    let mut stack = cell.stack.lock().unwrap();
    if let Some(top) = stack.last() {
        if *top == cookie {
            stack.pop();
        } else {
            let position = stack.iter().rposition(|entry| *entry == cookie);
            if let Some(position) = position {
                stack.remove(position);
            }
        }
    }

    BOOL::TRUE
}

/// Release an activation context handle.
///
/// # Arguments
/// * `context`: The context handle to release.
///
/// # Safety
/// `context` must name a handle `CreateActCtxW` handed out and not yet
/// released.
///
/// # Notes
/// Missing implementation features:
/// - Releasing the last reference does not free the handle's cell: the run
///   keeps it for the lifetime of the session.
pub fn release_act_ctx(context: HANDLE) {
    act_ctx_cell()
        .live
        .lock()
        .unwrap()
        .remove(&(context.as_raw() as usize));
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
/// `BOOL::TRUE` with `context` written when the run holds an activation;
/// `BOOL::FALSE` with `ERROR_INVALID_HANDLE` when it holds none.
///
/// # Notes
/// Missing implementation features:
/// - The read answers the run's stack, not the calling thread's; Windows
///   keeps one activation stack per thread.
/// - Windows answers no activation with `ERROR_NO_ACTIVE_CONTEXTS`; rine
///   reports the plain invalid-handle code.
pub fn get_current_act_ctx(context: Option<&mut usize>) -> BOOL {
    let stack = act_ctx_cell().stack.lock().unwrap();
    match stack.last() {
        Some(cookie) => {
            if let Some(context) = context {
                *context = *cookie;
            }
            BOOL::TRUE
        }
        None => {
            set_last_error(ERROR_INVALID_HANDLE);
            BOOL::FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_family_walks_one_context_from_create_through_release() {
        let context = create_act_ctx(std::ptr::null());
        assert_ne!(context, HANDLE::INVALID, "a created context answers");

        let mut cookie = 0;
        assert!(activate_act_ctx(context, Some(&mut cookie)).is_true());
        let mut current = 0;
        assert!(get_current_act_ctx(Some(&mut current)).is_true());
        assert_eq!(current, cookie);
        assert!(deactivate_act_ctx(0, cookie).is_true());
        assert!(
            get_current_act_ctx(Some(&mut current)).is_false(),
            "the popped stack answers no activation",
        );

        release_act_ctx(context);
        assert!(
            activate_act_ctx(context, Some(&mut cookie)).is_false(),
            "a released handle names no live context",
        );
    }

    #[test]
    fn an_unknown_handle_answers_invalid() {
        let mut cookie = 0;
        assert!(activate_act_ctx(HANDLE::from_raw(0x1234), Some(&mut cookie)).is_false());
        assert!(deactivate_act_ctx(0, 0x1234).is_false());
    }
}
