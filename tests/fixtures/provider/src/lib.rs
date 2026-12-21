//! The fixture dynamic provider library: it supplies `kernel32.dll`'s
//! `GetVersion` with a packed version no built-in answers, so an integration
//! run tells the config-file provider from the built-ins by the answer its
//! guest receives (issue #57).
//!
//! This is a test artifact, never shipped or auto-registered: the launchers
//! read it from the config file's `dll.providers` entries.

use rine_dlls::{DllPlugin, Export};

/// The packed version the provider answers `GetVersion` with:
/// `LOBYTE(LOWORD)` major 0x22, `HIBYTE(LOWORD)` minor 0x33, `HIWORD` build
/// 0x1222. No built-in answers this version, and the integration test names
/// the same digits.
pub const PROVIDER_VERSION: u32 = 0x1222_3322;

#[cfg(target_arch = "x86_64")]
unsafe extern "win64" fn provider_get_version() -> u32 {
    PROVIDER_VERSION
}

#[cfg(not(target_arch = "x86_64"))]
unsafe extern "stdcall" fn provider_get_version() -> u32 {
    PROVIDER_VERSION
}

struct ProviderKernel32;

impl DllPlugin for ProviderKernel32 {
    fn dll_names(&self) -> &[&str] {
        &["kernel32.dll"]
    }

    fn exports(&self) -> Vec<Export> {
        vec![Export::Func(
            "GetVersion",
            rine_dlls::as_win_api!(provider_get_version),
        )]
    }
}

rine_dlls::export_dynamic_provider!(|| ProviderKernel32);
