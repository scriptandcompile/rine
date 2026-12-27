use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone, Timelike, Utc};

use rine_types::date_time::{FILETIME, LPFILETIME, LPLARGE_INTEGER, LPSYSTEMTIME, SYSTEMTIME};
use rine_types::errors::{
    BOOL, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_FLAGS, ERROR_INVALID_PARAMETER,
};
use rine_types::locale::LCID;
use rine_types::strings::{LPCSTR, LPSTR};

use crate::process::set_last_error;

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

/// The one clock the run's time exports answer from. A run whose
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

    /// The bundle's start: the `GetTickCount` baseline for a run that
    /// spells no clock epoch. The clock has no fixed epoch to start at,
    /// so the elapsed count tracks the run itself.
    process_start: LazyLock<std::time::Instant>,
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
            process_start: LazyLock::new(std::time::Instant::now),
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
            None => self.process_start.elapsed().as_millis() as u64,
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
            None => self.process_start.elapsed().as_nanos() as u64 / 100,
        }
    }
}

/// The run's clock, answered from its session state bundle (issue #92,
/// roadmap R10e) and built once from the config the launcher published
/// before PE entry — the way the guest file layer reads the
/// `[filesystem]` section (issue #51).
fn clock() -> &'static VirtualClock {
    // Owner: the date_time module of the run's images. The clock answers
    // the run's times; no handle space. The run's session state bundle
    // owns the clock (issue #92, roadmap R10e); a second attempt in one
    // process starts its elapsed count and epoch fresh.
    rine_types::session_state::state_cell(VirtualClock::new)
}

/// The host wall clock's FILETIME instant.
fn host_now_100ns() -> u64 {
    let since_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    UNIX_TO_1601_100NS + (since_unix.as_nanos() as u64 / 100)
}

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
/// stands beside a Unix-seconds epoch — [`DeterminismConfig::epoch`] is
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
/// This function is unsafe because it dereferences raw pointers.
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
/// This function is unsafe because it dereferences raw pointers.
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
/// This function is unsafe because it dereferences raw pointers.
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

/// Invariant English date names (issue #113). Month and day names ride
/// this locale, not the `locale` argument: the LCID picks nothing here
/// yet, the gap note the `partial` maturity tag carries.
const DAY_NAMES: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

const ABBREV_DAY_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

const MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

const ABBREV_MONTH_NAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

// The GetDateFormat flags this implementation answers (issue #113). The
// year-over-month flag is the pattern-selecting one wine probes at
// 0x0008: a null lp_format answers month over year, and the flag
// conflicts with the other pattern flags and with a lp_format.
const DATE_SHORTDATE: u32 = 0x0001;
const DATE_LONGDATE: u32 = 0x0002;
const DATE_YEARS_MONTHS: u32 = 0x0008;

/// The pattern behind a null `lp_format`: the invariant English short or
/// long date under the matching flag, the year-over-month pattern under
/// `DATE_YEARS_MONTHS`, and nothing when the flags name a pair that
/// picks no pattern at all.
fn default_date_pattern(dw_flags: u32) -> Option<&'static str> {
    match dw_flags & (DATE_SHORTDATE | DATE_LONGDATE | DATE_YEARS_MONTHS) {
        DATE_SHORTDATE | 0 => Some("M/d/yyyy"),
        DATE_LONGDATE => Some("dddd, MMMM d, yyyy"),
        DATE_YEARS_MONTHS => Some("MMMM yyyy"),
        // Every other pattern-flag pair names no pattern to select.
        _ => None,
    }
}

