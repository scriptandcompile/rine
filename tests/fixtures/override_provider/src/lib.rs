//! The fixture ABI v2 provider library: one `role: Override` entry replaces
//! `kernel32.dll`'s `GetVersion` ahead of the built-in answer, while every
//! other kernel32 export keeps coming from the built-ins (issue #58).
//!
//! Unlike the v1 fixture provider, this library spells its entrypoint by
//! hand: the role and original-slot fields have no `DllPlugin` vocabulary to
//! travel through, and a test provider that spells the ABI directly never
//! depends on the host-side convenience macros drifting.
//!
//! This is a test artifact, never shipped or auto-registered: the launchers
//! read it from the config file's `dll.providers` entries.

use rine_dlls::{
    DYNAMIC_PROVIDER_ABI_VERSION_V2, DynamicProviderArch, DynamicProviderDescriptor,
    DynamicProviderExportKind, DynamicProviderExportRole, DynamicProviderExportStatus,
    DynamicProviderExportV2,
};

/// The packed version the override answers `GetVersion` with: `LOBYTE`
/// major 0x21, `HIBYTE` minor 0x32, `HIWORD` build 0x2221. No built-in and
/// no v1 fixture provider answers this version, and the integration test
/// names the same digits.
pub const OVERRIDE_VERSION: u32 = 0x2132_2221;

#[cfg(target_arch = "x86_64")]
unsafe extern "win64" fn override_get_version() -> u32 {
    OVERRIDE_VERSION
}

#[cfg(not(target_arch = "x86_64"))]
unsafe extern "stdcall" fn override_get_version() -> u32 {
    OVERRIDE_VERSION
}

/// A pointer to a process-lifetime C string literal, shared by one read-only
/// static across the process: the literal outlives every reader.
#[repr(transparent)]
#[derive(Clone, Copy)]
struct NamePtr(*const std::ffi::c_char);

// SAFETY: the pointee is a `c"..."` literal, live for the process lifetime.
unsafe impl Sync for NamePtr {}

static DLL_NAMES: [NamePtr; 1] = [NamePtr(c"kernel32.dll".as_ptr())];

static EXPORTS: [DynamicProviderExportV2; 1] = [DynamicProviderExportV2 {
    dll_name: c"kernel32.dll".as_ptr(),
    export_name: c"GetVersion".as_ptr(),
    ordinal: 0,
    kind: DynamicProviderExportKind::NamedFunction,
    status: DynamicProviderExportStatus::Implemented,
    target: override_get_version as *const (),
    role: DynamicProviderExportRole::Override,
    // The call-through lane (issue #60) writes the original slot; an
    // override has nothing to tail-call.
    original_slot: std::ptr::null_mut(),
}];

/// The v2 entrypoint, spelling the descriptor this library's statics carry.
#[unsafe(no_mangle)]
pub extern "C" fn rine_dynamic_provider_v2() -> *const DynamicProviderDescriptor {
    static DESCRIPTOR: std::sync::OnceLock<DynamicProviderDescriptor> = std::sync::OnceLock::new();
    DESCRIPTOR.get_or_init(|| DynamicProviderDescriptor {
        abi_version: DYNAMIC_PROVIDER_ABI_VERSION_V2,
        arch: DynamicProviderArch::current(),
        provider_name: c"fixture-override-provider".as_ptr(),
        dll_count: DLL_NAMES.len(),
        dll_names: DLL_NAMES.as_ptr() as *const *const std::ffi::c_char,
        export_count: EXPORTS.len(),
        exports: EXPORTS.as_ptr() as *const rine_dlls::DynamicProviderExport,
    })
}
