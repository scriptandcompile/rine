//! Activation contexts: the `CreateActCtxW`/`ActivateActCtx` family the CRT
//! startup walks before the guest reaches its entry point.
//!
//! The run answers the family from two pieces of state: a live set of
//! context handles `CreateActCtxW` handed out in the session bundle, and
//! the stack of contexts the **calling thread** has activated, which
//! Windows keeps per thread and rine keeps per thread too. A thread the
//! guest spawns inherits the stack its creating thread had at the moment
//! `CreateThread` ran, the way Windows seeds a thread's context stack from
//! the creating thread (issue #112).

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use rine_types::errors::{BOOL, ERROR_INVALID_HANDLE};
use rine_types::handles::HANDLE;

use crate::process::set_last_error;

thread_local! {
    /// This thread's activation stack, innermost context last.
    static ACT_CTX_STACK: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

/// The run's activation-context state: the live handles, shared across
/// threads, in one cell of the session bundle.
#[derive(Default)]
struct ActCtxCell {
    /// The next context handle, a process-unique tagged pointer stand-in.
    next_handle: AtomicUsize,
    /// Handles `CreateActCtxW` handed out and `ReleaseActCtx` has not seen.
    live: Mutex<HashSet<usize>>,
}

impl ActCtxCell {
    /// The handle's live flag: a handle `CreateActCtxW` handed out and not
    /// yet released by the last `ReleaseActCtx`.
    fn is_live(&self, handle: usize) -> bool {
        self.live.lock().unwrap().contains(&handle)
    }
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

/// Activate the calling thread's context stack by pushing a context.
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
/// - No manifest lookup or assembly resolution rides the activation.
pub fn activate_act_ctx(context: HANDLE, cookie: Option<&mut usize>) -> BOOL {
    if !act_ctx_cell().is_live(context.as_raw() as usize) {
        set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    }

    if let Some(cookie) = cookie {
        *cookie = context.as_raw() as usize;
    }
    ACT_CTX_STACK.with(|stack| stack.borrow_mut().push(context.as_raw() as usize));
    BOOL::TRUE
}

/// Pop an activation from the calling thread's context stack by cookie.
///
/// # Arguments
/// * `index`: Which activation to pop; only `0` (the innermost) is honored.
/// * `cookie`: The cookie `ActivateActCtx` handed the activation.
///
/// # Safety
/// The cookie must name an activation the thread is holding.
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
    let _ = index;
    let popped = ACT_CTX_STACK.with(|stack| {
        let mut stack = stack.borrow_mut();
        match stack.iter().rposition(|entry| *entry == cookie) {
            Some(position) => {
                stack.remove(position);
                true
            }
            None => false,
        }
    });
    // A cookie the thread never pushed names no activation, unless it
    // still names a live context the thread can drop without activating.
    if !popped && !act_ctx_cell().is_live(cookie) {
        set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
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

/// Read the context the calling thread has innermost activated.
///
/// # Arguments
/// * `context`: Receives the innermost activated context handle.
///
/// # Safety
/// `context` must be a writable slot when given.
///
/// # Returns
/// `BOOL::TRUE` with `context` written: the innermost activation when the
/// thread holds one, and `0`, the null context Windows hands a thread with
/// no activation of its own.
///
/// # Notes
/// Missing implementation features:
/// - The null context answers with `0` rather than the process default
///   manifest context's handle: the run parses no manifest to activate.
pub fn get_current_act_ctx(context: Option<&mut usize>) -> BOOL {
    let innermost = ACT_CTX_STACK.with(|stack| stack.borrow().last().copied());
    if let Some(context) = context {
        *context = innermost.unwrap_or(0);
    }
    BOOL::TRUE
}

/// The calling thread's activation stack, for `CreateThread` to inherit
/// from: Windows seeds a new thread's context stack from the thread that
/// created it (issue #112).
pub(crate) fn current_thread_stack() -> Vec<usize> {
    ACT_CTX_STACK.with(|stack| stack.borrow().clone())
}

/// Seed the calling thread's activation stack, from the snapshot
/// `current_thread_stack` took on the creating thread.
pub(crate) fn set_current_thread_stack(stack: &[usize]) {
    ACT_CTX_STACK.with(|cell| *cell.borrow_mut() = stack.to_vec());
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
            get_current_act_ctx(Some(&mut current)).is_true(),
            "the popped stack answers the null context",
        );
        assert_eq!(current, 0, "the null context is `0`");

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

    #[test]
    fn a_new_thread_carries_its_creating_thread_stack() {
        let context = create_act_ctx(std::ptr::null());
        let mut cookie = 0;
        assert!(activate_act_ctx(context, Some(&mut cookie)).is_true());
        let inherited = current_thread_stack();
        assert_eq!(inherited, vec![context.as_raw() as usize]);

        // The snapshot seeds a new thread, which sees the inherited
        // context and pops its own copy.
        set_current_thread_stack(&inherited);
        assert!(get_current_act_ctx(Some(&mut cookie)).is_true());
        assert_eq!(cookie, context.as_raw() as usize, "inherited context");
        deactivate_act_ctx(0, cookie);
        assert!(get_current_act_ctx(Some(&mut cookie)).is_true());
        assert_eq!(cookie, 0, "the thread popped its own copy");
        release_act_ctx(context);
    }
}
