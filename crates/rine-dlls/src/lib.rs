//! DLL plugin trait and registry for rine.
//!
//! Each reimplemented Windows DLL lives in its own crate (e.g. `rine-kernel32`,
//! `rine-msvcrt`) and implements the [`DllPlugin`] trait. The [`DllRegistry`]
//! collects plugins and provides import resolution at load time.

pub mod dynamic_provider;
mod registry;

pub use dynamic_provider::{
    DYNAMIC_PROVIDER_ABI_VERSION, DYNAMIC_PROVIDER_ABI_VERSION_V2, DYNAMIC_PROVIDER_ENTRYPOINT,
    DYNAMIC_PROVIDER_ENTRYPOINT_V2, DynamicProviderArch, DynamicProviderDescriptor,
    DynamicProviderExport, DynamicProviderExportKind, DynamicProviderExportRole,
    DynamicProviderExportStatus, DynamicProviderExportV2, DynamicProviderLoadError,
    LoadedDynamicProviderLibrary, OwnedDynamicProviderDescriptor, ResolvedDynamicExport,
    ResolvedDynamicProvider,
};
pub use registry::{
    DllRegistry, DllRegistryMetrics, LookupResult, UnimplementedExportFault, WinApiFunc,
    install_unimplemented_export_fault, publish_stub_disposition_and_fault, set_stub_disposition,
    stub_disposition,
};
pub use rine_dll_attrs::{data_export, dll, implemented, ordinal, partial, stubbed};
// The dev-hook vocabulary travels with `recorded_export!`, so the wrapper
// the codegen registers never depends on the naming the plugin crate chose
// for its `rine-types` imports.
#[doc(hidden)]
pub use rine_types::dev_hooks;
#[doc(hidden)]
pub use rine_types::dev_notify;

