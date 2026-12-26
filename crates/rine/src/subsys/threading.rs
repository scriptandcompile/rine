//! Minimal Windows threading structures (TEB) needed by PE startup code.
//!
//! The MinGW CRT accesses the Thread Environment Block via `gs:0x30` to read
//! the self-pointer and the stack base/limit. We allocate a fake TEB, fill
//! in the required fields, and set the `gs` base with `arch_prctl`.

use std::alloc::{Layout, alloc_zeroed};
use std::ptr;

use rine_runtime_core::pe::parser::PeFormat;
use thiserror::Error;
use tracing::debug;

/// Size of the fake TEB allocation. The real TEB is >0x1000 bytes;
/// we allocate a full page so anything reading further fields gets zeroes.
const TEB_SIZE: usize = 0x1000;

#[derive(Debug, Clone, Copy)]
struct TebLayout {
    stack_base: usize,
    stack_limit: usize,
    teb_self: usize,
    teb_peb: usize,
}

const TEB_LAYOUT_X64: TebLayout = TebLayout {
    stack_base: 0x08,
    stack_limit: 0x10,
    teb_self: 0x30,
    teb_peb: 0x60,
};

// The x86 layout constants compile under the test that pins them on a
// host build, and for the 32-bit install site below that writes their
// fields (issue #103, roadmap R11d).
#[cfg(any(all(test, feature = "dev"), target_pointer_width = "32"))]
const TEB_LAYOUT_X86: TebLayout = TebLayout {
    stack_base: 0x04,
    stack_limit: 0x08,
    teb_self: 0x18,
    teb_peb: 0x30,
};

/// Size of the fake PEB allocation.
const PEB_SIZE: usize = 0x1000;

/// The fake TEB's *field map* (issue #102, roadmap R11c; the x86 branch
/// from issue #103, roadmap R11d): the four fields the install site wrote,
/// each sized to the pointer width that wrote them, their offsets carried
/// by the layout constants above. The zeroed PEB block the TEB pointer
/// lands on carries no map — the threading layer writes no field there —
/// but keeps its region row, so those bytes stay viewable.
#[cfg(feature = "dev")]
fn fake_teb_field_map(
    layout: TebLayout,
    pointer_width: u64,
) -> Vec<rine_types::dev_hooks::FieldMapDescriptor> {
    [
        ("StackBase", layout.stack_base),
        ("StackLimit", layout.stack_limit),
        ("SelfPointer", layout.teb_self),
        ("PebPointer", layout.teb_peb),
    ]
    .map(|(name, offset)| rine_types::dev_hooks::FieldMapDescriptor {
        name: name.to_owned(),
        offset: offset as u64,
        size: pointer_width,
    })
    .to_vec()
}

#[cfg(target_arch = "x86")]
#[repr(C)]
struct UserDesc {
    entry_number: u32,
    base_addr: u32,
    limit: u32,
    flags: u32,
}

#[cfg(target_arch = "x86")]
const USER_DESC_SEG_32BIT: u32 = 1 << 0;
#[cfg(target_arch = "x86")]
const USER_DESC_LIMIT_IN_PAGES: u32 = 1 << 4;
#[cfg(target_arch = "x86")]
const USER_DESC_USEABLE: u32 = 1 << 6;

#[derive(Debug, Error)]
pub enum ThreadingError {
    #[error("failed to allocate fake TEB")]
    TebAllocFailed,

    #[error("failed to allocate fake PEB")]
    PebAllocFailed,

