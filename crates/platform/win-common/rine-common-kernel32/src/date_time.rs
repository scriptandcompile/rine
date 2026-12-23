use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Datelike, Local, TimeZone, Timelike, Utc};

use rine_types::date_time::{FILETIME, LPFILETIME, LPLARGE_INTEGER, LPSYSTEMTIME, SYSTEMTIME};
use rine_types::errors::BOOL;
use rine_types::locale::LCID;
use rine_types::strings::{LPCSTR, LPSTR};

// ---------------------------------------------------------------------------
// The virtual clock (issue #52)
// ---------------------------------------------------------------------------

/// FILETIME's epoch gap in 100 ns units: the 1601-01-01 that separates a
/// FILETIME instant from the Unix epoch.
const UNIX_TO_1601_100NS: u64 = 11_644_473_600 * 10_000_000;

/// 100 ns ticks per millisecond: the clock unit GetTickCount(64) reports.
const TICKS_PER_MS: u64 = 10_000;

/// Each clock read answers the instant the clock carries and leaves the
/// shared counter one step further: a second read never precedes the
/// first, and two runs of one read sequence answer byte-identically.
const READ_STEP_100NS: u64 = TICKS_PER_MS;

/// The one clock this image's time exports answer from. A run whose
/// `[determinism]` section carries a clock epoch answers from this clock:
/// it starts at the configured epoch and advances forward within the run.
/// A run spelling no epoch keeps answering from the host wall clock, the
/// way the exports did before the clock landed.
struct VirtualClock {
    /// Set when the published `[determinism].epoch` names one, in FILETIME
    /// 100 ns units.
    fixed_epoch_100ns: Option<u64>,

    /// 100 ns elapsed since the fixed epoch; each read leaves it a step
    /// forward.
    elapsed_100ns: AtomicU64,
}

impl VirtualClock {
    /// The epoch the published config file names, or no fixed epoch.
    fn new() -> Self {
        Self::from_epoch_option(rine_types::filesystem::published_determinism_config().epoch)
    }

    /// The clock the named `[determinism]` epoch fixes. An epoch whose
    /// Unix seconds overflow FILETIME's 60-bit units, or whose instant no
    /// time stamp can be built from, fixes nothing: the clock answers from
    /// the host wall clock, and the warning names why.
    fn from_epoch_option(unix_seconds: Option<u64>) -> Self {
        let fixed_epoch_100ns = unix_seconds.and_then(|seconds| {
            let instant = seconds
                .checked_mul(10_000_000)
                .and_then(|span| span.checked_add(UNIX_TO_1601_100NS))
                .filter(|instant| instant_to_utc(*instant).is_some());
            if instant.is_none() {
                tracing::warn!(
                    "the [determinism] clock epoch is out of range for the time stamps; \
                     the clock answers from the host wall clock"
                );
            }
            instant
        });
        Self {
            fixed_epoch_100ns,
            elapsed_100ns: AtomicU64::new(0),
        }
    }

    /// The clock's current FILETIME instant, in 100 ns units. A run with a
    /// fixed epoch reads it from the virtual clock, one millisecond further
    /// than the read before; the rest follow the host wall clock.
    fn filetime_now(&self) -> u64 {
        match self.fixed_epoch_100ns {
            Some(epoch) => {
                epoch
                    + self
                        .elapsed_100ns
                        .fetch_add(READ_STEP_100NS, Ordering::Relaxed)
            }
            None => host_now_100ns(),
        }
    }

    /// The clock's current instant in UTC.
    fn utc_now(&self) -> DateTime<Utc> {
        match self.fixed_epoch_100ns {
            Some(_) => datetime_from_100ns(self.filetime_now()),
            None => Utc::now(),
        }
    }

    /// The clock's current instant in the run's local time.
    fn local_now(&self) -> DateTime<Local> {
        match self.fixed_epoch_100ns {
            Some(_) => datetime_from_100ns(self.filetime_now()).with_timezone(&Local),
            None => Local::now(),
        }
    }