/// Expands one date-format pattern beside the guest's date, answering
/// false when the date fields or the time fields name no instant.
fn format_date_pattern(pattern: &str, date: &SYSTEMTIME, out: &mut String) -> bool {
    // The round-trip through a chrono calendar: the date fields the guest
    // filled, validated the way wine's FILETIME round-trip validates them.
    let Some(checked) =
        NaiveDate::from_ymd_opt(date.wYear as i32, date.wMonth as u32, date.wDay as u32)
    else {
        return false;
    };
    if date.wHour > 23 || date.wMinute > 59 || date.wSecond > 59 {
        return false;
    }
    // Sunday-first like the guest's `wDayOfWeek` field, numbered 0..=6.
    // chrono counts Sunday as 1, the shift lands the name index.
    let weekday = (checked.weekday().number_from_sunday() - 1) as usize;

    // The pattern read one character at a time: a token run counts equal
    // neighbors, and a multibyte character stands as one token
    // candidate, so the scan never outruns its own index or strands a
    // character the guest spelled.
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\'' {
            // A quoted literal: the run to the closing quote, with a
            // doubled quote inside naming one quote character.
            let mut j = i + 1;
            while j < chars.len() {
                if chars[j] == '\'' {
                    if chars.get(j + 1) == Some(&'\'') {
                        out.push('\'');
                        j += 2;
                    } else {
                        break;
                    }
                } else {
                    out.push(chars[j]);
                    j += 1;
                }
            }
            // The scan closed the quote at chars[j] and moves past it; an
            // unterminated run rode to the pattern's end, where the scan
            // ends as well.
            i = j + 1;
            continue;
        }
        let count = chars[i..].iter().take_while(|c| **c == ch).count();
        match ch {
            'd' => match count {
                1 | 2 => push_padded(out, date.wDay, count),
                3 => out.push_str(ABBREV_DAY_NAMES[weekday]),
                _ => out.push_str(DAY_NAMES[weekday]),
            },
            // The month name indexes ride after the calendar check above,
            // which answers nothing for a month outside the twelve.
            'M' => match count {
                1 | 2 => push_padded(out, date.wMonth, count),
                3 => out.push_str(ABBREV_MONTH_NAMES[date.wMonth as usize - 1]),
                _ => out.push_str(MONTH_NAMES[date.wMonth as usize - 1]),
            },
            'y' => {
                if count <= 2 {
                    push_padded(out, date.wYear % 100, 2);
                } else {
                    out.push_str(&date.wYear.to_string());
                }
            }
            'h' => {
                let hour12 = date.wHour % 12;
                push_padded(out, if hour12 == 0 { 12 } else { hour12 }, count);
            }
            'H' => push_padded(out, date.wHour, count),
            'm' => push_padded(out, date.wMinute, count),
            's' => push_padded(out, date.wSecond, count),
            't' => {
                let marker = if date.wHour < 12 { "AM" } else { "PM" };
                if count == 1 {
                    out.push_str(&marker[..1]);
                } else {
                    out.push_str(marker);
                }
            }
            _ => out.push(ch),
        }
        i += count;
    }
    true
}