/// A function pointer stored in the registry, castable to the appropriate
/// signature. Uses `extern "win64"` because PE code calls through the IAT
/// using the Windows x64 calling convention.
///
/// Re-exported from registry for convenience.
///
/// A single exported symbol from a DLL plugin.
pub enum Export {
    /// A function export (IAT slot = address of function).
    Func(&'static str, WinApiFunc),
    /// An ordinal function export.
    Ordinal(u16, WinApiFunc),
    /// A data export (IAT slot = raw address of variable, not a function).
    Data(&'static str, *const ()),
}

// SAFETY: data pointers in Export::Data are heap-allocated and live for the
// process lifetime. They are not mutated after creation through this path.
unsafe impl Send for Export {}
unsafe impl Sync for Export {}

/// A stub function declaration with its name.
pub struct StubExport {
    pub name: &'static str,
    pub func: WinApiFunc,
}

/// A partially implemented function declaration with its name.
pub struct PartialExport {
    pub name: &'static str,
    pub func: WinApiFunc,
}

/// Trait implemented by each DLL crate to declare its exports.
///
/// Depending on registry mode, [`exports()`](DllPlugin::exports) may be
/// called eagerly at startup or lazily on first lookup for a DLL.
pub trait DllPlugin {
    /// Stable Rust-side identifier for diagnostics and dynamic provider metadata.
    fn provider_name(&self) -> &'static str {
        std::any::type_name::<Self>()
    }

    /// The canonical DLL name(s) this plugin provides, including the `.dll`
    /// suffix. e.g. `&["kernel32.dll"]` or `&["msvcrt.dll", "api-ms-win-crt-runtime-l1-1-0.dll"]`.
    fn dll_names(&self) -> &[&str];

    /// Return all exports this plugin provides.
    fn exports(&self) -> Vec<Export>;

    /// Return all stub functions. Stubs return default values (usually 0) to let
    /// programs continue. Optional; default is empty.
    fn stubs(&self) -> Vec<StubExport> {
        vec![]
    }

    /// Return all partially implemented functions. Partials have some missing features
    /// but can still be used for basic scenarios. Optional; default is empty.
    fn partials(&self) -> Vec<PartialExport> {
        vec![]
    }
}

/// Define a win32 DLL stub function with centralized ABI selection.
///
/// On 32-bit targets we use the native C ABI to keep win32 plugin crates
/// buildable for i686 Linux. On non-32-bit targets we use `win64` so host
/// builds remain compatible with existing function pointer types.
#[macro_export]
macro_rules! win32_stub {
    ($name:ident, $target:literal) => {
        #[cfg(target_pointer_width = "32")]
        #[allow(non_snake_case)]
        #[allow(clippy::missing_safety_doc)]
        pub unsafe extern "C" fn $name() -> u32 {
            tracing::warn!(api = stringify!($name), dll = $target, "win32 stub called");
            0
        }

        #[cfg(not(target_pointer_width = "32"))]
        #[allow(non_snake_case)]
        #[allow(clippy::missing_safety_doc)]
        pub unsafe extern "win64" fn $name() -> u32 {
            tracing::warn!(api = stringify!($name), dll = $target, "win32 stub called");
            0
        }
    };
}

/// Define a win32 DLL partial function with centralized ABI selection.
///
/// A partial function is one where some features are not implemented but the function
/// can still be used for basic scenarios. On 32-bit targets we use the native C ABI
/// to keep win32 plugin crates buildable for i686 Linux. On non-32-bit targets we use
/// `win64` so host builds remain compatible with existing function pointer types.
#[macro_export]
macro_rules! win32_partial {
    ($name:ident, $target:literal) => {
        #[cfg(target_pointer_width = "32")]
        #[allow(non_snake_case)]
        #[allow(clippy::missing_safety_doc)]
        pub unsafe extern "C" fn $name() -> u32 {
            tracing::warn!(
                api = stringify!($name),
                dll = $target,
                "win32 partial function called"
            );
            0
        }

        #[cfg(not(target_pointer_width = "32"))]
        #[allow(non_snake_case)]
        #[allow(clippy::missing_safety_doc)]
        pub unsafe extern "win64" fn $name() -> u32 {
            tracing::warn!(
                api = stringify!($name),
                dll = $target,
                "win32 partial function called"
            );
            0
        }
    };
}

/// Type-erase a function pointer to [`WinApiFunc`] for plugin registration.
///
/// The PE code calls through the IAT with the correct Windows x64 calling
/// convention, so the true signature is recovered at call-site.
#[macro_export]
macro_rules! as_win_api {
    ($f:expr) => {
        // SAFETY: all function pointers are pointer-sized. The PE caller
        // will invoke through the IAT with the matching argument layout.
        unsafe { core::mem::transmute::<*const (), $crate::WinApiFunc>($f as *const ()) }
    };
}

/// Widen a by-value struct parameter's bytes into the event's scalar slot
/// (issue #44): the guest hands the struct to the typed wrapper, and the
/// event records the slot the struct fills without restating the struct's
/// fields. The slot is little-endian, so a struct larger than eight bytes
/// contributes its low eight to the event.
pub fn struct_slot<T: Copy>(value: &T) -> u64 {
    let bytes = core::mem::size_of::<T>().min(8);
    let mut buf = [0_u8; 8];
    // SAFETY: this reads the struct's own bytes. Every arch rine runs on
    // reads unaligned, and the read stays inside `value`.
    let source = unsafe { core::slice::from_raw_parts(value as *const T as *const u8, bytes) };
    buf[..bytes].copy_from_slice(source);
    u64::from_le_bytes(buf)
}

/// Guest-frame alignment preamble for the 32-bit end's export wrappers.
///
/// Windows x86-32 guests keep ESP only 4-byte aligned at a call site (the
/// MSVC way: pushes and cleanups move ESP in multiples of 4), while the host
/// wrapper body compiles under the SysV i386 promise that the call landed
/// ESP at a 16-byte boundary. Host code reached under the wrapper (the
/// session state map, SSE spills inside `hashbrown`) faults on its aligned
/// spill when that promise breaks: the Windows 95 notepad run died exactly
/// that way inside `LocalAlloc`.
///
/// The preamble the macro emits carves a new frame rounded to the SysV
/// boundary, copies the guest's pushed argument cells into it, stores the
/// guest's original ESP in a scratch slot at the frame's top, and `call`s
/// the body — the body reads its arguments from the copy at the offsets
/// its own entry ESP promises. Where the body's return lands ESP, the
/// tail thunk reads the scratch slot: the `stdcall` body's `ret n` leaves
/// ESP at the copy's top, so the slot sits at `[esp + frame - 4 - n]`; a
/// `C` body's plain `ret` leaves ESP at the frame's base, one cell below
/// that, so the slot sits at `[esp + frame - 4]`. The thunk restores ESP
/// to the guest's entry value and returns through the guest's own return
/// address — `ret n` for `stdcall`, completing the callee cleanup, plain
/// `ret` for `C`, where the call site adds its arguments back. The
/// guest's ESP accounting never drifts across the boundary. x86-32 calls
/// clobber EAX/ECX/EDX and leave the flags undefined, so the scratch
/// registers and the flags here are free; EAX survives for the return
/// value.
///
/// The `call` reaches the body with a PC-relative relocation and no label
/// address is ever materialized: an absolute address relocation, which a
/// `lea` of a label would emit, cannot be placed in a plugin's shared
/// object.
#[macro_export]
macro_rules! guest_frame_align {
    // A wrapper that spells real parameters types wider than one cell (a
    // typed `f64` spans two) hands its argument block's byte size through
    // `arg_bytes`; one pointer-sized slot per parameter counts as four.
    ( wrapper = $wrapper:ident, abi = "stdcall", args = [ $($arg:ident),* ] ) => {
        $crate::guest_frame_align!(
            wrapper = $wrapper,
            abi = "stdcall",
            arg_bytes = ( 4usize * $crate::guest_frame_align! { @count [$($arg),*] } ),
            args = [ $($arg),* ]
        )
    };
    ( wrapper = $wrapper:ident, abi = "C", args = [ $($arg:ident),* ] ) => {
        $crate::guest_frame_align!(
            wrapper = $wrapper,
            abi = "C",
            arg_bytes = ( 4usize * $crate::guest_frame_align! { @count [$($arg),*] } ),
            args = [ $($arg),* ]
        )
    };
    ( wrapper = $wrapper:ident, abi = "system", args = [ $($arg:ident),* ] ) => {
        $crate::guest_frame_align!(
            wrapper = $wrapper,
            abi = "C",
            args = [ $($arg),* ]
        )
    };
    // The `stdcall` convention: the callee cleans the argument cells, and
    // the body's `ret n` pops the preamble's copy of them.
    ( wrapper = $wrapper:ident, abi = "stdcall", arg_bytes = ( $($bytes:tt)* ), args = [ $($arg:ident),* ] ) => {{
        #[unsafe(naked)]
        unsafe extern "C" fn guest_frame_preamble() {
            core::arch::naked_asm!(
                "mov ecx, esp",
                "and esp, -16",
                "sub esp, {frame}",
                "mov [esp + {frame_m4}], ecx",
                "mov edx, {bytes}",
                "1:",
                "sub edx, 4",
                "js 3f",
                "mov eax, [ecx + edx + 4]",
                "mov [esp + edx], eax",
                "jmp 1b",
                "3:",
                "call {wrapper}",
                "mov edx, {tail_off}",
                "mov ecx, [esp + edx]",
                "mov esp, ecx",
                "ret {bytes}",
                bytes = const { $($bytes)* },
                // The frame stays a multiple of 16 so the body's call lands
                // on the SysV boundary (ESP at entry: 12 mod 16).
                frame = const { 16 * ((($($bytes)*) + 19) / 16) },
                frame_m4 = const { 16 * ((($($bytes)*) + 19) / 16) - 4 },
                tail_off = const { 16 * ((($($bytes)*) + 19) / 16) - 4 - (($($bytes)*)) },
                wrapper = sym $wrapper,
            )
        }
        guest_frame_preamble
    }};
    // The `C` convention: the caller cleans its arguments, so the tail thunk
    // lands ESP back where the call left it and lets the call site's own
    // `add esp, n` do the accounting.
    ( wrapper = $wrapper:ident, abi = "C", arg_bytes = ( $($bytes:tt)* ), args = [ $($arg:ident),* ] ) => {{
        #[unsafe(naked)]
        unsafe extern "C" fn guest_frame_preamble() {
            core::arch::naked_asm!(
                "mov ecx, esp",
                "and esp, -16",
                "sub esp, {frame}",
                "mov [esp + {frame_m4}], ecx",
                "mov edx, {bytes}",
                "1:",
                "sub edx, 4",
                "js 3f",
                "mov eax, [ecx + edx + 4]",
                "mov [esp + edx], eax",
                "jmp 1b",
                "3:",
                "call {wrapper}",
                "mov edx, {frame_m4}",
                "mov ecx, [esp + edx]",
                "mov esp, ecx",
                "ret",
                bytes = const { $($bytes)* },
                // The frame stays a multiple of 16 so the body's call lands
                // on the SysV boundary (ESP at entry: 12 mod 16).
                frame = const { 16 * ((($($bytes)*) + 19) / 16) },
                frame_m4 = const { 16 * ((($($bytes)*) + 19) / 16) - 4 },
                wrapper = sym $wrapper,
            )
        }
        guest_frame_preamble
    }};
    ( wrapper = $wrapper:ident, abi = $other:literal, args = [ $($arg:ident),* ] ) => {
        compile_error!(
            "guest_frame_align: only the C/system/stdcall conventions carry guest-frame alignment"
        )
    };
    (@count []) => { 0usize };
    (@count [$first:ident $(, $rest:ident)*]) => {
        1usize + $crate::guest_frame_align! { @count [$($rest),*] }
    };
}

/// Register a recording wrapper in place of a bare export: the implemented
/// lane registers one under the `implemented` tag (issue #34), and the
/// generated `partials()` and `stubs()` lists register one under their
/// maturity tags (issue #35). The wrapper declares one scalar slot per
/// parameter and calls the real export with `as _` casts so the compiler
/// selects the signature the plugin spelled; on 64-bit targets each slot is
/// a `u64`, and on 32-bit targets each slot is pointer-sized, matching the
/// guest's stack words. A 32-bit guest signature with a 64-bit scalar
/// parameter would push 8 bytes beside a pointer-sized slot and misalign
/// the rest: none exists today, and adding one means widening the wrapper's
/// slot list first. A signature built on a named seam (issue #39) hands
/// the conversion expressions instead: the `seam(...)` list builds each
/// vocabulary seam from its slot through `from_raw` (or the `pub` field),
/// and the return marker widens the seam's `as_raw` answer before the
/// slot type carries it. Telemetry travels through `dev_notify!` after
/// the real call, so a run with no dev hook installed records with a
/// single branch-not-taken.
#[macro_export]
macro_rules! recorded_export {
    ($dll:literal, $export:literal, $maturity:literal, void, $abi:tt, $symbol:path $(, $arg:ident)*) => {{
        /// # Safety
        /// The guest calls through the wrapper with the plugin's own calling
        /// convention, so each scalar slot matches one real parameter.
        #[cfg(target_pointer_width = "32")]
        unsafe extern $abi fn recorded_export_wrapper($($arg: *mut ::core::ffi::c_void),*) {
            unsafe { $symbol($($arg as _),*) };
            $crate::dev_notify!(on_api_call($crate::dev_hooks::ApiCallTelemetry {
                dll: $dll,
                name: $export,
                maturity: $maturity,
                args: &[$($arg as u64),*],
                retval: None,
            }));
        }

        /// # Safety
        /// The guest calls through the wrapper with the plugin's own calling
        /// convention, so each scalar slot matches one real parameter.
        #[cfg(not(target_pointer_width = "32"))]
        unsafe extern $abi fn recorded_export_wrapper($($arg: u64),*) {
            unsafe { $symbol($($arg as _),*) };
            $crate::dev_notify!(on_api_call($crate::dev_hooks::ApiCallTelemetry {
                dll: $dll,
                name: $export,
                maturity: $maturity,
                args: &[$($arg as u64),*],
                retval: None,
            }));
        }

        // On the 32-bit end the guest keeps its promise of a 4-byte-aligned
        // ESP at this call site (Windows x86-32 does), so a preamble walks the
        // frame onto the SysV boundary the wrapper body compiles under. See
        // [`guest_frame_align!`]. The 64-bit end's register arguments never
        // carry this shape on the stack.
        #[cfg(target_pointer_width = "32")]
        fn recorded_export_win_api() -> $crate::WinApiFunc {
            $crate::as_win_api!($crate::guest_frame_align!(
                wrapper = recorded_export_wrapper,
                abi = $abi,
                args = [ $($arg),* ]
            ))
        }
        #[cfg(not(target_pointer_width = "32"))]
        fn recorded_export_win_api() -> $crate::WinApiFunc {
            $crate::as_win_api!(recorded_export_wrapper)
        }
        recorded_export_win_api()
    }};
    ($dll:literal, $export:literal, $maturity:literal, scalar, $abi:tt, $symbol:path $(, $arg:ident)*) => {{
        /// # Safety
        /// The guest calls through the wrapper with the plugin's own calling
        /// convention, so each scalar slot matches one real parameter.
        #[cfg(target_pointer_width = "32")]
        unsafe extern $abi fn recorded_export_wrapper($($arg: *mut ::core::ffi::c_void),*) -> u64 {
            let retval = unsafe { $symbol($($arg as _),*) };
            let widened = retval as u64;
            $crate::dev_notify!(on_api_call($crate::dev_hooks::ApiCallTelemetry {
                dll: $dll,
                name: $export,
                maturity: $maturity,
                args: &[$($arg as u64),*],
                retval: Some(widened),
            }));
            widened
        }

        /// # Safety
        /// The guest calls through the wrapper with the plugin's own calling
        /// convention, so each scalar slot matches one real parameter.
        #[cfg(not(target_pointer_width = "32"))]
        unsafe extern $abi fn recorded_export_wrapper($($arg: u64),*) -> u64 {
            let retval = unsafe { $symbol($($arg as _),*) };
            let widened = retval as u64;
            $crate::dev_notify!(on_api_call($crate::dev_hooks::ApiCallTelemetry {
                dll: $dll,
                name: $export,
                maturity: $maturity,
                args: &[$($arg as u64),*],
                retval: Some(widened),
            }));
            widened
        }

        // On the 32-bit end the guest keeps its promise of a 4-byte-aligned
        // ESP at this call site (Windows x86-32 does), so a preamble walks the
        // frame onto the SysV boundary the wrapper body compiles under. See
        // [`guest_frame_align!`]. The 64-bit end's register arguments never
        // carry this shape on the stack.
        #[cfg(target_pointer_width = "32")]
        fn recorded_export_win_api() -> $crate::WinApiFunc {
            $crate::as_win_api!($crate::guest_frame_align!(
                wrapper = recorded_export_wrapper,
                abi = $abi,
                args = [ $($arg),* ]
            ))
        }
        #[cfg(not(target_pointer_width = "32"))]
        fn recorded_export_win_api() -> $crate::WinApiFunc {
            $crate::as_win_api!(recorded_export_wrapper)
        }
        recorded_export_win_api()
    }};
    // The seam arms (issue #39): each conversion in `seam(...)` builds a
    // real parameter, a vocabulary seam through its `from_raw` seam (or
    // the `pub` field) and a plain slot through an `as _` cast. The
    // return marker names how the wrapper widens its answer. A marker is
    // a literal token, not an expression: only the wrapper body sees
    // `retval`, so generated code never names the wrapper's bindings. The
    // wrapper still declares one scalar slot per parameter, so the
    // guest's calling convention is untouched.
    ($dll:literal, $export:literal, $maturity:literal, seam($($param:expr),*), widened_ret(), $abi:tt, $symbol:path $(, $arg:ident)*) => {{
        /// # Safety
        /// The guest calls through the wrapper with the plugin's own calling
        /// convention, so each scalar slot matches one real parameter.
        #[cfg(target_pointer_width = "32")]
        unsafe extern $abi fn recorded_export_wrapper($($arg: *mut ::core::ffi::c_void),*) -> u64 {
            let retval = unsafe { $symbol($($param),*) };
            let widened = retval as u64;
            $crate::dev_notify!(on_api_call($crate::dev_hooks::ApiCallTelemetry {
                dll: $dll,
                name: $export,
                maturity: $maturity,
                args: &[$($arg as u64),*],
                retval: Some(widened),
            }));
            widened
        }

        /// # Safety
        /// The guest calls through the wrapper with the plugin's own calling
        /// convention, so each scalar slot matches one real parameter.
        #[cfg(not(target_pointer_width = "32"))]
        unsafe extern $abi fn recorded_export_wrapper($($arg: u64),*) -> u64 {
            let retval = unsafe { $symbol($($param),*) };
            let widened = retval as u64;
            $crate::dev_notify!(on_api_call($crate::dev_hooks::ApiCallTelemetry {
                dll: $dll,
                name: $export,
                maturity: $maturity,
                args: &[$($arg as u64),*],
                retval: Some(widened),
            }));
            widened
        }

        // On the 32-bit end the guest keeps its promise of a 4-byte-aligned
        // ESP at this call site (Windows x86-32 does), so a preamble walks the
        // frame onto the SysV boundary the wrapper body compiles under. See
        // [`guest_frame_align!`]. The 64-bit end's register arguments never
        // carry this shape on the stack.
        #[cfg(target_pointer_width = "32")]
        fn recorded_export_win_api() -> $crate::WinApiFunc {
            $crate::as_win_api!($crate::guest_frame_align!(
                wrapper = recorded_export_wrapper,
                abi = $abi,
                args = [ $($arg),* ]
            ))
        }
        #[cfg(not(target_pointer_width = "32"))]
        fn recorded_export_win_api() -> $crate::WinApiFunc {
            $crate::as_win_api!(recorded_export_wrapper)
        }
        recorded_export_win_api()
    }};
    ($dll:literal, $export:literal, $maturity:literal, seam($($param:expr),*), as_raw_ret(), $abi:tt, $symbol:path $(, $arg:ident)*) => {{
        /// # Safety
        /// The guest calls through the wrapper with the plugin's own calling
        /// convention, so each scalar slot matches one real parameter.
        #[cfg(target_pointer_width = "32")]
        unsafe extern $abi fn recorded_export_wrapper($($arg: *mut ::core::ffi::c_void),*) -> u64 {
            let retval = unsafe { $symbol($($param),*) };
            let widened = retval.as_raw() as u64;
            $crate::dev_notify!(on_api_call($crate::dev_hooks::ApiCallTelemetry {
                dll: $dll,
                name: $export,
                maturity: $maturity,
                args: &[$($arg as u64),*],
                retval: Some(widened),
            }));
            widened
        }

        /// # Safety
        /// The guest calls through the wrapper with the plugin's own calling
        /// convention, so each scalar slot matches one real parameter.
        #[cfg(not(target_pointer_width = "32"))]
        unsafe extern $abi fn recorded_export_wrapper($($arg: u64),*) -> u64 {
            let retval = unsafe { $symbol($($param),*) };
            let widened = retval.as_raw() as u64;
            $crate::dev_notify!(on_api_call($crate::dev_hooks::ApiCallTelemetry {
                dll: $dll,
                name: $export,
                maturity: $maturity,
                args: &[$($arg as u64),*],
                retval: Some(widened),
            }));
            widened
        }

        // On the 32-bit end the guest keeps its promise of a 4-byte-aligned
        // ESP at this call site (Windows x86-32 does), so a preamble walks the
        // frame onto the SysV boundary the wrapper body compiles under. See
        // [`guest_frame_align!`]. The 64-bit end's register arguments never
        // carry this shape on the stack.
        #[cfg(target_pointer_width = "32")]
        fn recorded_export_win_api() -> $crate::WinApiFunc {
            $crate::as_win_api!($crate::guest_frame_align!(
                wrapper = recorded_export_wrapper,
                abi = $abi,
                args = [ $($arg),* ]
            ))
        }
        #[cfg(not(target_pointer_width = "32"))]
        fn recorded_export_win_api() -> $crate::WinApiFunc {
            $crate::as_win_api!(recorded_export_wrapper)
        }
        recorded_export_win_api()
    }};
    ($dll:literal, $export:literal, $maturity:literal, seam_void($($param:expr),*), $abi:tt, $symbol:path $(, $arg:ident)*) => {{
        /// # Safety
        /// The guest calls through the wrapper with the plugin's own calling
        /// convention, so each scalar slot matches one real parameter.
        #[cfg(target_pointer_width = "32")]
        unsafe extern $abi fn recorded_export_wrapper($($arg: *mut ::core::ffi::c_void),*) {
            unsafe { $symbol($($param),*) };
            $crate::dev_notify!(on_api_call($crate::dev_hooks::ApiCallTelemetry {
                dll: $dll,
                name: $export,
                maturity: $maturity,
                args: &[$($arg as u64),*],
                retval: None,
            }));
        }

        /// # Safety
        /// The guest calls through the wrapper with the plugin's own calling
        /// convention, so each scalar slot matches one real parameter.
        #[cfg(not(target_pointer_width = "32"))]
        unsafe extern $abi fn recorded_export_wrapper($($arg: u64),*) {
            unsafe { $symbol($($param),*) };
            $crate::dev_notify!(on_api_call($crate::dev_hooks::ApiCallTelemetry {
                dll: $dll,
                name: $export,
                maturity: $maturity,
                args: &[$($arg as u64),*],
                retval: None,
            }));
        }

        // On the 32-bit end the guest keeps its promise of a 4-byte-aligned
        // ESP at this call site (Windows x86-32 does), so a preamble walks the
        // frame onto the SysV boundary the wrapper body compiles under. See
        // [`guest_frame_align!`]. The 64-bit end's register arguments never
        // carry this shape on the stack.
        #[cfg(target_pointer_width = "32")]
        fn recorded_export_win_api() -> $crate::WinApiFunc {
            $crate::as_win_api!($crate::guest_frame_align!(
                wrapper = recorded_export_wrapper,
                abi = $abi,
                args = [ $($arg),* ]
            ))
        }
        #[cfg(not(target_pointer_width = "32"))]
        fn recorded_export_win_api() -> $crate::WinApiFunc {
            $crate::as_win_api!(recorded_export_wrapper)
        }
        recorded_export_win_api()
    }};
    // The typed arm (issue #44): the wrapper spells the real parameter and
    // return types the plugin wrote, because a float register or a
    // by-value struct arrives nowhere near an integer slot. The bindings
    // forward unchanged to the tail call, and the event widens each slot
    // through the bits expression the generated text carries.
    ($dll:literal, $export:literal, $maturity:literal,
     typed($(($name:ident : $t:ty) bits($bits:expr)),* -> ($ret:ty) bits($ret_bits:expr)),
     $abi:tt, $symbol:path, $retval:ident) => {{
        /// # Safety
        /// The guest calls through the wrapper with the signature the
        /// plugin spelled: the typed wrapper declares the real types, so
        /// the guest's float registers and by-value structs arrive whole.
        unsafe extern $abi fn recorded_export_wrapper($($name : $t),*) -> $ret {
            let $retval = unsafe { $symbol($($name),*) };
            $crate::dev_notify!(on_api_call($crate::dev_hooks::ApiCallTelemetry {
                dll: $dll,
                name: $export,
                maturity: $maturity,
                args: &[$($bits),*],
                retval: Some($ret_bits),
            }));
            $retval
        }

        // On the 32-bit end the guest keeps its promise of a 4-byte-aligned
        // ESP at this call site (Windows x86-32 does), so a preamble walks the
        // frame onto the SysV boundary the wrapper body compiles under. See
        // [`guest_frame_align!`]. The typed wrapper's parameters spell the
        // real types, so its argument block sizes each one: a `double` spans
        // two cells, and the copy must span them or the body reads its wide
        // parameter through uninitialized frame.
        #[cfg(target_pointer_width = "32")]
        fn recorded_export_win_api() -> $crate::WinApiFunc {
            $crate::as_win_api!($crate::guest_frame_align!(
                wrapper = recorded_export_wrapper,
                abi = $abi,
                arg_bytes = ( 0usize $(+ core::mem::size_of::<$t>())* ),
                args = [ $($name),* ]
            ))
        }
        #[cfg(not(target_pointer_width = "32"))]
        fn recorded_export_win_api() -> $crate::WinApiFunc {
            $crate::as_win_api!(recorded_export_wrapper)
        }
        recorded_export_win_api()
    }};
    // The diverging arm (issue #43): the event lands before the call
    // through, because the export never answers and the record would never
    // reach the socket after it. The wrapper's tail is that call: its `!`
    // coerces to the slot return, so the wrapper reports no answer.
    ($dll:literal, $export:literal, $maturity:literal, diverging($($param:expr),*), $abi:tt, $symbol:path $(, $arg:ident)*) => {{
        /// # Safety
        /// The guest calls through the wrapper with the plugin's own calling
        /// convention, so each scalar slot matches one real parameter. The
        /// export diverges, so the wrapper's own answer never runs.
        #[cfg(target_pointer_width = "32")]
        unsafe extern $abi fn recorded_export_wrapper($($arg: *mut ::core::ffi::c_void),*) -> u64 {
            $crate::dev_notify!(on_api_call($crate::dev_hooks::ApiCallTelemetry {
                dll: $dll,
                name: $export,
                maturity: $maturity,
                args: &[$($arg as u64),*],
                retval: None,
            }));
            unsafe { $symbol($($param),*) }
        }

        /// # Safety
        /// The guest calls through the wrapper with the plugin's own calling
        /// convention, so each scalar slot matches one real parameter. The
        /// export diverges, so the wrapper's own answer never runs.
        #[cfg(not(target_pointer_width = "32"))]
        unsafe extern $abi fn recorded_export_wrapper($($arg: u64),*) -> u64 {
            $crate::dev_notify!(on_api_call($crate::dev_hooks::ApiCallTelemetry {
                dll: $dll,
                name: $export,
                maturity: $maturity,
                args: &[$($arg as u64),*],
                retval: None,
            }));
            unsafe { $symbol($($param),*) }
        }

        // On the 32-bit end the guest keeps its promise of a 4-byte-aligned
        // ESP at this call site (Windows x86-32 does), so a preamble walks the
        // frame onto the SysV boundary the wrapper body compiles under. See
        // [`guest_frame_align!`]. The export diverges, so nothing comes back
        // through the tail thunk, but the body still compiles under the
        // boundary this preamble establishes.
        #[cfg(target_pointer_width = "32")]
        fn recorded_export_win_api() -> $crate::WinApiFunc {
            $crate::as_win_api!($crate::guest_frame_align!(
                wrapper = recorded_export_wrapper,
                abi = $abi,
                args = [ $($arg),* ]
            ))
        }
        #[cfg(not(target_pointer_width = "32"))]
        fn recorded_export_win_api() -> $crate::WinApiFunc {
            $crate::as_win_api!(recorded_export_wrapper)
        }
        recorded_export_win_api()
    }};
}

/// Export the standard dynamic provider entrypoint for a DLL plugin crate.
#[macro_export]
macro_rules! export_dynamic_provider {
    ($factory:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn rine_dynamic_provider_v1() -> *const $crate::DynamicProviderDescriptor {
            static DESCRIPTOR: ::std::sync::OnceLock<$crate::OwnedDynamicProviderDescriptor> =
                ::std::sync::OnceLock::new();

            DESCRIPTOR
                .get_or_init(|| {
                    let plugin = ($factory)();
                    $crate::OwnedDynamicProviderDescriptor::from_plugin(&plugin)
                })
                .as_ptr()
        }
    };
}

/// The typed-slot lane compiles and forwards on both arches (issue #44).
/// These pins instantiate the `typed(...)` arm against fake exports: the
/// table entry is a slot-shaped pointer, and the guest would call the
/// wrapper through the signature the plugin spelled. The win64 pins sit on
/// x86_64 only, the way 32-bit plugin sources spell `extern "C"`.
#[cfg(test)]
mod typed_lane_tests {
    use super::*;