    #[error("PE32 requires a 32-bit host runtime, but current host arch is `{host_arch}`")]
    HostArchMismatch { host_arch: &'static str },

    #[error("arch_prctl({op}) failed: {ret}")]
    ArchPrctlFailed { op: &'static str, ret: i64 },

    #[cfg(target_arch = "x86")]
    #[error("set_thread_area failed: {ret}")]
    SetThreadAreaFailed { ret: i64 },
}

/// Set up a minimal fake Thread Environment Block for the requested PE format.
///
/// PE32+ (x64) uses `gs`; PE32 (x86) uses `fs` and 32-bit pointer-sized fields.
///
/// # Safety
///
/// Must be called before transferring control to PE code that reads segment-based
/// TEB fields (`gs:` for PE32+, `fs:` for PE32).
/// The allocated TEB is intentionally leaked (lives for the process lifetime).
pub unsafe fn init_teb_for_format(format: PeFormat) -> Result<(), ThreadingError> {
    match format {
        PeFormat::Pe32Plus => unsafe { init_teb_x64() },
        PeFormat::Pe32 => unsafe { init_teb_x86() },
    }
}

unsafe fn init_teb_x64() -> Result<(), ThreadingError> {
    // Allocate a zeroed page for the TEB.
    let layout = Layout::from_size_align(TEB_SIZE, 16).unwrap();
    let teb = unsafe { alloc_zeroed(layout) };
    if teb.is_null() {
        return Err(ThreadingError::TebAllocFailed);
    }

    // Allocate a zeroed page for the PEB so any code dereferencing TEB.Peb
    // doesn't segfault on a null pointer.
    let peb_layout = Layout::from_size_align(PEB_SIZE, 16).unwrap();
    let peb = unsafe { alloc_zeroed(peb_layout) };
    if peb.is_null() {
        return Err(ThreadingError::PebAllocFailed);
    }

    // Fill in the self-pointer (gs:0x30 → TEB address).
    unsafe {
        let layout = TEB_LAYOUT_X64;
        // StackBase — use a reasonable value (current stack pointer + 1 MiB).
        // The CRT only uses this for the startup lock spin loop.
        let stack_base: u64;
        core::arch::asm!("mov {}, rsp", out(reg) stack_base);
        // Round up to page boundary and add generous headroom.
        let stack_base = (stack_base + 0x100000) & !0xFFF;
        ptr::write(teb.add(layout.stack_base) as *mut u64, stack_base);

        // StackLimit — low end of the stack.
        let stack_limit = stack_base.saturating_sub(0x200000); // 2 MiB below base
        ptr::write(teb.add(layout.stack_limit) as *mut u64, stack_limit);

        // Self-pointer.
        ptr::write(teb.add(layout.teb_self) as *mut u64, teb as u64);

        // PEB pointer.
        ptr::write(teb.add(layout.teb_peb) as *mut u64, peb as u64);
    }

    // Set the gs base register. ARCH_SET_GS = 0x1001.
    const ARCH_SET_GS: i32 = 0x1001;
    let ret = unsafe {
        libc::syscall(
            libc::SYS_arch_prctl,
            ARCH_SET_GS as libc::c_ulong,
            teb as u64,
        )
    };
    if ret != 0 {
        return Err(ThreadingError::ArchPrctlFailed {
            op: "ARCH_SET_GS",
            ret,
        });
    }

    // Issue #77 (roadmap R8f): the fake TEB/PEB query answers the scalars of
    // the blocks this install site just installed — the bases the guest's
    // segment-based reads land on.
    //
    // Issue #102 (roadmap R11c): the site also grows `Fake TEB` and
    // `Fake PEB` region rows beside the record, so the blocks' bytes join
    // the exit-time snapshot and the snapshot hex view's region dropdown
    // can name them; the four fields written here ride the TEB row as its
    // field map, and the PEB row keeps an empty map because this site
    // writes no field there.
    #[cfg(feature = "dev")]
    {
        crate::state::track_fake_blocks(teb as u64, peb as u64);
        crate::state::track_alloc(
            teb as u64,
            TEB_SIZE as u64,
            "Fake TEB",
            None,
            fake_teb_field_map(TEB_LAYOUT_X64, core::mem::size_of::<u64>() as u64),
        );
        crate::state::track_alloc(peb as u64, PEB_SIZE as u64, "Fake PEB", None, Vec::new());
    }

    debug!(
        teb = format_args!("{teb:#p}"),
        peb = format_args!("{peb:#p}"),
        "initialized fake x64 TEB/PEB"
    );

    Ok(())
}

unsafe fn init_teb_x86() -> Result<(), ThreadingError> {
    if cfg!(target_pointer_width = "64") {
        return Err(ThreadingError::HostArchMismatch {
            host_arch: std::env::consts::ARCH,
        });
    }

    // This branch will be used by the dedicated 32-bit runtime binary.
    // We still build rine primarily on x86_64, where PE32 dispatch never reaches here.
    #[cfg(target_arch = "x86")]
    {
        let layout = Layout::from_size_align(TEB_SIZE, 16).unwrap();
        let teb = unsafe { alloc_zeroed(layout) };
        if teb.is_null() {
            return Err(ThreadingError::TebAllocFailed);
        }

        let peb_layout = Layout::from_size_align(PEB_SIZE, 16).unwrap();
        let peb = unsafe { alloc_zeroed(peb_layout) };
        if peb.is_null() {
            return Err(ThreadingError::PebAllocFailed);
        }

        let layout = TEB_LAYOUT_X86;

        let stack_base: u32;
        unsafe {
            core::arch::asm!("mov {}, esp", out(reg) stack_base);
        }
        let stack_base = stack_base.saturating_add(0x100000) & !0xFFF;
        let stack_limit = stack_base.saturating_sub(0x200000);

        unsafe {
            ptr::write(teb.add(layout.stack_base) as *mut u32, stack_base);
            ptr::write(teb.add(layout.stack_limit) as *mut u32, stack_limit);
            ptr::write(teb.add(layout.teb_self) as *mut u32, teb as u32);
            ptr::write(teb.add(layout.teb_peb) as *mut u32, peb as u32);
        }

        let mut user_desc = UserDesc {
            entry_number: u32::MAX,
            base_addr: teb as u32,
            limit: 0xFFFFF,
            flags: USER_DESC_SEG_32BIT | USER_DESC_LIMIT_IN_PAGES | USER_DESC_USEABLE,
        };

        let ret = unsafe {
            libc::syscall(
                libc::SYS_set_thread_area,
                &mut user_desc as *mut UserDesc as *mut libc::c_void,
            )
        };
        if ret != 0 {
            return Err(ThreadingError::SetThreadAreaFailed { ret });
        }

        let selector = ((user_desc.entry_number << 3) | 0x3) as u16;
        unsafe {
            core::arch::asm!("mov fs, ax", in("ax") selector, options(nostack, preserves_flags));
        }

        // Issue #77 (roadmap R8f): the fake TEB/PEB query answers the scalars
        // of the blocks this install site just installed.
        //
        // Issue #103 (roadmap R11d): the x86 branch keeps the x64 site's
        // shape: `Fake TEB` and `Fake PEB` region rows beside the record,
        // the four fields written here riding the TEB row at the x86
        // pointer width the site wrote them with.
        #[cfg(feature = "dev")]
        {
            crate::state::track_fake_blocks(teb as u64, peb as u64);
            crate::state::track_alloc(
                teb as u64,
                TEB_SIZE as u64,
                "Fake TEB",
                None,
                fake_teb_field_map(TEB_LAYOUT_X86, core::mem::size_of::<u32>() as u64),
            );
            crate::state::track_alloc(peb as u64, PEB_SIZE as u64, "Fake PEB", None, Vec::new());
        }

        debug!(
            teb = format_args!("{teb:#p}"),
            peb = format_args!("{peb:#p}"),
            selector = format_args!("{selector:#x}"),
            "initialized fake x86 TEB/PEB"
        );

        return Ok(());
    }

    #[allow(unreachable_code)]
    Err(ThreadingError::HostArchMismatch {
        host_arch: std::env::consts::ARCH,
    })
}

#[cfg(all(test, feature = "dev"))]
mod tests {
    use super::*;

    #[test]
    fn the_fake_teb_field_map_pins_the_written_fields_to_the_x64_layout() {
        // Issue #102 (roadmap R11c): the descriptors name the four fields
        // the install site wrote, each sized to the x64 pointer width that
        // wrote them, and the unit test pins the offsets against the
        // layout constants — the x64 spelling of StackBase 0x08,
        // StackLimit 0x10, the self-pointer at 0x30, and the PEB pointer
        // at 0x60.
        let map = fake_teb_field_map(TEB_LAYOUT_X64, core::mem::size_of::<u64>() as u64);
        assert_eq!(
            map.iter()
                .map(|field| (field.name.as_str(), field.offset, field.size))
                .collect::<Vec<_>>(),
            vec![
                ("StackBase", 0x08u64, 8u64),
                ("StackLimit", 0x10u64, 8u64),
                ("SelfPointer", 0x30u64, 8u64),
                ("PebPointer", 0x60u64, 8u64),
            ],
            "the four written fields, each one pointer wide, in layout order"
        );
    }

    #[test]
    fn the_fake_teb_field_map_pins_the_written_fields_to_the_x86_layout() {
        // Issue #103 (roadmap R11d): the x86 branch keeps the same shape.
        // The descriptors name the four fields the site writes, each sized
        // to the x86 pointer width (a `u32`) that writes them, and the
        // test pins the offsets against the x86 layout constants — the
        // x86 spelling of StackBase 0x04, StackLimit 0x08, the self-pointer
        // at 0x18, and the PEB pointer at 0x30.
        let map = fake_teb_field_map(TEB_LAYOUT_X86, core::mem::size_of::<u32>() as u64);
        assert_eq!(
            map.iter()
                .map(|field| (field.name.as_str(), field.offset, field.size))
                .collect::<Vec<_>>(),
            vec![
                ("StackBase", 0x04u64, 4u64),
                ("StackLimit", 0x08u64, 4u64),
                ("SelfPointer", 0x18u64, 4u64),
                ("PebPointer", 0x30u64, 4u64),
            ],
            "the four written fields, each one pointer wide, in layout order"
        );
    }
}
