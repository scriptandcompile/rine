//! rine's run path, as a library the `rine` binary itself calls.
//!
//! Issue #65 (roadmap R7a): this lib target owns every module the binary's
//! `main` owned — the CLI surface, the commands, the compat and subsystem
//! layers, the config manager, the installer integrations, the PE probe, and
//! the build identity. `main` is the first consumer: it parses the CLI and
//! opts into logging, then hands the run to [`commands::run_command`] so the
//! process-seam integration suite exercises the embedded engine unchanged.
//!
//! Issue #66 (roadmap R7b) adds the session: [`session::GuestSession`] is
//! the one typed entry point a driver calls, holding the run inputs the CLI
//! spells as flags and env. The binary's run command builds one.
//!
//! Issue #72 (roadmap R8a) adds the state provider: `state` is the
//! session-side store a run's dev alloc/free traffic folds into, and the
//! place the region map query answers from.

// The binary's first consumer sees the `cli` surface, the `commands` run
// path, and the typed `session`; the rest stay crate-internal, exactly as
// they were while `main` declared them.
mod build_identity;
pub mod cli;
pub mod commands;
mod compat;
mod config;
mod integration;
mod pe;
pub mod session;
#[cfg(feature = "dev")]
mod state;
mod subsys;

/// Accessor for the one device-context state (issue #2).
///
/// The loader dlopens each reimplemented DLL as its own shared object; the
/// provider images resolve their device-context table and GDI handle
/// allocator through this symbol so a window DC acquired by user32's
/// `GetDC` is recognized by gdi32's object operations. The contract and its
/// safety conditions are documented on
/// [`rine_common_gdi32::host_gdi_state_cell`].
///
/// The launcher binary pins this export into its own image (see
/// `crates/rine/src/main.rs`), so the plugin lookups resolve it even though
/// no launcher code calls it.
#[unsafe(no_mangle)]
pub extern "C" fn rine_gdi_state_acquire() -> *const core::ffi::c_void {
    rine_common_gdi32::host_gdi_state_cell() as *const _ as *const core::ffi::c_void
}

/// Accessor for the active session's state bundle (issue #87, roadmap R10b).
///
/// The loader dlopens each reimplemented DLL as its own shared object; the
/// provider images resolve the run's kernel handle space and TLS slot index
/// space through this symbol, so host and providers answer from one bundle
/// instead of each keeping a copy of the runtime's process statics. The
/// bundle itself, its owner, and the accessor's fallback rules are
/// documented on [`rine_types::session_state`].
///
/// The launcher binary pins this export into its own image (see
/// `crates/rine/src/main.rs`), so the plugin lookups resolve it even though
/// no launcher code calls it.
#[unsafe(no_mangle)]
pub extern "C" fn rine_session_state_acquire() -> *const core::ffi::c_void {
    rine_types::session_state::acquired_session_state() as *const _ as *const core::ffi::c_void
}

/// Accessors for the one last-error value (issue #5).
///
/// Every reimplemented DLL image resolves the calling thread's last-error
/// value through these host exports, so a failure reported by the user32 or
/// gdi32 image is visible to a guest calling `GetLastError` in the kernel32
/// image. The storage, its fallback rules, and the accessors' safety
/// contract are documented on [`rine_types::last_error`].
///
/// The launcher binary pins these exports like [`rine_gdi_state_acquire`].
#[unsafe(no_mangle)]
pub extern "C" fn rine_last_error_set(error_code: u32) {
    rine_types::last_error::set_thread_last_error(error_code);
}

/// Read the calling thread's last-error value; see [`rine_last_error_set`].
#[unsafe(no_mangle)]
pub extern "C" fn rine_last_error_get() -> u32 {
    rine_types::last_error::get_thread_last_error()
}