    /// Milliseconds since this clock's system start, which is its epoch.
    /// `GetTickCount` reads its elapsed count from here, where Windows
    /// reads it from the system start.
    fn elapsed_ms(&self) -> u64 {
        match self.fixed_epoch_100ns {
            Some(_) => {
                self.elapsed_100ns
                    .fetch_add(READ_STEP_100NS, Ordering::Relaxed)
                    / TICKS_PER_MS
            }
            None => PROCESS_START.elapsed().as_millis() as u64,
        }
    }

    /// The performance counter's instant, in 100 ns units: the clock's own
    /// elapsed count, so `QueryPerformanceCounter` reads the same virtual
    /// clock the other time exports do.
    fn counter_100ns(&self) -> u64 {
        match self.fixed_epoch_100ns {
            Some(_) => self
                .elapsed_100ns
                .fetch_add(READ_STEP_100NS, Ordering::Relaxed),
            None => PROCESS_START.elapsed().as_nanos() as u64 / 100,
        }
    }
}

/// The clock of this plugin image, built once from the config the launcher
/// published before PE entry — the way the guest file layer reads the
/// `[filesystem]` section (issue #51).
fn clock() -> &'static VirtualClock {
    // Owner: this image's date_time module, built from the config the
    // launcher published before PE entry. The clock answers the run's
    // times; no handle space. Process-wide today; per-session per roadmap
    // R10e.
    static CLOCK: LazyLock<VirtualClock> = LazyLock::new(VirtualClock::new);
    &CLOCK
}

/// The host wall clock's FILETIME instant.
fn host_now_100ns() -> u64 {
    let since_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    UNIX_TO_1601_100NS + (since_unix.as_nanos() as u64 / 100)
}

/// The run's start, the `GetTickCount` baseline for a run that spells no
/// clock epoch: the clock has no fixed epoch to start at, so the elapsed
/// count tracks the run itself.
//
// Owner: the date_time module's elapsed-count baseline, no handle space.
// Process-wide today; per-session per roadmap R10e.
static PROCESS_START: LazyLock<std::time::Instant> = LazyLock::new(std::time::Instant::now);

/// The clock instant in FILETIME 100 ns units as a UTC datetime, or nothing
/// when the instant steps out of chrono's representable range. The fixed
/// clock guard names that range, so a clock built from an out-of-range
/// epoch never reaches this conversion asking for a stamp.
///
/// [`DeterminismConfig::epoch`]: rine_types::config::DeterminismConfig::epoch
fn instant_to_utc(instant: u64) -> Option<DateTime<Utc>> {
    let unix_100ns = instant.checked_sub(UNIX_TO_1601_100NS)?;
    let secs = (unix_100ns / 10_000_000) as i64;
    let nanos = ((unix_100ns % 10_000_000) * 100) as u32;
    Utc.timestamp_opt(secs, nanos).single()
}

/// A clock instant in FILETIME 100 ns units as a UTC datetime. The instant
/// stands behind a Unix-seconds epoch — [`DeterminismConfig::epoch`] is
/// spelled in Unix seconds (issue #52) — so it always sits in chrono's
/// representable range.
///
/// [`DeterminismConfig::epoch`]: rine_types::config::DeterminismConfig::epoch
fn datetime_from_100ns(instant: u64) -> DateTime<Utc> {
    instant_to_utc(instant).unwrap_or_default()
}

/// Writes the fields one chrono instant exposes into the SYSTEMTIME the
/// guest handed us.
fn fill_system_time<T: Datelike + Timelike>(mut lp_system_time: LPSYSTEMTIME, when: &T) {
    if lp_system_time.is_null() {
        return;
    }

    let system_time = lp_system_time.as_mut();
    system_time.wYear = when.year() as u16;
    system_time.wMonth = when.month() as u16;
    system_time.wDay = when.day() as u16;
    system_time.wDayOfWeek = when.weekday().number_from_sunday() as u16;
    system_time.wHour = when.hour() as u16;
    system_time.wMinute = when.minute() as u16;
    system_time.wSecond = when.second() as u16;
    // The subsecond counter divided to milliseconds: the chrono release
    // this workspace pins spells no `millisecond` on Timelike, and the
    // clamp keeps the field in 0..=999.
    system_time.wMilliseconds = (when.nanosecond() / 1_000_000).min(999) as u16;
}

