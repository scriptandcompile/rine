//! kernel32 system-information exports: `GetSystemInfo`, the `SYSTEM_INFO`
//! block the guest reads before its first instruction lands.

use rine_common_kernel32::system as common;

/// The guest's `SYSTEM_INFO` block for this bitness.
#[repr(C)]
pub struct SystemInfo {
    pub processor_architecture: u16,
    pub reserved: u16,
    pub page_size: u32,
    pub minimum_application_address: usize,
    pub maximum_application_address: usize,
    pub active_processor_mask: usize,
    pub number_of_processors: u32,
    pub processor_type: u32,
    pub allocation_granularity: u32,
    pub processor_level: u16,
    pub processor_revision: u16,
}

/// Fill the guest's `SYSTEM_INFO` block for this bitness.
///
/// The highest address the x64 guest can address, which the block reports as
/// `lpMaximumApplicationAddress`.
const MAXIMUM_APPLICATION_ADDRESS: usize = 0x00007FFF_FFFF_FFFF;

/// `PROCESSOR_ARCHITECTURE_AMD64`, the value an x64 guest's block names.
const PROCESSOR_ARCHITECTURE: u16 = 9;

/// Get information about the system's architecture and memory.
///
/// # Arguments
/// * `system_info`: Receives the guest's `SYSTEM_INFO` block.
///
/// # Safety
/// `system_info` must name a writable `SYSTEM_INFO` block of this bitness.
///
/// # Notes
/// See [`common::system_info`]: the answers come from the run's host, and
/// the processor level and revision name the model family, not a CPUID read.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSystemInfo(system_info: *mut SystemInfo) {
    let values = common::system_info(PROCESSOR_ARCHITECTURE, MAXIMUM_APPLICATION_ADDRESS);
    if system_info.is_null() {
        return;
    }
    unsafe {
        *system_info = SystemInfo {
            processor_architecture: PROCESSOR_ARCHITECTURE,
            reserved: 0,
            page_size: values.page_size,
            minimum_application_address: values.minimum_application_address,
            maximum_application_address: values.maximum_application_address,
            active_processor_mask: values.active_processor_mask,
            number_of_processors: values.number_of_processors,
            processor_type: values.processor_type,
            allocation_granularity: values.allocation_granularity,
            processor_level: values.processor_level,
            processor_revision: values.processor_revision,
        };
    }
}
