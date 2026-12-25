//! System-wide information: the `SYSTEM_INFO` block `GetSystemInfo` and
//! `GetNativeSystemInfo` fill, and the `SYSTEM_POWER_STATUS` block
//! `GetSystemPowerStatus` fills (issue #97, roadmap R9g).
//!
//! The first block's layout is bitness-specific, so the bitness crates
//! decode the guest pointer and write these fields into it; the answers
//! themselves come from the run's host once.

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

/// `AC_LINE_ONLINE`, the value a desktop block names when it sees no
/// battery: a batteryless host runs on mains.
const AC_LINE_ONLINE: u8 = 1;

/// The `BATTERY_FLAG_NO_BATTERY` bit, set when the host's supply class
/// names no battery supply.
const BATTERY_FLAG_NO_BATTERY: u8 = 0x80;

/// The `BatteryFlag` charge-state and capacity bits the host's `status`
/// and `capacity` files decode to.
const BATTERY_FLAG_HIGH: u8 = 0x01;
const BATTERY_FLAG_LOW: u8 = 0x02;
const BATTERY_FLAG_CRITICAL: u8 = 0x04;
const BATTERY_FLAG_CHARGING: u8 = 0x08;

/// `BATTERY_PERCENTAGE_UNKNOWN`, the percent no meter answers.
const BATTERY_PERCENTAGE_UNKNOWN: u8 = 0xff;

/// `BATTERY_LIFE_UNKNOWN`, the lifetime — in seconds, the blocks count —
/// no meter answers.
const BATTERY_LIFE_UNKNOWN: u32 = 0xffff_ffff;

/// The field values one `SYSTEM_POWER_STATUS` block carries.
#[derive(Debug, PartialEq, Eq)]
pub struct SystemPowerStatusValues {
    /// `ACLineStatus`.
    pub ac_line_status: u8,
    /// `BatteryFlag`.
    pub battery_flag: u8,
    /// `BatteryLifePercent`.
    pub battery_life_percent: u8,
    /// `BatteryLifeTime`, in seconds.
    pub battery_life_time: u32,
    /// `BatteryFullLifeTime`, in seconds.
    pub battery_full_life_time: u32,
}

/// The run's answer for a `SYSTEM_POWER_STATUS` block.
///
/// The run's host power-supply class answers: each supply's `type` names
/// whether a battery sits there at all, and its `status`, `capacity`, and
/// energy-draw files fill the block. A host whose class names no battery
/// — the plain Linux desktop, where the run's reference engine lands too —
/// answers the way Windows answers a desktop: mains online, no battery,
/// life unknown.
///
/// # Returns
/// The AC-line state, battery flags, charge percent, and life times the
/// run's host answers, in one block's worth of fields.
///
/// # Notes
/// Missing implementation features:
/// - The life times answer `BATTERY_LIFE_UNKNOWN` when the host's supply
///   meters no draw, the `power_now` beside `energy_now` and
///   `energy_full` that turns charge into seconds.
pub fn system_power_status() -> SystemPowerStatusValues {
    let Some(battery) = battery_supply() else {
        return desktop_power_status();
    };
    if supply_file(&battery, "present").is_some_and(|present| present == "0") {
        return desktop_power_status();
    }

    // The capacity thresholds the blocks call HIGH, LOW, and CRITICAL sit
    // where the conformance case expects the capacity flags: the same 66
    // and 33 percents that wine's charge checks compute from.
    let capacity =
        supply_file(&battery, "capacity").and_then(|contents| contents.parse::<u8>().ok());
    let mut battery_flag = 0;
    let charging = supply_file(&battery, "status")
        .is_some_and(|status| status == "Charging" || status == "Full");
    if charging {
        battery_flag |= BATTERY_FLAG_CHARGING;
    }
    if let Some(percent) = capacity {
        if percent > 66 {
            battery_flag |= BATTERY_FLAG_HIGH;
        }
        if percent < 33 {
            battery_flag |= BATTERY_FLAG_LOW;
        }
        if percent < 5 {
            battery_flag |= BATTERY_FLAG_CRITICAL;
        }
    }

    // The energy files hold microwatt-hours and the draw file microwatts,
    // so the quotient of the two is the supply's hours: times the seconds.
    let life_seconds = |energy_file: &str| -> u32 {
        let energy =
            supply_file(&battery, energy_file).and_then(|contents| contents.parse::<u64>().ok());
        let draw =
            supply_file(&battery, "power_now").and_then(|contents| contents.parse::<u64>().ok());
        match (energy, draw) {
            (Some(energy), Some(draw)) if draw > 0 => energy
                .saturating_mul(3_600)
                .saturating_div(draw)
                .min(u64::from(u32::MAX))
                as u32,
            _ => BATTERY_LIFE_UNKNOWN,
        }
    };
    let discharging = supply_file(&battery, "status").is_some_and(|status| status == "Discharging");

    SystemPowerStatusValues {
        ac_line_status: if discharging { 0 } else { AC_LINE_ONLINE },
        battery_flag,
        battery_life_percent: capacity.unwrap_or(BATTERY_PERCENTAGE_UNKNOWN),
        // A charging supply answers no time-to-empty Windows expects; the
        // unknown life the blocks carry keeps that answer on real hosts.
        battery_life_time: if charging {
            BATTERY_LIFE_UNKNOWN
        } else {
            life_seconds("energy_now")
        },
        battery_full_life_time: life_seconds("energy_full"),
    }
}

