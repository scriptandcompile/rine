//! The host-side exit-code stage a plugin's copy of the runtime hands its
//! process exit to.
//!
//! Each dlopen'd DLL plugin carries its own copy of the runtime crates, so
//! its [`FaultRecord`]-staging, run-record-staging, and fault-dispatcher
//! state are not the launcher's. When a guest calls `TerminateProcess` and
//! the export runs inside a plugin image, the plugin hands the exit to the
//! launcher's copy: the launcher publishes its exit-code stage (ADR-0001)
//! as a plain function pointer, and every loaded plugin installs it into
//! this module's copy through the exported installer below — the same
//! install-the-host's-function pattern as
//! [`crate::dev_hooks::rine_install_host_dev_hook`].
//!
//! [`FaultRecord`]: crate::fault_record::FaultRecord

use std::sync::atomic::{AtomicUsize, Ordering};

/// The host's exit-code stage: it writes the staged run record and leaves
/// the process through the low-level exit seam, skipping the clean-run
/// exit handlers the way Windows terminates a process.
pub type ProcessExitHook = unsafe extern "C" fn(exit_code: i32) -> !;

/// The process-exit hook installed in this module's copy of the slot.
//
// Owner: the launcher's exit-code stage, published as a plain function
// pointer and installed by the exported installer into each image's copy.
// Stays process-wide: a published seam holding one host function address,
// no handle space (docs/singleton-inventory.md).
static PROCESS_EXIT_HOOK: AtomicUsize = AtomicUsize::new(0);

/// The installed hook, if any: the plugin copy's `TerminateProcess` drives
/// the host's exit-code stage through it instead of its own.
pub fn installed_process_exit_hook() -> Option<ProcessExitHook> {
    let value = PROCESS_EXIT_HOOK.load(Ordering::Acquire);
    if value == 0 {
        None
    } else {
        // SAFETY: the installer's contract takes only `ProcessExitHook`
        // values, kept alive by the host for the process's lifetime; the
        // only writes to this slot come from that installer.
        Some(unsafe { std::mem::transmute::<usize, ProcessExitHook>(value) })
    }
}

/// Hand a plugin copy of the runtime the host's exit-code stage, as a plain
/// function pointer. A plugin loads after the launcher publishes its hook,
/// and the pointer names code the host keeps alive for the process's life.
///
/// # Safety
///
/// `hook` must be a [`ProcessExitHook`] the host keeps valid for the
/// process's lifetime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rine_install_host_process_exit_hook(hook: usize) -> std::ffi::c_int {
    if hook == 0 {
        return 0;
    }
    (PROCESS_EXIT_HOOK.swap(hook, Ordering::AcqRel) == 0) as std::ffi::c_int
}

/// The export name a host looks up to reach
/// [`rine_install_host_process_exit_hook`].
pub const RINE_HOST_PROCESS_EXIT_HOOK_EXPORT: &[u8] = b"rine_install_host_process_exit_hook\0";