/// Retrieves the current local date and time
///
/// # Arguments
/// * `lp_system_time` - A pointer to a SYSTEMTIME structure to receive the current local date and time.
///
/// # Safety
/// This function is unsafe because it dereferences a raw pointer.
/// The caller must ensure that the pointer is valid and points to a properly initialized SYSTEMTIME structure.
pub unsafe fn get_local_time(lp_system_time: LPSYSTEMTIME) {
    if lp_system_time.is_null() {
        return;
    }

    fill_system_time(lp_system_time, &clock().local_now());
}

/// Retrieves the current system date and time in UTC.
///
/// # Arguments
/// * `lp_system_time` - A pointer to a SYSTEMTIME structure to receive the current UTC date and time.
///
/// # Safety
/// This function is unsafe because it dereferences a raw pointer.
/// The caller must ensure that the pointer is valid and points to a properly initialized SYSTEMTIME structure.
pub unsafe fn get_system_time(lp_system_time: LPSYSTEMTIME) {
    if lp_system_time.is_null() {
        return;
    }

    fill_system_time(lp_system_time, &clock().utc_now());
}

/// Retrieves the current system date and time as a FILETIME.
///
/// # Arguments
/// * `lp_file_time` - A pointer to a FILETIME structure to receive the current date and time.
///
/// # Safety
/// This function is unsafe because it dereferences a raw pointer.
/// The caller must ensure that the pointer is valid and points to a properly initialized FILETIME structure.
pub unsafe fn get_system_time_as_file_time(mut lp_file_time: LPFILETIME) {
    if lp_file_time.is_null() {
        return;
    }

    *lp_file_time.as_mut() = FILETIME::from_u64(clock().filetime_now());
}

/// Retrieves the number of milliseconds that have elapsed since the system
/// started.
///
/// The virtual clock's system start is its epoch: a run carrying a
/// `[determinism]` clock epoch reads milliseconds elapsed since the epoch,
/// where the rest of the runs read real milliseconds since the launcher
/// started the run.
pub fn get_tick_count() -> u32 {
    clock().elapsed_ms() as u32
}

/// Retrieves the number of milliseconds that have elapsed since the system
/// started.
///
/// See `get_tick_count` for the virtual clock's system start.
pub fn get_tick_count_64() -> u64 {
    clock().elapsed_ms()
}

/// Retrieves the current value of the performance counter.
///
/// # Arguments
/// * `lp_performance_count` - A pointer to a LARGE_INTEGER that receives the current counter value.
///
/// # Safety
/// This function is unsafe because it dereferences a raw pointer.
/// The caller must ensure that the pointer is valid and points to a properly initialized LARGE_INTEGER.
///
/// # Returns
/// `BOOL::TRUE` unless the pointer was null — the counter answers in the
/// virtual clock's 100 ns units, advancing one millisecond between reads.
pub unsafe fn query_performance_counter(mut lp_performance_count: LPLARGE_INTEGER) -> BOOL {
    if lp_performance_count.is_null() {
        return BOOL::FALSE;
    }

    lp_performance_count.as_mut().QuadPart = clock().counter_100ns() as i64;
    BOOL::TRUE
}

/// Formats a time as a string based on the specified locale and format string
///
/// # Arguments
/// * `locale` - The locale identifier (LCID) for the desired locale.
/// * `dw_flags` - Formatting options.
/// * `lp_time` - A pointer to a SYSTEMTIME structure containing the time to format.
/// * `lp_format` - A pointer to a null-terminated string that specifies the format of the output string.
/// * `lp_time_str` - A pointer to a buffer that receives the formatted time string.
/// * `cch_time` - The size of the buffer pointed to by `lp_time_str`.
///
/// # Safety
/// This function is unsafe because it dereferences raw pointers.
/// The caller must ensure that the pointers are valid and point to properly initialized structures and buffers.
///
/// # Returns
/// The function returns the number of characters written to the buffer, not including the null terminator, or 0 if the function fails.
///
/// # Notes
/// This is a stub implementation and does not perform actual formatting.
/// It always returns 0.
/// In a complete implementation, this function would format the time according to the specified locale and format string,
/// and write the result to the provided buffer. Further, it would also set the last error code on `GetLastError` appropriately in case of failure.
pub unsafe fn get_time_format(
    _locale: LCID,
    _dw_flags: u32,
    _lp_time: *const SYSTEMTIME,
    _lp_format: LPCSTR,
    _lp_time_str: LPSTR,
    _cch_time: u32,
) -> u32 {
    0
}