/// The block's answer for a host that names no battery supply.
fn desktop_power_status() -> SystemPowerStatusValues {
    SystemPowerStatusValues {
        ac_line_status: AC_LINE_ONLINE,
        battery_flag: BATTERY_FLAG_NO_BATTERY,
        battery_life_percent: BATTERY_PERCENTAGE_UNKNOWN,
        battery_life_time: BATTERY_LIFE_UNKNOWN,
        battery_full_life_time: BATTERY_LIFE_UNKNOWN,
    }
}

/// The host's one battery supply, the power-supply class whose `type`
/// file names a battery.
fn battery_supply() -> Option<std::path::PathBuf> {
    let entries = std::fs::read_dir("/sys/class/power_supply").ok()?;
    entries
        .flatten()
        .map(|entry| entry.path())
        .find(|path| supply_file(path, "type").is_some_and(|kind| kind == "Battery"))
}

/// The trimmed contents of a file the host's supply directory carries.
fn supply_file(supply: &std::path::Path, name: &str) -> Option<String> {
    std::fs::read_to_string(supply.join(name))
        .ok()
        .map(|contents| contents.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_naming_no_battery_answers_the_desktop_block() {
        // The CI hosts and the plain Linux desktop share this answer: the
        // supply class — if it sits there at all — names no battery, and
        // the block reads as Windows answers a desktop, matching the
        // reference engine's own answer on the same host.
        let values = system_power_status();
        if values.battery_flag == BATTERY_FLAG_NO_BATTERY {
            assert_eq!(values.ac_line_status, AC_LINE_ONLINE);
            assert_eq!(values.battery_life_percent, BATTERY_PERCENTAGE_UNKNOWN);
            assert_eq!(values.battery_life_time, BATTERY_LIFE_UNKNOWN);
            assert_eq!(values.battery_full_life_time, BATTERY_LIFE_UNKNOWN);
        }
    }

    #[test]
    fn the_battery_flags_answer_charge_and_capacity_bits() {
        let values = system_power_status();
        if values.battery_flag != BATTERY_FLAG_NO_BATTERY {
            // A battery host answers bits the block can only spell for a
            // battery: never the NO_BATTERY bit, never an unknown percent
            // outside the meter's own unknown answer.
            assert_eq!(values.battery_flag & BATTERY_FLAG_NO_BATTERY, 0);
            assert!(
                values.battery_life_percent <= 100
                    || values.battery_life_percent == BATTERY_PERCENTAGE_UNKNOWN
            );
        }
    }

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