/// The zero-padded decimal, to `width` digits when the token repeated.
fn push_padded(out: &mut String, value: u16, width: usize) {
    if width > 1 {
        out.push_str(&format!("{value:0width$}"));
    } else {
        out.push_str(&value.to_string());
    }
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
/// The number of characters copied into the buffer, including the
/// terminating null character, or 0 when the call fails with the last
/// error naming `ERROR_INSUFFICIENT_BUFFER` for a buffer too small,
/// `ERROR_INVALID_FLAGS` for a format beside a pattern flag, and
/// `ERROR_INVALID_PARAMETER` for an argument the call cannot answer.
///
/// # Notes
/// Missing implementation features:
/// - Month and day names ride the invariant English locale: the `locale`
///   argument picks no other locale's names or patterns.
pub unsafe fn get_date_format_a(
    _locale: LCID,
    dw_flags: u32,
    lp_date: *const SYSTEMTIME,
    lp_format: LPCSTR,
    lp_date_str: LPSTR,
    cch_date: u32,
) -> u32 {
    // The caller's date, or the clock's local day when none names one —
    // the way wine's date format reads a null lpDate.
    let date: SYSTEMTIME = if lp_date.is_null() {
        local_system_time()
    } else {
        // The guest's date, read through the `LPSYSTEMTIME` helper the
        // way every other guest struct in this crate lands.
        let lp = LPSYSTEMTIME::from_raw(lp_date.cast_mut());
        *lp.as_ref()
    };

    // The caller's own pattern, or the flag-selected invariant English
    // default beside a null format.
    let pattern = if lp_format.is_null() {
        match default_date_pattern(dw_flags) {
            Some(pattern) => pattern.to_string(),
            None => {
                set_last_error(ERROR_INVALID_FLAGS);
                return 0;
            }
        }
    } else {
        // A custom pattern beside a pattern-selecting flag names no one
        // pattern to answer — the flag and the string disagree.
        if dw_flags & (DATE_SHORTDATE | DATE_LONGDATE | DATE_YEARS_MONTHS) != 0 {
            set_last_error(ERROR_INVALID_FLAGS);
            return 0;
        }
        match lp_format.read_string() {
            Some(pattern) => pattern,
            None => {
                set_last_error(ERROR_INVALID_PARAMETER);
                return 0;
            }
        }
    };

    let mut formatted = String::new();
    if !format_date_pattern(&pattern, &date, &mut formatted) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }

    // Win32 answers the character count including the written null
    // terminator, and a zero-size request answers the size needed.
    let written = formatted.len() as u32 + 1;

    // A null buffer beside a zero size answers the size needed, wine's
    // probe; beside a nonzero size it answers nothing.
    if lp_date_str.is_null() {
        if cch_date != 0 {
            set_last_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        return written;
    }
    if cch_date == 0 {
        return written;
    }
    if cch_date < written {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    let buffer = lp_date_str.as_mut_ptr();
    // Safety: the checks above bound `cch_date` at or above `written`,
    // the formatted string's length plus its null terminator, so this
    // copy and terminator land inside the guest's buffer.
    unsafe {
        std::ptr::copy_nonoverlapping(formatted.as_ptr(), buffer, formatted.len());
        std::ptr::write(buffer.add(formatted.len()), 0);
    }
    written
}

/// The SYSTEMTIME spelling of the clock's local instant.
fn local_system_time() -> SYSTEMTIME {
    let now = clock().local_now();
    SYSTEMTIME {
        wYear: now.year() as u16,
        wMonth: now.month() as u16,
        wDay: now.day() as u16,
        wDayOfWeek: now.weekday().number_from_sunday() as u16,
        wHour: now.hour() as u16,
        wMinute: now.minute() as u16,
        wSecond: now.second() as u16,
        wMilliseconds: (now.nanosecond() / 1_000_000).min(999) as u16,
    }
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

    // ── GetDateFormat (issue #113) ───────────────────────────────────────

    /// A pinned date the tests format: the date fields stand alone, the
    /// clock never reads them.
    fn stamp(year: u16, month: u16, day: u16) -> SYSTEMTIME {
        SYSTEMTIME {
            wYear: year,
            wMonth: month,
            wDay: day,
            wDayOfWeek: 0,
            wHour: 0,
            wMinute: 0,
            wSecond: 0,
            wMilliseconds: 0,
        }
    }

    const SHORTDATE: u32 = 0x0001;
    const LONGDATE: u32 = 0x0002;
    const YEARS_MONTHS: u32 = 0x0008;

    fn null_lpstr() -> LPSTR {
        LPSTR::from_raw(std::ptr::null_mut())
    }

    fn null_lpcstr() -> LPCSTR {
        LPCSTR::from_raw(std::ptr::null())
    }

    #[test]
    fn the_short_date_default_answers_the_invariant_english_short_date() {
        let date = stamp(2014, 7, 4);
        let mut buffer = [0u8; 24];
        let written = unsafe {
            get_date_format_a(
                LCID(0),
                SHORTDATE,
                &date,
                null_lpcstr(),
                LPSTR::from_raw(buffer.as_mut_ptr()),
                buffer.len() as u32,
            )
        };
        // Win32 answers the character count including the written null
        // terminator.
        assert_eq!(written, "7/4/2014".len() as u32 + 1);
        assert_eq!(
            std::str::from_utf8(&buffer[..written as usize])
                .expect("the formatted buffer answers utf-8"),
            "7/4/2014\0"
        );
    }

    #[test]
    fn the_long_date_default_answers_the_invariant_english_long_date() {
        let date = stamp(2014, 7, 4);
        let mut buffer = [0u8; 32];
        let written = unsafe {
            get_date_format_a(
                LCID(0),
                LONGDATE,
                &date,
                null_lpcstr(),
                LPSTR::from_raw(buffer.as_mut_ptr()),
                buffer.len() as u32,
            )
        };
        assert_eq!(written, "Friday, July 4, 2014".len() as u32 + 1);
        assert_eq!(
            std::str::from_utf8(&buffer[..written as usize])
                .expect("the formatted buffer answers utf-8"),
            "Friday, July 4, 2014\0"
        );
    }

    #[test]
    fn a_custom_pattern_answers_the_named_tokens_and_quoted_literal() {
        let date = stamp(2014, 7, 4);
        let date_at_noon = SYSTEMTIME {
            wHour: 13,
            wMinute: 5,
            wSecond: 9,
            ..date
        };
        let pattern = b"dddd, MMMM d, yyyy 'in' h:mm tt\0";
        let mut buffer = [0u8; 64];
        let written = unsafe {
            get_date_format_a(
                LCID(0),
                0,
                &date_at_noon,
                LPCSTR::from_raw(pattern.as_ptr()),
                LPSTR::from_raw(buffer.as_mut_ptr()),
                buffer.len() as u32,
            )
        };
        assert_eq!(written, "Friday, July 4, 2014 in 1:05 PM".len() as u32 + 1);
        assert_eq!(
            std::str::from_utf8(&buffer[..written as usize])
                .expect("the formatted buffer answers utf-8"),
            "Friday, July 4, 2014 in 1:05 PM\0"
        );
    }

    #[test]
    fn a_custom_pattern_pads_the_repeated_tokens_and_keeps_quoted_letters() {
        // MMM repeats the month name, dd the padded day, HH/mm/ss the
        // padded clock fields, and the quoted 'M' stays the literal M.
        let date = SYSTEMTIME {
            wYear: 2001,
            wMonth: 1,
            wDay: 2,
            wHour: 3,
            wMinute: 4,
            wSecond: 5,
            ..stamp(2001, 1, 2)
        };
        let pattern = b"MMM dd, yyyy 'M' HH:mm:ss\0";
        let mut buffer = [0u8; 64];
        let written = unsafe {
            get_date_format_a(
                LCID(0),
                0,
                &date,
                LPCSTR::from_raw(pattern.as_ptr()),
                LPSTR::from_raw(buffer.as_mut_ptr()),
                buffer.len() as u32,
            )
        };
        assert_eq!(
            std::str::from_utf8(&buffer[..written as usize])
                .expect("the formatted buffer answers utf-8"),
            "Jan 02, 2001 M 03:04:05\0"
        );
    }

    #[test]
    fn a_smaller_buffer_answers_zero_and_names_the_insufficient_buffer() {
        let date = stamp(2014, 7, 4);
        let mut buffer = [0u8; 8];
        crate::process::set_last_error(0);
        let written = unsafe {
            get_date_format_a(
                LCID(0),
                SHORTDATE,
                &date,
                null_lpcstr(),
                LPSTR::from_raw(buffer.as_mut_ptr()),
                buffer.len() as u32,
            )
        };
        assert_eq!(written, 0, "the eight-byte buffer holds eight at most");
        assert_eq!(
            crate::process::get_last_error(),
            rine_types::errors::ERROR_INSUFFICIENT_BUFFER
        );
    }

    #[test]
    fn a_null_buffer_with_size_answers_the_needed_size_without_writing() {
        let date = stamp(2014, 7, 4);
        let written =
            unsafe { get_date_format_a(LCID(0), SHORTDATE, &date, null_lpcstr(), null_lpstr(), 0) };
        assert_eq!(written, 9, "the probe answers the size the string needs");
    }

    #[test]
    fn a_bad_argument_answers_zero_and_names_the_invalid_argument() {
        // A null buffer beside a nonzero size answers nothing, and the
        // last error names the argument the call cannot read.
        crate::process::set_last_error(0);
        let date = stamp(2014, 7, 4);
        let written = unsafe {
            get_date_format_a(LCID(0), SHORTDATE, &date, null_lpcstr(), null_lpstr(), 24)
        };
        assert_eq!(written, 0);
        assert_eq!(
            crate::process::get_last_error(),
            rine_types::errors::ERROR_INVALID_PARAMETER
        );
    }

    #[test]
    fn a_doubled_quote_inside_a_quoted_run_names_one_quote() {
        // wine probes `d 'it''s' yy` at 1998-07-04 as "4 it's 98": a
        // doubled quote inside the quotes names one quote character, and
        // the run closes only at the quote that follows.
        let date = stamp(1998, 7, 4);
        let pattern = b"d 'it''s' yy\0";
        let mut buffer = [0u8; 24];
        let written = unsafe {
            get_date_format_a(
                LCID(0),
                0,
                &date,
                LPCSTR::from_raw(pattern.as_ptr()),
                LPSTR::from_raw(buffer.as_mut_ptr()),
                buffer.len() as u32,
            )
        };
        assert_eq!(written, 10, "\"4 it's 98\" plus the terminator");
        assert_eq!(
            std::str::from_utf8(&buffer[..written as usize])
                .expect("the formatted buffer answers utf-8"),
            "4 it's 98\0"
        );
    }

    #[test]
    fn a_multibyte_pattern_letter_rides_through_and_never_stalls_the_scan() {
        // A multibyte pattern character is no token: it rides through as a
        // literal, and the scan never strands its own index.
        let date = stamp(2014, 7, 4);
        let pattern = [0xc3, 0xa9, b' ', b'd', 0];
        let mut buffer = [0u8; 24];
        let written = unsafe {
            get_date_format_a(
                LCID(0),
                0,
                &date,
                LPCSTR::from_raw(pattern.as_ptr()),
                LPSTR::from_raw(buffer.as_mut_ptr()),
                buffer.len() as u32,
            )
        };
        assert_eq!(
            std::str::from_utf8(&buffer[..written as usize])
                .expect("the formatted buffer answers utf-8"),
            "é 4\0"
        );
    }

    #[test]
    fn years_months_answers_the_invariant_year_over_month_pattern() {
        // The flag's rule beside a null format, pinned beside wine: the
        // date answers month over year and names no day.
        let date = stamp(2026, 7, 4);
        let mut buffer = [0u8; 24];
        let written = unsafe {
            get_date_format_a(
                LCID(0),
                YEARS_MONTHS,
                &date,
                null_lpcstr(),
                LPSTR::from_raw(buffer.as_mut_ptr()),
                buffer.len() as u32,
            )
        };
        assert_eq!(
            written, 10,
            "\"July 2026\" is nine characters plus the terminator"
        );
        assert_eq!(
            std::str::from_utf8(&buffer[..written as usize])
                .expect("the formatted buffer answers utf-8"),
            "July 2026\0"
        );
    }

    #[test]
    fn years_months_beside_the_short_date_flag_answers_zero_and_names_the_bad_flags() {
        crate::process::set_last_error(0);
        let date = stamp(2014, 7, 4);
        let mut buffer = [0u8; 24];
        let written = unsafe {
            get_date_format_a(
                LCID(0),
                SHORTDATE | YEARS_MONTHS,
                &date,
                null_lpcstr(),
                LPSTR::from_raw(buffer.as_mut_ptr()),
                buffer.len() as u32,
            )
        };
        assert_eq!(written, 0, "two pattern flags name no pattern");
        assert_eq!(
            crate::process::get_last_error(),
            rine_types::errors::ERROR_INVALID_FLAGS
        );
    }

    #[test]
    fn years_months_beside_a_custom_pattern_answers_zero_and_names_the_bad_flags() {
        crate::process::set_last_error(0);
        let date = stamp(2014, 7, 4);
        let pattern = b"yyyy\0";
        let mut buffer = [0u8; 24];
        let written = unsafe {
            get_date_format_a(
                LCID(0),
                YEARS_MONTHS,
                &date,
                LPCSTR::from_raw(pattern.as_ptr()),
                LPSTR::from_raw(buffer.as_mut_ptr()),
                buffer.len() as u32,
            )
        };
        assert_eq!(written, 0, "the flag names its own pattern");
        assert_eq!(
            crate::process::get_last_error(),
            rine_types::errors::ERROR_INVALID_FLAGS
        );
    }

    #[test]
    fn a_format_beside_a_pattern_flag_answers_zero_and_names_the_bad_flags() {
        crate::process::set_last_error(0);
        let date = stamp(2014, 7, 4);
        let mut buffer = [0u8; 32];
        let pattern = b"yyyy";
        let written = unsafe {
            get_date_format_a(
                LCID(0),
                SHORTDATE,
                &date,
                LPCSTR::from_raw(pattern.as_ptr()),
                LPSTR::from_raw(buffer.as_mut_ptr()),
                buffer.len() as u32,
            )
        };
        assert_eq!(written, 0, "the flag and the format disagree");
        assert_eq!(
            crate::process::get_last_error(),
            rine_types::errors::ERROR_INVALID_FLAGS
        );
    }
}