/// Formats a date as a string based on the specified locale and format string.
///
/// # Arguments
/// * `locale` - The locale identifier (LCID) for the desired locale.
/// * `dw_flags` - Formatting options.
/// * `lp_date` - A pointer to a SYSTEMTIME structure containing the date to format.
/// * `lp_format` - A pointer to a null-terminated string that specifies the format of the output string.
/// * `lp_date_str` - A pointer to a buffer that receives the formatted date string.
/// * `cch_date` - The size of the buffer pointed to by `lp_date_str`.
///
/// # Safety
/// This function is unsafe because it dereferences raw pointers.
/// The caller must ensure that the pointers are valid and point to properly initialized structures and buffers.
///
/// # Returns
/// The function returns the number of characters written to the buffer, not including the null terminator, or 0 if the function fails.
///
/// # Notes
/// This is a stub implementation and does not perform actual formatting.
/// It always returns 0.
/// In a complete implementation, this function would format the date according to the specified locale and format string,
/// and write the result to the provided buffer. Further, it would also set the last error code on `GetLastError` appropriately in case of failure.
pub unsafe fn get_date_format_a(
    _locale: LCID,
    _dw_flags: u32,
    _lp_date: *const SYSTEMTIME,
    _lp_format: LPCSTR,
    _lp_date_str: LPSTR,
    _cch_date: u32,
) -> u32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Datelike, Local, Timelike};

    fn to_lp(st: &mut SYSTEMTIME) -> LPSYSTEMTIME {
        unsafe { std::mem::transmute::<*mut SYSTEMTIME, LPSYSTEMTIME>(st as *mut SYSTEMTIME) }
    }

    fn null_lp() -> LPSYSTEMTIME {
        unsafe { std::mem::transmute::<*mut SYSTEMTIME, LPSYSTEMTIME>(std::ptr::null_mut()) }
    }

    #[test]
    fn null_pointer_does_not_crash() {
        unsafe { get_local_time(null_lp()) };
    }

    #[test]
    fn fills_all_fields_to_current_time() {
        let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { get_local_time(to_lp(&mut st)) };

        let now = Local::now();

        assert_eq!(st.wYear, now.year() as u16);
        assert_eq!(st.wMonth, now.month() as u16);
        assert_eq!(st.wDay, now.day() as u16);
        assert_eq!(st.wDayOfWeek, now.weekday().number_from_sunday() as u16);
        assert_eq!(st.wHour, now.hour() as u16);
        assert_eq!(st.wMinute, now.minute() as u16);
        assert_eq!(st.wSecond, now.second() as u16);
        // wMilliseconds may differ by 1 from now.timestamp_subsec_millis() due to
        // clock granularity between the call inside get_local_time and our read here.
        let actual_ms = now.timestamp_subsec_millis();
        let diff = (st.wMilliseconds as u32).abs_diff(actual_ms);
        assert!(
            diff <= 2,
            "wMilliseconds should be close to actual subsec millis, \
             got {diff} away (st={}, now={actual_ms})",
            st.wMilliseconds
        );
    }

    #[test]
    fn milliseconds_within_valid_range() {
        let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { get_local_time(to_lp(&mut st)) };

        assert!(
            st.wMilliseconds <= 999,
            "wMilliseconds must not exceed 999, got {}",
            st.wMilliseconds
        );
    }

    #[test]
    fn year_is_reasonable() {
        let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { get_local_time(to_lp(&mut st)) };

        assert!(
            st.wYear >= 2020 && st.wYear <= 2100,
            "year should be in a reasonable range, got {}",
            st.wYear
        );
    }

    #[test]
    fn month_is_one_to_twelve() {
        let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { get_local_time(to_lp(&mut st)) };

        assert!(
            (1..=12).contains(&st.wMonth),
            "month must be 1-12, got {}",
            st.wMonth
        );
    }

    #[test]
    fn day_is_one_to_thirtyone() {
        let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { get_local_time(to_lp(&mut st)) };

        assert!(
            (1..=31).contains(&st.wDay),
            "day must be 1-31, got {}",
            st.wDay
        );
    }

    #[test]
    fn hour_is_zero_to_twentythree() {
        let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { get_local_time(to_lp(&mut st)) };

        assert!(st.wHour <= 23, "hour must be 0-23, got {}", st.wHour);
    }

    // ── The virtual clock (issue #52) ────────────────────────────────────

    use rine_types::date_time::LARGE_INTEGER;

    #[test]
    fn a_fixed_epoch_clock_starts_at_the_epoch_and_advances_forward() {
        let clock = VirtualClock::from_epoch_option(Some(946_684_800));
        let epoch_100ns = UNIX_TO_1601_100NS + 946_684_800 * 10_000_000;

        // Every read answers the clock's current instant, leaving the
        // shared counter one step forward: a second read never precedes
        // the first.
        assert_eq!(clock.filetime_now(), epoch_100ns);
        assert_eq!(clock.filetime_now(), epoch_100ns + READ_STEP_100NS);
        assert_eq!(clock.filetime_now(), epoch_100ns + 2 * READ_STEP_100NS);

        // The elapsed count and the performance counter ride the same
        // clock, in their own units: three reads in, the next answers
        // stand three steps on.
        assert_eq!(clock.elapsed_ms(), 3);
        assert_eq!(clock.counter_100ns(), 4 * READ_STEP_100NS);

        // Two runs of one read sequence answer byte-identically.
        let second = VirtualClock::from_epoch_option(Some(946_684_800));
        assert_eq!(second.filetime_now(), epoch_100ns);
        assert_eq!(second.filetime_now(), epoch_100ns + READ_STEP_100NS);
    }

    #[test]
    fn a_fixed_epoch_system_time_lands_in_the_epoch_year() {
        let clock = VirtualClock::from_epoch_option(Some(946_684_800));
        assert_eq!(clock.utc_now().year(), 2000);
        // The local stamp lands the epoch year — or, west of UTC, the
        // epoch's own first day's year before it.
        assert!(
            matches!(clock.local_now().year(), 1999 | 2000),
            "the local stamp stands beside the epoch year"
        );
    }

    #[test]
    fn an_epoch_too_large_for_filetime_fixes_nothing() {
        let clock = VirtualClock::from_epoch_option(Some(u64::MAX));
        assert!(
            clock.fixed_epoch_100ns.is_none(),
            "the oversized epoch leaves the clock unfixed"
        );
        // The unfixed clock answers the host wall clock, still moving
        // forward from read to read.
        let first = clock.filetime_now();
        assert!(
            first > UNIX_TO_1601_100NS,
            "a 2020s host date stands after 1601"
        );
        assert!(clock.filetime_now() >= first, "the host clock advances");
    }

    #[test]
    fn the_new_exports_fill_their_structs() {
        let mut file = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        unsafe { get_system_time_as_file_time(LPFILETIME::from_raw(&mut file)) };
        assert!(
            file.as_u64() > UNIX_TO_1601_100NS,
            "the FILETIME instant stands after 1601"
        );

        let mut stamp = SYSTEMTIME {
            wYear: 0,
            wMonth: 0,
            wDayOfWeek: 0,
            wDay: 0,
            wHour: 0,
            wMinute: 0,
            wSecond: 0,
            wMilliseconds: 0,
        };
        unsafe { get_system_time(to_lp(&mut stamp)) };
        assert!(
            (2020..2100).contains(&stamp.wYear),
            "the UTC stamp names the host year, got {}",
            stamp.wYear
        );

        let tick64 = get_tick_count_64();
        let tick = get_tick_count();
        assert!(get_tick_count_64() >= tick64, "the elapsed count advances");
        // The 32-bit count truncates the 64-bit one: a young run reads
        // them equal, with a millisecond of drift allowed across reads.
        assert!(
            u64::from(tick) <= tick64 + 1,
            "the counts stand one millisecond apart"
        );

        let mut counter = LARGE_INTEGER { QuadPart: -1 };
        assert_eq!(
            unsafe { query_performance_counter(LPLARGE_INTEGER::from_raw(&mut counter)) },
            BOOL::TRUE,
            "the counter answers to a real buffer"
        );
        assert!(counter.QuadPart >= 0, "the counter reads its own elapsed");
    }
}
