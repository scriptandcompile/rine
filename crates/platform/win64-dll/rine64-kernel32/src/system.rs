//! kernel32 system-information exports: `GetSystemInfo`, the
//! `SYSTEM_INFO` block the guest reads before its first instruction
//! lands, and `GetSystemPowerStatus` with its `SYSTEM_POWER_STATUS` block
//! (issue #97, roadmap R9g).

use rine_common_kernel32::system as common;
use rine_types::errors::{BOOL, ERROR_INVALID_PARAMETER};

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
const MAXIMUM_APPLICATION_ADDRESS: usize = 0x0000_7FFF_FFFF_FFFF;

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

/// The guest's `SYSTEM_POWER_STATUS` block for this bitness.
#[repr(C)]
pub struct SystemPowerStatus {
    pub ac_line_status: u8,
    pub battery_flag: u8,
    pub battery_life_percent: u8,
    pub reserved: u8,
    pub battery_life_time: u32,
    pub battery_full_life_time: u32,
}

/// Report the system power status to the guest.
///
/// # Arguments
/// * `power_status`: Receives the guest's `SYSTEM_POWER_STATUS` block.
///
/// # Safety
/// `power_status` names a writable `SYSTEM_POWER_STATUS` block of this
/// bitness, or null.
///
/// # Returns
/// `BOOL::TRUE` once the block answers; `BOOL::FALSE` with
/// `ERROR_INVALID_PARAMETER` named when `power_status` is null.
///
/// # Notes
/// See [`common::system_power_status`]: the run's host power supplies
/// answer, and a host naming no battery answers the same desktop block
/// the reference engine answers on the same host.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSystemPowerStatus(power_status: *mut SystemPowerStatus) -> BOOL {
    if power_status.is_null() {
        rine_common_kernel32::process::set_last_error(ERROR_INVALID_PARAMETER);
        return BOOL::FALSE;
    }
    let values = common::system_power_status();
    unsafe {
        *power_status = SystemPowerStatus {
            ac_line_status: values.ac_line_status,
            battery_flag: values.battery_flag,
            battery_life_percent: values.battery_life_percent,
            reserved: 0,
            battery_life_time: values.battery_life_time,
            battery_full_life_time: values.battery_full_life_time,
        };
    }
    BOOL::TRUE
}
