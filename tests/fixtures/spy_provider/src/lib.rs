//! The fixture ABI v2 spy provider library: `role: CallThrough` entries
//! wrap `kernel32.dll`'s `GetVersion` — supplied by the v1 fixture
//! provider beside it — and `Sleep` — supplied by the built-ins — through
//! the original-function slot their entries carry, so the DLL's own
//! implementations still answer the guest while the spies observe
//! (issue #60).
//!
//! The spies report what they saw to a log file whose path the run names
//! in `RINE_SPY_OBSERVE`, proving observation without replacement: the
//! guest's own answer comes from the real implementation, and the file
//! names the arguments the spies watched and the values the originals
//! handed back.

use std::fs::OpenOptions;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};

use rine_dlls::{
    DYNAMIC_PROVIDER_ABI_VERSION_V2, DynamicProviderArch, DynamicProviderDescriptor,
    DynamicProviderExportKind, DynamicProviderExportRole, DynamicProviderExportStatus,
    DynamicProviderExportV2,
};

// The original-function cells the host fills at resolve time with the
// winner that resolved first (issue #60). The host's write happens under
// its registry lock before any guest call can read these, and the loads
// below synchronize with it.

static SPY_GET_VERSION_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static SPY_SLEEP_ORIGINAL: AtomicUsize = AtomicUsize::new(0);

#[cfg(target_arch = "x86_64")]
type OriginalGetVersion = unsafe extern "win64" fn() -> u32;
#[cfg(target_arch = "x86_64")]
type OriginalSleep = unsafe extern "win64" fn(u32);

#[cfg(not(target_arch = "x86_64"))]
type OriginalGetVersion = unsafe extern "stdcall" fn() -> u32;
#[cfg(not(target_arch = "x86_64"))]
type OriginalSleep = unsafe extern "stdcall" fn(u32);

/// Append one observation to the run's spy log, when the run names one.
/// An unset variable leaves the spies quiet: a run that never asserts on
/// observations never needs the file.
fn observe(note: &str) {
    let Ok(path) = std::env::var("RINE_SPY_OBSERVE") else {
        return;
    };
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let _ = writeln!(file, "{note}");
}

/// The shared spy bodies, one per wrapped export: read the original the
/// host filled, hand it the guest's arguments untouched, and report what
/// crossed.
fn spy_get_version_inner() -> u32 {
    let slot = SPY_GET_VERSION_ORIGINAL.load(Ordering::SeqCst);
    if slot == 0 {
        observe("get-version original=absent answer=0");
        return 0;
    }
    // SAFETY: the host writes the resolved export's address into this
    // cell, and every supplier in the fixture's lane spells this exact
    // no-argument `u32`-returning ABI.
    let answer = unsafe { (std::mem::transmute::<usize, OriginalGetVersion>(slot))() };
    observe(&format!(
        "get-version original=present answer=0x{answer:08X}"
    ));
    answer
}

fn spy_sleep_inner(milliseconds: u32) {
    let slot = SPY_SLEEP_ORIGINAL.load(Ordering::SeqCst);
    observe(&format!(
        "sleep original={} ms={milliseconds}",
        if slot == 0 { "absent" } else { "present" }
    ));
    if slot == 0 {
        return;
    }
    // SAFETY: the host filled this cell with the built-in `Sleep`, the
    // argument-taking export this spy wraps.
    unsafe { (std::mem::transmute::<usize, OriginalSleep>(slot))(milliseconds) };
}

#[cfg(target_arch = "x86_64")]
unsafe extern "win64" fn spy_get_version() -> u32 {
    spy_get_version_inner()
}

#[cfg(target_arch = "x86_64")]
unsafe extern "win64" fn spy_sleep(milliseconds: u32) {
    spy_sleep_inner(milliseconds);
}

#[cfg(not(target_arch = "x86_64"))]
unsafe extern "stdcall" fn spy_get_version() -> u32 {
    spy_get_version_inner()
}

#[cfg(not(target_arch = "x86_64"))]
unsafe extern "stdcall" fn spy_sleep(milliseconds: u32) {
    spy_sleep_inner(milliseconds);
}

/// A pointer to a process-lifetime C string literal, shared by one
/// read-only static across the process: the literal outlives every
/// reader.
#[repr(transparent)]
#[derive(Clone, Copy)]
struct NamePtr(*const std::ffi::c_char);

// SAFETY: the pointee is a `c"..."` literal, live for the process lifetime.
unsafe impl Sync for NamePtr {}

// This library's one dll table, owned by the provider image beside its
// entrypoint: the host reads it once per provider load, nothing else here.
static DLL_NAMES: [NamePtr; 1] = [NamePtr(c"kernel32.dll".as_ptr())];

// This library's one export table, built once per load beside the two
// call-through entries it declares. The `GetVersion` spy rides the
// `recorded_export!` wrapper (issue #63): the wrapper records one `ApiCall`
// event with the `spy` tag naming the call-through lane, and the v1
// provider it tail-calls stays bare, so the guest's call records exactly
// one event. The `Sleep` spy stays bare itself: the built-in's own
// recording wrapper sits under its tail call and records that lane's one
// event with the DLL's own tag.
macro_rules! wrapped_call_through_entries {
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
                    "spy",
                    scalar,
                    $abi,
                    spy_get_version
                ) as *const (),
                role: DynamicProviderExportRole::CallThrough,
                original_slot: &SPY_GET_VERSION_ORIGINAL as *const AtomicUsize as *mut *const (),
            },
            // The argument lane: the host fills this slot with the built-in's
            // `Sleep`, the first-resolved winner for the export the v1
            // provider never supplies.
            DynamicProviderExportV2 {
                dll_name: c"kernel32.dll".as_ptr(),
                export_name: c"Sleep".as_ptr(),
                ordinal: 0,
                kind: DynamicProviderExportKind::NamedFunction,
                status: DynamicProviderExportStatus::Implemented,
                target: spy_sleep as *const (),
                role: DynamicProviderExportRole::CallThrough,
                original_slot: &SPY_SLEEP_ORIGINAL as *const AtomicUsize as *mut *const (),
            },
        ]
    };
}

static EXPORTS: std::sync::OnceLock<Vec<DynamicProviderExportV2>> = std::sync::OnceLock::new();

/// The v2 entrypoint, spelling the descriptor this library's statics carry.
#[unsafe(no_mangle)]
pub extern "C" fn rine_dynamic_provider_v2() -> *const DynamicProviderDescriptor {
    // The descriptor this image hands the host, owned by the entrypoint:
    // built once per load from the static tables above.
    static DESCRIPTOR: std::sync::OnceLock<DynamicProviderDescriptor> = std::sync::OnceLock::new();
    DESCRIPTOR.get_or_init(|| {
        let exports = EXPORTS.get_or_init(|| {
            #[cfg(target_arch = "x86_64")]
            {
                wrapped_call_through_entries!("win64")
            }
            #[cfg(not(target_arch = "x86_64"))]
            {
                wrapped_call_through_entries!("stdcall")
            }
        });
        DynamicProviderDescriptor {
            abi_version: DYNAMIC_PROVIDER_ABI_VERSION_V2,
            arch: DynamicProviderArch::current(),
            provider_name: c"fixture-spy-provider".as_ptr(),
            dll_count: DLL_NAMES.len(),
            dll_names: DLL_NAMES.as_ptr() as *const *const std::ffi::c_char,
            export_count: exports.len(),
            exports: exports.as_ptr() as *const rine_dlls::DynamicProviderExport,
        }
    })
}