    // The wrapper fns spell `win64`, an ABI only x86_64 targets accept,
    // mirroring how the plugin sources pick `C` on 32-bit arches.
    #[cfg(target_arch = "x86_64")]
    unsafe extern "win64" fn fake_sqrt(x: f64) -> f64 {
        x + 1.0
    }

    #[cfg(target_arch = "x86_64")]
    unsafe extern "win64" fn fake_child(parent: u64, pt: FakePoint) -> u64 {
        parent + (pt.x as u64) + (pt.y as u64)
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FakePoint {
        x: i32,
        y: i32,
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn a_float_wrapper_forwards_the_register() {
        let wrapper = recorded_export!(
            "test.dll",
            "sqrt",
            "implemented",
            typed((arg0: f64) bits(arg0.to_bits()) -> (f64) bits(retval.to_bits())),
            "win64",
            fake_sqrt,
            retval
        );
        let called: unsafe extern "win64" fn(f64) -> f64 = unsafe {
            core::mem::transmute::<*const (), unsafe extern "win64" fn(f64) -> f64>(
                wrapper as *const (),
            )
        };
        assert_eq!(unsafe { called(1.0) }.to_bits(), 2.0_f64.to_bits());
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn a_struct_wrapper_forwards_the_value() {
        let wrapper = recorded_export!(
            "test.dll",
            "ChildWindowFromPoint",
            "partial",
            typed(
                (arg0: u64) bits(arg0 as u64),
                (arg1: FakePoint) bits(crate::struct_slot(&arg1))
                    -> (u64) bits(retval as u64)
            ),
            "win64",
            fake_child,
            retval
        );
        let called: unsafe extern "win64" fn(u64, FakePoint) -> u64 = unsafe {
            core::mem::transmute::<*const (), unsafe extern "win64" fn(u64, FakePoint) -> u64>(
                wrapper as *const (),
            )
        };
        assert_eq!(unsafe { called(3, FakePoint { x: 1, y: 2 }) }, unsafe {
            fake_child(3, FakePoint { x: 1, y: 2 })
        });
    }

    #[test]
    fn struct_slots_widen_the_low_bytes() {
        assert_eq!(struct_slot(&FakePoint { x: 1, y: 2 }), 0x0002_0000_0001);
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct Low {
            v: u16,
        }
        assert_eq!(struct_slot(&Low { v: 7 }), 7);
    }
}
