//! The fixture ABI v2 provider library: `role: Override` entries replace
//! `kernel32.dll`'s `GetVersion` — by name — and ordinal 61, the number the
//! built-in pair declares beside `GetCurrentProcessId` — by number — ahead
//! of the built-in answers, while every other kernel32 export keeps coming
//! from the built-ins (issues #58, #59).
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

/// The sentinel pid the ordinal-keyed override answers kernel32 ordinal 61
/// with (issue #59): the number the built-in plugin declares beside
/// `GetCurrentProcessId` with `#[rine_dlls::ordinal(61)]`, and the same
/// number the ordinal import library's `@61 NONAME` def carries (issue #21)
/// — the comments in each name the others. No built-in answers this pid.
pub const OVERRIDE_PID: u32 = 0x1234_5678;

#[cfg(target_arch = "x86_64")]
unsafe extern "win64" fn override_get_version() -> u32 {
    OVERRIDE_VERSION
}

#[cfg(target_arch = "x86_64")]
unsafe extern "win64" fn override_get_current_process_id() -> u32 {
    OVERRIDE_PID
}

#[cfg(not(target_arch = "x86_64"))]
unsafe extern "stdcall" fn override_get_version() -> u32 {
    OVERRIDE_VERSION
}

#[cfg(not(target_arch = "x86_64"))]
unsafe extern "stdcall" fn override_get_current_process_id() -> u32 {
    OVERRIDE_PID
}

/// A pointer to a process-lifetime C string literal, shared by one read-only
/// static across the process: the literal outlives every reader.
#[repr(transparent)]
#[derive(Clone, Copy)]
struct NamePtr(*const std::ffi::c_char);

// SAFETY: the pointee is a `c"..."` literal, live for the process lifetime.
unsafe impl Sync for NamePtr {}

static DLL_NAMES: [NamePtr; 1] = [NamePtr(c"kernel32.dll".as_ptr())];

// The override entries ride the `recorded_export!` wrapper (issue #63): the
// wrapper registers ahead of the bare export, records one `ApiCall` event
// with the export's name, scalar slots, answer, and the `override` tag
// naming the hook lane, then hands the guest the override's own answer.
// The wrapper vocabulary travels from the host crate beside the ABI struct,
// and this fixture still spells the entry itself.

/// Builds both entries, wrapping each bare override export in its recording
/// wrapper. The `$abi` spelling follows the arch: `win64` beside the x64
/// launcher, `stdcall` beside the i686 helper.
macro_rules! wrapped_override_entries {
    ($abi:literal) => {
        vec![
            DynamicProviderExportV2 {
                dll_name: c"kernel32.dll".as_ptr(),
                export_name: c"GetVersion".as_ptr(),
                ordinal: 0,
                kind: DynamicProviderExportKind::NamedFunction,
                status: DynamicProviderExportStatus::Implemented,
                target: rine_dlls::recorded_export!(
                    "kernel32.dll",
                    "GetVersion",
                    "override",
                    scalar,
                    $abi,
                    override_get_version
                ) as *const (),
                role: DynamicProviderExportRole::Override,
                // The call-through lane (issue #60) writes the original
                // slot; an override has nothing to tail-call.
                original_slot: std::ptr::null_mut(),
            },
            // The ordinal-keyed entry (issue #59): keyed by the number
            // beside `GetCurrentProcessId`, it answers the guest that binds
            // that export by import-table number or `GetProcAddress`'
            // MAKEINTRESOURCE argument, while the name lane beside it keeps
            // its supplier. Its wrapper names the export the number claims.
            DynamicProviderExportV2 {
                dll_name: c"kernel32.dll".as_ptr(),
                export_name: std::ptr::null(),
                ordinal: 61,
                kind: DynamicProviderExportKind::OrdinalFunction,
                status: DynamicProviderExportStatus::Implemented,
                target: rine_dlls::recorded_export!(
                    "kernel32.dll",
                    "GetCurrentProcessId",
                    "override",
                    scalar,
                    $abi,
                    override_get_current_process_id
                ) as *const (),
                role: DynamicProviderExportRole::Override,
                original_slot: std::ptr::null_mut(),
            },
        ]
    };
}

/// The entries this library registers, built once per load beside the
/// wrapper function pointers they carry.
static EXPORTS: std::sync::OnceLock<Vec<DynamicProviderExportV2>> = std::sync::OnceLock::new();

/// The v2 entrypoint, spelling the descriptor this library's statics carry.
#[unsafe(no_mangle)]
pub extern "C" fn rine_dynamic_provider_v2() -> *const DynamicProviderDescriptor {
    static DESCRIPTOR: std::sync::OnceLock<DynamicProviderDescriptor> = std::sync::OnceLock::new();
    DESCRIPTOR.get_or_init(|| {
        let exports = EXPORTS.get_or_init(|| {
            #[cfg(target_arch = "x86_64")]
            {
                wrapped_override_entries!("win64")
            }
            #[cfg(not(target_arch = "x86_64"))]
            {
                wrapped_override_entries!("stdcall")
            }
        });
        DynamicProviderDescriptor {
            abi_version: DYNAMIC_PROVIDER_ABI_VERSION_V2,
            arch: DynamicProviderArch::current(),
            provider_name: c"fixture-override-provider".as_ptr(),
            dll_count: DLL_NAMES.len(),
            dll_names: DLL_NAMES.as_ptr() as *const *const std::ffi::c_char,
            export_count: exports.len(),
            exports: exports.as_ptr() as *const rine_dlls::DynamicProviderExport,
        }
    })
}
