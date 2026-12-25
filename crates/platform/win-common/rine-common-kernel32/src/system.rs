//! System-wide static information: the `SYSTEM_INFO` block `GetSystemInfo`
//! and `GetNativeSystemInfo` fill.
//!
//! The block's layout is bitness-specific, so the bitness crates decode the
//! guest pointer and write these fields into it; the answers themselves
//! come from the run's host once.

/// The field values one `SYSTEM_INFO` block carries.
#[derive(Debug, PartialEq, Eq)]
pub struct SystemInfoValues {
    /// `dwPageSize`, in bytes.
    pub page_size: u32,
    /// `lpMinimumApplicationAddress`.
    pub minimum_application_address: usize,
    /// `lpMaximumApplicationAddress`.
    pub maximum_application_address: usize,
    /// `dwActiveProcessorMask`, one bit per usable processor.
    pub active_processor_mask: usize,
    /// `dwNumberOfProcessors`.
    pub number_of_processors: u32,
    /// `dwProcessorType`.
    pub processor_type: u32,
    /// `dwAllocationGranularity`.
    pub allocation_granularity: u32,
    /// `wProcessorLevel`.
    pub processor_level: u16,
    /// `wProcessorRevision`.
    pub processor_revision: u16,
}

/// The run's answer for a `SYSTEM_INFO` block.
///
/// # Arguments
/// * `processor_architecture`: The `PROCESSOR_ARCHITECTURE_*` value the
///   caller's bitness names: `PROCESSOR_ARCHITECTURE_INTEL` (0) for the
///   x86 guest, `PROCESSOR_ARCHITECTURE_AMD64` (9) for the x64 guest.
/// * `maximum_address`: The highest address the guest's bitness can
///   address, which the caller reads as its own pointer width.
///
/// # Returns
/// The page size, address range, processor mask, and processor counts the
/// run's host answers.
///
/// # Notes
/// Missing implementation features:
/// - The processor level and revision answer the constant x86 model the
///   run's host family stands for rather than a CPUID read of the host.
pub fn system_info(processor_architecture: u16, maximum_address: usize) -> SystemInfoValues {
    SystemInfoValues {
        page_size: 0x1000,
        minimum_application_address: 0x1_0000,
        maximum_application_address: maximum_address,
        active_processor_mask: crate::thread::process_affinity_mask(),
        number_of_processors: crate::thread::processor_count(),
        processor_type: processor_architecture as u32,
        allocation_granularity: 0x1_0000,
        processor_level: 6,
        processor_revision: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_and_granularity_and_processor_count_answer() {
        let info = system_info(9, 0x7FFF_FFFFFF_FF00);
        assert_eq!(info.page_size, 0x1000);
        assert_eq!(info.allocation_granularity, 0x1_0000);
        assert_ne!(info.number_of_processors, 0, "the host answers a CPU count");
        assert_ne!(info.active_processor_mask, 0);
        assert_eq!(info.processor_type, 9);
    }
}
