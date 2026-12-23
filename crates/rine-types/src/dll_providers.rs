//! The set of config-file DLL providers the launcher publishes to its
//! dlopen'd DLL plugins.
//!
//! Each dlopen'd DLL plugin carries its own copy of the runtime crates, and
//! the plugin's copy of the DLL registry — consulted by a guest's runtime
//! `GetProcAddress` on a plugin-backed handle and by the plugin's
//! `LoadLibrary` — is not the launcher's. The launcher's loader binds the
//! guest's import-table slots before any plugin code runs, so a provider's
//! per-export override entries (issue #58) reach the guest through the
//! import-table lane without the plugin ever consulting them; the runtime
//! lookups need the same providers. The launcher publishes its dll config as
//! a leaked heap value, and every provider library opened after that
//! installs it into this module's copy of itself through the exported
//! installer below — the same install-the-host's-function pattern as
//! [`crate::dev_hooks::rine_install_host_dev_hook`].

use crate::config::DllConfig;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The dll config installed in this copy of the module's slot.
//
// Owner: the runtime that published the run's dll config — the launcher's
// copy, and the host function every plugin image's copy installs. It
// addresses no handle space: one leaked `DllConfig` pointer. Stays
// process-wide: a published config seam plugins read before a run
// (docs/singleton-inventory.md).
static DLL_PROVIDER_CONFIG: AtomicUsize = AtomicUsize::new(0);

/// The installed dll config, if any: a plugin's copy of the DLL registry
/// registers the extending and stacking config-file providers beside its
/// built-ins, the way the launcher's copy does (issue #59).
pub fn installed_dll_provider_config() -> Option<&'static DllConfig> {
    let value = DLL_PROVIDER_CONFIG.load(Ordering::Acquire);
    if value == 0 {
        return None;
    }
    // SAFETY: the installer's contract takes only a pointer to a `DllConfig`
    // the host leaked and keeps valid for the process's lifetime; the only
    // writes to this slot come from that installer.
    Some(unsafe { &*(value as *const DllConfig) })
}

/// Hand a plugin copy of the runtime the run's config-file providers, as a
/// pointer to the host's leaked `DllConfig`. The installer answers 1 when it
/// fills a slot that held no config yet, and 0 when it replaces a slot that
/// already held one: the host publishes one run's config, so a repeat names
/// a library opened twice, and the later pointer is the one kept.
///
/// # Safety
///
/// `config` must be a [`DllConfig`] pointer the host keeps valid for the
/// process's lifetime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rine_install_host_dll_providers(config: usize) -> std::ffi::c_int {
    if config == 0 {
        return 0;
    }
    (DLL_PROVIDER_CONFIG.swap(config, Ordering::AcqRel) == 0) as std::ffi::c_int
}

/// The export name a host looks up to reach
/// [`rine_install_host_dll_providers`].
pub const RINE_HOST_DLL_PROVIDERS_EXPORT: &[u8] = b"rine_install_host_dll_providers\0";
