//! The x87 and SSE state a Windows process starts its threads with.
//!
//! Windows hands every thread its FPU at the 53-bit precision control
//! word (`0x27f`) and the default MXCSR (`0x1f80`) the MSVCRT math family
//! expects, while a Linux process boots with the FPU power-on reset
//! (`0x37f`, full precision) and inherits whatever a creating thread left
//! in MXCSR. The vendored ports read this state back through `_control87`
//! and their own `fnstcw`/`stmxcsr`, so the guest sees the Windows values
//! from the first instruction (issue #112).

#[cfg(target_arch = "x86")]
pub fn set_fpu_default() {
    let control_word: u16 = 0x027f;
    let mxcsr: u32 = 0x1f80;
    unsafe {
        core::arch::asm!("fldcw [{}]", in(reg) &control_word, options(nostack));
        core::arch::asm!("ldmxcsr [{}]", in(reg) &mxcsr, options(nostack));
    }
}

#[cfg(target_arch = "x86_64")]
pub fn set_fpu_default() {
    let control_word: u16 = 0x027f;
    let mxcsr: u32 = 0x1f80;
    unsafe {
        core::arch::asm!("fldcw [{}]", in(reg) &control_word, options(nostack));
        core::arch::asm!("ldmxcsr [{}]", in(reg) &mxcsr, options(nostack));
    }
}

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
pub fn set_fpu_default() {}
