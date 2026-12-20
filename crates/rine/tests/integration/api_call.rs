//! Issue #34: a guest call to an implemented export crosses the recording
//! wrapper and lands exactly one `ApiCall` event on the dev socket; a run
//! with no dev socket stays byte-for-byte identical to before. Issue #35:
//! the wrapper covers the `partials()` and `stubs()` registrations too, so
//! the event carries the `partial` and `stubbed` maturity tags. Issue #36:
//! an ordinal-keyed registration cites the named export's wrapper, so a
//! call resolved by ordinal records the same event, naming the export.
//! Issue #38: the x86 lane records too — an i686 guest's call through an
//! implemented export lands the same events, streamed by the i686 helper
//! over the receiver's follow-up stream. Issue #39: exports spelled on a
//! named seam (HANDLE, HWND, BOOL, …) cross the wrapper as well — slots
//! in, `from_raw` construction, and the seam's `as_raw` answer widened
//! out — on both arches. Issue #40: so do the string-pointer spellings —
//! `LPCSTR`, `LPSTR`, `LPCWSTR`, `LPWSTR`. Issue #41: so do the locale and
//! time spellings `LCID`, `LCTYPE` and `LPSYSTEMTIME`, and module-path
//! scalars like `core::ffi::c_int` and `common::DLGPROC` travel slots.
//! Issue #43: a diverging export (`ExitProcess`) records before its
//! call-through, so the event lands on the same run that the export ends.

use std::time::Duration;

use rine_channel::DevEvent;

use super::common::{fixture, fixture_arch, run_rine_with_env, unique_temp_dir, x86_helper};

/// Runs the fixture beside a bound dev socket, collecting every event the
/// run streams, following the pattern the fault-record lane set.
struct Capture {
    exit_code: Option<i32>,
    stdout_text: String,
    events: Vec<DevEvent>,
}

fn run_captured(fixture_name: &str) -> Capture {
    let socket_dir = unique_temp_dir("api-call-socket");
    let socket = socket_dir.join("dev.sock");
    let receiver = std::thread::spawn({
        let socket = socket.clone();
        move || {
            let receiver = rine_channel::DevReceiver::bind(&socket).expect("dev socket connection");
            receiver
                .into_stream()
                .filter_map(|event| event.ok())
                .collect::<Vec<_>>()
        }
    });
    while !socket.exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = run_rine_with_env(
        &fixture(fixture_name),
        &[],
        &[("RINE_DEV_SOCKET", socket.to_str().unwrap())],
    );
    let events = receiver.join().expect("the dev socket reader");
    Capture {
        exit_code: output.status.code(),
        stdout_text: String::from_utf8_lossy(&output.stdout).into_owned(),
        events,
    }
}

/// The `ApiCall` events for one DLL export, in the order the run streamed.
fn api_calls<'a>(events: &'a [DevEvent], dll: &str, name: &str) -> Vec<&'a DevEvent> {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                DevEvent::ApiCall { dll: call_dll, name: call_name, .. }
                    if call_dll == dll && call_name == name
            )
        })
        .collect()
}

#[test]
fn an_implemented_call_lands_one_full_api_call_event() {
    // The last_error fixture drives SetLastError and GetLastError through
    // the IAT: every call to those implemented exports crosses the
    // recording wrapper, so the socket sees exactly one ApiCall event per
    // call, each carrying the full shape.
    let capture = run_captured("last_error");
    assert_eq!(
        capture.exit_code,
        Some(0),
        "the recorded call keeps the guest's exit path\nstdout:\n{}",
        capture.stdout_text
    );
    assert!(
        capture.stdout_text.contains("last_error_roundtrip: ok"),
        "the fixture ran through the wrapper: {}",
        capture.stdout_text
    );

    // SetLastError(u32) is void: one scalar slot in, no return value out,
    // and the maturity tag names the implemented lane.
    let set_last_error = api_calls(&capture.events, "kernel32.dll", "SetLastError");
    assert_eq!(
        set_last_error.len(),
        4,
        "one event per call, the four times the fixture calls SetLastError"
    );
    for &event in &set_last_error {
        let DevEvent::ApiCall {
            maturity,
            args,
            retval,
            thread_id,
            ..
        } = event
        else {
            unreachable!("api_calls filters ApiCall events")
        };
        assert_eq!(maturity.as_str(), "implemented");
        assert!(retval.is_none(), "SetLastError returns void");
        assert_eq!(args.len(), 1, "the arity lands as one slot");
        assert!(thread_id != &0, "the bridge stamps a calling thread id");
    }
    let mut args_seen: Vec<u64> = set_last_error
        .iter()
        .map(|event| match event {
            DevEvent::ApiCall { args, .. } => args[0],
            _ => unreachable!(),
        })
        .collect();
    args_seen.sort_unstable();
    assert_eq!(
        args_seen,
        vec![2, 87, 12345, 0xface],
        "the scalar arguments travel as u64 slots, one event per call"
    );

    // GetLastError() takes no slots and returns the code as a u64.
    let get_last_error = api_calls(&capture.events, "kernel32.dll", "GetLastError");
    let retvals: Vec<Option<u64>> = get_last_error
        .iter()
        .map(|event| match event {
            DevEvent::ApiCall { retval, args, .. } => {
                assert!(args.is_empty(), "arity zero lands as no slots");
                *retval
            }
            _ => unreachable!(),
        })
        .collect();
    assert!(
        retvals.contains(&Some(12345)),
        "the widened return reaches the event: {retvals:?}"
    );
    assert_eq!(
        get_last_error.len(),
        4,
        "one event per call, the four times the fixture calls GetLastError"
    );

    // The thread-isolation leg runs GetLastError on a created thread: the
    // bridge stamps the calling thread's id, so the run spans tids.
    let tids: Vec<u32> = get_last_error
        .iter()
        .map(|event| match event {
            DevEvent::ApiCall { thread_id, .. } => *thread_id,
            _ => unreachable!(),
        })
        .collect();
    // The fixture's legs run on the main thread and on a created thread, so
    // the stamps name at least two distinct calling threads.
    let distinct_threads: std::collections::HashSet<u32> = tids.iter().copied().collect();
    assert!(
        distinct_threads.len() >= 2,
        "the stamps name the calling threads: {tids:?}"
    );
}

// Issue #38: the x86 lane records too. An x86 run dispatches the guest to
// the i686 helper, whose 32-bit plugin crates register the same recording
// wrapper — declared with pointer-sized scalar slots — and the helper's
// sender is accepted through the receiver's follow-up-stream window once
// the parent's bridge closes. An `ApiCall` event can only come from the
// process that crosses the wrapper, so events under this lane name the
// helper's crossings of the guest's stdcall calls.
#[test]
fn an_x86_guest_lands_the_api_call_events_the_x64_lane_records() {
    if fixture_arch() != "x86" {
        return;
    }
    let Some(_helper) = x86_helper() else {
        panic!(
            "the x86 api-call lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    };

    let capture = run_captured("last_error");
    assert_eq!(
        capture.exit_code,
        Some(0),
        "the recorded call keeps the guest's exit path\nstdout:\n{}",
        capture.stdout_text
    );
    assert!(
        capture.stdout_text.contains("last_error_roundtrip: ok"),
        "the helper ran the fixture through the wrapper: {}",
        capture.stdout_text
    );

    // The 32-bit wrapper mirrors the guest's stdcall arguments as
    // pointer-sized slots, each landing in the event zero-extended to u64.
    let set_last_error = api_calls(&capture.events, "kernel32.dll", "SetLastError");
    assert_eq!(
        set_last_error.len(),
        4,
        "one event per call, the four times the fixture calls SetLastError"
    );
    let mut args_seen: Vec<u64> = set_last_error
        .iter()
        .map(|event| match event {
            DevEvent::ApiCall { maturity, args, .. } => {
                assert_eq!(
                    maturity.as_str(),
                    "implemented",
                    "the helper's wrapper carries the implemented lane"
                );
                assert_eq!(args.len(), 1, "the arity lands as one slot");
                args[0]
            }
            _ => unreachable!(),
        })
        .collect();
    args_seen.sort_unstable();
    assert_eq!(
        args_seen,
        vec![2, 87, 12345, 0xface],
        "the pointer-sized slots widen into the same scalars as the x64 lane"
    );

    // GetLastError's u32 return crosses a `stdcall` wrapper returning the
    // widened u64: the guest still reads its own code from eax.
    let get_last_error = api_calls(&capture.events, "kernel32.dll", "GetLastError");
    let retvals: Vec<Option<u64>> = get_last_error
        .iter()
        .map(|event| match event {
            DevEvent::ApiCall { retval, .. } => *retval,
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(
        get_last_error.len(),
        4,
        "one event per call, the four times the fixture calls GetLastError"
    );
    assert!(
        retvals.contains(&Some(12345)),
        "the widened return reaches the event: {retvals:?}"
    );
}

// Issue #39: an export spelled on a named seam crosses the recording
// wrapper too. The wrapper declares the same scalar slots, builds the
// seam parameter from its slot through `from_raw`, and widens the seam
// return through `as_raw`, so the guest sees its own calling convention
// while the event carries slot values in and the widened answer out.
#[test]
fn seam_shaped_calls_land_slot_arguments_and_widened_answers() {
    // The seam_shapes fixture drives WaitForSingleObject(HANDLE, DWORD)
    // and GetStdHandle(DWORD) through the IAT: the HANDLE parameter rides
    // a slot the wrapper builds through `from_raw`, and the HANDLE return
    // lands in the event widened from the plugin's `as_raw` answer.
    if fixture_arch() != "x64" {
        return;
    }
    let capture = run_captured("seam_shapes");
    assert_eq!(
        capture.exit_code,
        Some(0),
        "the recorded call keeps the guest's exit path\nstdout:\n{}",
        capture.stdout_text
    );
    assert!(
        capture.stdout_text.contains("seam_wait: ok")
            && capture.stdout_text.contains("seam_std_handle: ok")
            && capture.stdout_text.contains("seam_date: ok")
            && capture.stdout_text.contains("seam_lci: ok"),
        "the fixture ran through the seam wrappers: {}",
        capture.stdout_text
    );

    // WaitForSingleObject: two slots, the second a plain u32, and the
    // answer the guest read equals the event's widened retval.
    let wait = api_calls(&capture.events, "kernel32.dll", "WaitForSingleObject");
    let [event] = wait.as_slice() else {
        panic!("one event for the one call: {wait:?}");
    };
    let DevEvent::ApiCall {
        maturity,
        args,
        retval,
        ..
    } = event
    else {
        unreachable!("api_calls filters ApiCall events")
    };
    assert_eq!(maturity.as_str(), "implemented");
    assert_eq!(args.len(), 2, "the arity lands as two slots");
    assert_eq!(
        *args.first().expect("a handle slot"),
        u64::MAX,
        "the pseudo handle travels the slot's full width"
    );
    assert_eq!(args[1], 0, "the plain u32 slot rides as-is");
    let guest_wait = parse_marker(&capture.stdout_text, "seam_wait_ret=");
    assert_eq!(
        *retval,
        Some(guest_wait),
        "the widened answer names what the guest read"
    );

    // GetStdHandle: the u32 slot rides in, and the HANDLE return widens
    // through `as_raw` into the event.
    let std_handle = api_calls(&capture.events, "kernel32.dll", "GetStdHandle");
    let [event] = std_handle.as_slice() else {
        panic!("one event for the one call: {std_handle:?}");
    };
    let DevEvent::ApiCall {
        maturity,
        args,
        retval,
        ..
    } = event
    else {
        unreachable!("api_calls filters ApiCall events")
    };
    assert_eq!(maturity.as_str(), "implemented");
    assert_eq!(args.len(), 1, "arity one lands as one slot");
    assert_eq!(
        args[0] as u32, 0xFFFF_FFF5,
        "the STD_OUTPUT_HANDLE pseudo-value rides the slot"
    );
    let guest_handle = parse_marker(&capture.stdout_text, "seam_std_ret=");
    assert_eq!(
        *retval,
        Some(guest_handle),
        "the as_raw widening lands the handle the guest read"
    );

    // Issue #41: `GetLocalTime` builds its parameter through the
    // `LPSYSTEMTIME` newtype's `from_raw`, so the guest's stack buffer
    // address rides the slot, and a void export answers nothing to
    // widen back out.
    let stamp = api_calls(&capture.events, "kernel32.dll", "GetLocalTime");
    let [event] = stamp.as_slice() else {
        panic!("one event for the one call: {stamp:?}");
    };
    let DevEvent::ApiCall {
        maturity,
        args,
        retval,
        ..
    } = event
    else {
        unreachable!("api_calls filters ApiCall events")
    };
    assert_eq!(maturity.as_str(), "implemented");
    assert_eq!(args.len(), 1, "the LPSYSTEMTIME slot rides alone");
    assert_ne!(args[0], 0, "the guest's buffer address rides the slot");
    assert!(retval.is_none(), "a void export answers nothing");

    // `GetDateFormatA` carries the `LCID` pub-field seam, and the
    // partial `GetLocaleInfoA` carries `LCTYPE` beside the string
    // seams: the answers ride back out widened beside the slots.
    let date = api_calls(&capture.events, "kernel32.dll", "GetDateFormatA");
    let [event] = date.as_slice() else {
        panic!("one event for the one call: {date:?}");
    };
    let DevEvent::ApiCall {
        maturity,
        args,
        retval,
        ..
    } = event
    else {
        unreachable!("api_calls filters ApiCall events")
    };
    assert_eq!(maturity.as_str(), "stubbed");
    assert_eq!(args.len(), 6, "arity six lands as six slots");
    assert_eq!(args[0], 0x409, "the en-US LCID crosses its pub-field seam");
    assert_eq!(args[3], 0, "the NULL format rides the string seam as zero");
    let guest_formatted = parse_marker(&capture.stdout_text, "seam_fmt_ret=");
    assert_eq!(
        *retval,
        Some(guest_formatted),
        "the widened answer names what the guest read"
    );

    let locale = api_calls(&capture.events, "kernel32.dll", "GetLocaleInfoA");
    let [event] = locale.as_slice() else {
        panic!("one event for the one call: {locale:?}");
    };
    let DevEvent::ApiCall {
        maturity,
        args,
        retval,
        ..
    } = event
    else {
        unreachable!("api_calls filters ApiCall events")
    };
    assert_eq!(maturity.as_str(), "partial");
    assert_eq!(args.len(), 4, "arity four lands as four slots");
    assert_eq!(args[0], 0x409, "the LCID slot rides the guest's value");
    assert_eq!(args[1], 0, "the LCTYPE slot rides zero");
    assert_ne!(args[2], 0, "the LPSTR buffer rides the string seam");
    assert_eq!(args[3], 8, "the count rides its plain slot");
    let guest_locale = parse_marker(&capture.stdout_text, "seam_lci_ret=");
    assert_eq!(
        *retval,
        Some(guest_locale),
        "the widened answer names what the guest read"
    );
}

// Issue #38 held the x86 lane open beside the x64 lane; the seam arms
// mirror that: the i686 helper's 32-bit wrapper declares pointer-sized
// slots for the same seam spellings.
#[test]
fn an_x86_guest_lands_the_seam_shaped_events() {
    if fixture_arch() != "x86" {
        return;
    }
    let Some(_helper) = x86_helper() else {
        panic!(
            "the x86 api-call lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    };

    let capture = run_captured("seam_shapes");
    assert_eq!(
        capture.exit_code,
        Some(0),
        "the recorded call keeps the guest's exit path\nstdout:\n{}",
        capture.stdout_text
    );
    assert!(
        capture.stdout_text.contains("seam_wait: ok")
            && capture.stdout_text.contains("seam_std_handle: ok")
            && capture.stdout_text.contains("seam_date: ok")
            && capture.stdout_text.contains("seam_lci: ok"),
        "the helper ran the fixture through the seam wrappers: {}",
        capture.stdout_text
    );

    let wait = api_calls(&capture.events, "kernel32.dll", "WaitForSingleObject");
    let [event] = wait.as_slice() else {
        panic!("one event for the one call: {wait:?}");
    };
    let DevEvent::ApiCall {
        maturity,
        args,
        retval,
        ..
    } = event
    else {
        unreachable!("api_calls filters ApiCall events")
    };
    assert_eq!(
        maturity.as_str(),
        "implemented",
        "the helper's wrapper carries the implemented lane"
    );
    assert_eq!(args.len(), 2, "the arity lands as two slots");
    assert_eq!(
        args[0],
        u32::MAX as u64,
        "the pseudo handle lands as a zero-extended pointer-sized slot"
    );
    assert_eq!(args[1], 0, "the plain u32 slot rides as-is");
    let guest_wait = parse_marker(&capture.stdout_text, "seam_wait_ret=");
    assert_eq!(
        *retval,
        Some(guest_wait),
        "the widened answer names what the guest read"
    );

    let std_handle = api_calls(&capture.events, "kernel32.dll", "GetStdHandle");
    let [event] = std_handle.as_slice() else {
        panic!("one event for the one call: {std_handle:?}");
    };
    let DevEvent::ApiCall { args, retval, .. } = event else {
        unreachable!("api_calls filters ApiCall events")
    };
    assert_eq!(args.len(), 1, "arity one lands as one slot");
    assert_eq!(
        args[0], 0xFFFF_FFF5,
        "the pushed pseudo-value rides the pointer-sized slot exactly"
    );
    let guest_handle = parse_marker(&capture.stdout_text, "seam_std_ret=");
    assert_eq!(
        *retval,
        Some(guest_handle),
        "the as_raw widening lands the handle the guest read"
    );

    // Issue #41 beside #38: the 32-bit wrapper builds the same
    // `LPSYSTEMTIME`, `LCID` and `LCTYPE` seams from pointer-sized slots.
    let stamp = api_calls(&capture.events, "kernel32.dll", "GetLocalTime");
    let [event] = stamp.as_slice() else {
        panic!("one event for the one call: {stamp:?}");
    };
    let DevEvent::ApiCall { args, retval, .. } = event else {
        unreachable!("api_calls filters ApiCall events")
    };
    assert_eq!(args.len(), 1, "the LPSYSTEMTIME slot rides alone");
    assert_ne!(args[0], 0, "the guest's buffer address rides the slot");
    assert!(retval.is_none(), "a void export answers nothing");

    let date = api_calls(&capture.events, "kernel32.dll", "GetDateFormatA");
    let [event] = date.as_slice() else {
        panic!("one event for the one call: {date:?}");
    };
    let DevEvent::ApiCall {
        maturity,
        args,
        retval,
        ..
    } = event
    else {
        unreachable!("api_calls filters ApiCall events")
    };
    assert_eq!(maturity.as_str(), "stubbed");
    assert_eq!(args.len(), 6, "arity six lands as six slots");
    assert_eq!(args[0], 0x409, "the en-US LCID crosses its pub-field seam");
    let guest_formatted = parse_marker(&capture.stdout_text, "seam_fmt_ret=");
    assert_eq!(
        *retval,
        Some(guest_formatted),
        "the widened answer names what the guest read"
    );

    let locale = api_calls(&capture.events, "kernel32.dll", "GetLocaleInfoA");
    let [event] = locale.as_slice() else {
        panic!("one event for the one call: {locale:?}");
    };
    let DevEvent::ApiCall { maturity, args, .. } = event else {
        unreachable!("api_calls filters ApiCall events")
    };
    assert_eq!(maturity.as_str(), "partial");
    assert_eq!(args.len(), 4, "arity four lands as four slots");
    assert_eq!(args[1], 0, "the LCTYPE slot rides zero");
}

// Issue #40: the string-pointer spellings sit in the seam vocabulary too.
// The env_ops fixture drives SetEnvironmentVariableA(LPCSTR, LPCSTR) ->
// BOOL and GetEnvironmentVariableA(LPCSTR, LPSTR, DWORD) through the IAT.
// Every string parameter rides a slot the wrapper builds through
// `from_raw`. The BOOL answer rides back out widened through `as_raw`.
#[test]
fn string_shaped_calls_land_slot_arguments_and_bool_answers() {
    if fixture_arch() != "x64" {
        return;
    }
    let capture = run_captured("env_ops");
    assert_eq!(
        capture.exit_code,
        Some(0),
        "the recorded call keeps the guest's exit path\nstdout:\n{}",
        capture.stdout_text
    );
    assert!(
        capture.stdout_text.contains("set_and_get: ok"),
        "the fixture ran through the string wrappers: {}",
        capture.stdout_text
    );

    // SetEnvironmentVariableA: four guest calls, each two string slots,
    // each answer the widened TRUE the guest read.
    let set = api_calls(&capture.events, "kernel32.dll", "SetEnvironmentVariableA");
    assert!(!set.is_empty(), "the implemented string export now records");
    for event in set.iter() {
        let DevEvent::ApiCall {
            maturity,
            args,
            retval,
            ..
        } = *event
        else {
            unreachable!("api_calls filters ApiCall events")
        };
        assert_eq!(maturity.as_str(), "implemented");
        assert_eq!(args.len(), 2, "the name and value ride their LPCSTR slots");
        assert_ne!(args[0], 0, "the name slot rides the guest's pointer");
        assert_eq!(retval, &Some(1), "the BOOL answer widens TRUE");
    }
    // The variable-deletion call passes NULL for the value slot.
    assert!(
        set.iter().any(|event| {
            let DevEvent::ApiCall { args, .. } = *event else {
                unreachable!("api_calls filters ApiCall events")
            };
            args[1] == 0
        }),
        "the NULL value slot rides through untouched"
    );

    // GetEnvironmentVariableA lives in the partial lane: its LPSTR buffer
    // parameter also rides `from_raw`, and the partial tag lands.
    let get = api_calls(&capture.events, "kernel32.dll", "GetEnvironmentVariableA");
    assert!(!get.is_empty(), "the partial string export now records");
    let event = get.first().copied().expect("one recorded call");
    let DevEvent::ApiCall {
        maturity,
        args,
        retval,
        ..
    } = event
    else {
        unreachable!("api_calls filters ApiCall events")
    };
    assert_eq!(maturity.as_str(), "partial");
    assert_eq!(args.len(), 3, "the name, buffer and size ride slots");
    assert_ne!(args[1], 0, "the LPSTR buffer slot rides a pointer");
    assert!(retval.is_some(), "the DWORD answer widens out");
}

// Issue #40 holds beside #38's x86 lane: the i686 helper's 32-bit wrapper
// declares pointer-sized slots for the same string spellings.
#[test]
fn an_x86_guest_lands_the_string_shaped_events() {
    if fixture_arch() != "x86" {
        return;
    }
    let Some(_helper) = x86_helper() else {
        panic!(
            "the x86 api-call lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    };

    let capture = run_captured("env_ops");
    assert_eq!(
        capture.exit_code,
        Some(0),
        "the recorded call keeps the guest's exit path\nstdout:\n{}",
        capture.stdout_text
    );

    let set = api_calls(&capture.events, "kernel32.dll", "SetEnvironmentVariableA");
    assert!(!set.is_empty(), "the helper wraps the string export");
    let event = set.first().copied().expect("one recorded call");
    let DevEvent::ApiCall {
        maturity,
        args,
        retval,
        ..
    } = event
    else {
        unreachable!("api_calls filters ApiCall events")
    };
    assert_eq!(
        maturity.as_str(),
        "implemented",
        "the helper's wrapper carries the implemented lane"
    );
    assert_eq!(args.len(), 2, "the name and value ride their LPCSTR slots");
    assert_ne!(args[0], 0, "the name slot rides a pointer");
    assert_eq!(retval, &Some(1), "the BOOL answer widens TRUE");
}

/// Reads one decimal answer of the shape `markerNNN` from fixture stdout.
/// A signed parse lets a handle printed negative widen back out with the
/// same bits the event carries.
fn parse_marker(stdout: &str, marker: &str) -> u64 {
    stdout
        .split_whitespace()
        .find_map(|token| token.strip_prefix(marker))
        .unwrap_or_else(|| panic!("no {marker} value in:\n{stdout}"))
        .parse::<i64>()
        .map(|value| value as u64)
        .unwrap_or_else(|_| panic!("{marker} lands decimal"))
}

// Issue #35: the generated `partials()` and `stubs()` registrations use the
// same recording wrapper as the implemented list, so the ApiCall event
// carries the `partial` and `stubbed` maturity tags.
#[test]
fn partial_and_stubbed_calls_record_their_maturity_tags() {
    // The maturity_tags fixture calls gdi32's partial SetBkMode and
    // user32's stubbed GetSystemMetrics through the IAT: each crossing
    // lands one ApiCall event tagged with its lane's maturity.
    let capture = run_captured("maturity_tags");
    assert_eq!(
        capture.exit_code,
        Some(0),
        "the wrapped lanes keep the guest's exit path\nstdout:\n{}",
        capture.stdout_text
    );
    assert!(
        capture.stdout_text.contains("maturity_partial: ok")
            && capture.stdout_text.contains("maturity_stubbed: ok"),
        "the fixture ran through the wrappers: {}",
        capture.stdout_text
    );

    let set_bk_mode = api_calls(&capture.events, "gdi32.dll", "SetBkMode");
    let [event] = set_bk_mode.as_slice() else {
        panic!("one event for the one partial call: {set_bk_mode:?}");
    };
    let DevEvent::ApiCall {
        maturity,
        args,
        retval,
        ..
    } = event
    else {
        unreachable!("api_calls filters ApiCall events")
    };
    assert_eq!(
        maturity.as_str(),
        "partial",
        "the partial lane tags its event"
    );
    assert_eq!(args.len(), 2, "the arity lands as two slots");
    assert!(retval.is_some(), "the scalar return widens into the event");

    let get_system_metrics = api_calls(&capture.events, "user32.dll", "GetSystemMetrics");
    let [event] = get_system_metrics.as_slice() else {
        panic!("one event for the one stubbed call: {get_system_metrics:?}");
    };
    let DevEvent::ApiCall {
        maturity,
        args,
        retval,
        ..
    } = event
    else {
        unreachable!("api_calls filters ApiCall events")
    };
    assert_eq!(maturity.as_str(), "stubbed", "the stub lane tags its event");
    assert_eq!(
        args.as_slice(),
        [0u64],
        "the SM_CXSCREEN index travels as-is"
    );
    assert!(retval.is_some(), "the scalar return widens into the event");
}

// Issue #36: the ordinal-keyed registry entry reuses the named export's
// recording wrapper instead of registering a second function, so a call the
// loader resolved by ordinal answers the same event a named call answers.
#[test]
fn a_call_resolved_by_ordinal_names_the_export() {
    // The ordinal_imports fixture links an import library whose lookup
    // table entry carries a number, not a name (kernel32!GetCurrentProcessId's
    // ordinal 61), and asks `GetProcAddress` for that same number as a
    // MAKEINTRESOURCE argument. Both ordinal paths hand out the wrapper
    // behind the named entry, so each crossing names the export by name.
    let capture = run_captured("ordinal_imports");
    assert_eq!(
        capture.exit_code,
        Some(0),
        "the ordinal legs keep the guest's exit path\nstdout:\n{}",
        capture.stdout_text
    );
    assert!(
        capture.stdout_text.contains("import_by_ordinal: ok")
            && capture.stdout_text.contains("by_ordinal_plugin: ok")
            && capture.stdout_text.contains("by_ordinal_mapped: ok"),
        "the fixture ran through the wrapper: {}",
        capture.stdout_text
    );

    // Every ordinal crossing of one wrapper: the import-table entry crosses
    // it three times (the fixture's ordinal-import leg plus the named call
    // inside its pointer comparison), and `GetProcAddress`' MAKEINTRESOURCE
    // answer crosses it once more. If either ordinal answer kept its own
    // bare function, the ordinal crossings would drop off and the count
    // would not reach four.
    let ordinal_leg_calls = api_calls(&capture.events, "kernel32.dll", "GetCurrentProcessId");
    assert_eq!(
        ordinal_leg_calls.len(),
        4,
        "one event per ordinal crossing of GetCurrentProcessId"
    );
    for &event in &ordinal_leg_calls {
        let DevEvent::ApiCall {
            maturity,
            args,
            retval,
            ..
        } = event
        else {
            unreachable!("api_calls filters ApiCall events")
        };
        assert_eq!(
            maturity.as_str(),
            "implemented",
            "the ordinal entry carries the named export's maturity tag"
        );
        // Ordinal 61's only declared export today is arity zero: the args
        // of an ordinal-keyed call ride the wrapper's empty slot list.
        assert!(args.is_empty(), "arity zero lands as no slots");
        assert!(retval.is_some(), "the pid return widens into the event");
    }
}

// Issue #45: a float-class export crosses the typed-slot lane: the wrapper
// declares the f64 signature the plugin wrote, forwards the guest's own
// float registers whole, and the socket records the argument and answer as
// their bit patterns.
#[test]
fn a_float_export_crosses_the_typed_wrapper_and_records_bits() {
    // The float_exports fixture asks rine's msvcrt plugin for `sqrt` by
    // name and takes its answer back over the float registers the typed
    // wrapper declares.
    let capture = run_captured("float_exports");
    assert_eq!(
        capture.exit_code,
        Some(0),
        "the typed wrapper keeps the guest's exit path\nstdout:\n{}",
        capture.stdout_text
    );
    assert!(
        capture.stdout_text.contains("float_sqrt: ok"),
        "the square root crosses the typed wrapper intact: {}",
        capture.stdout_text
    );

    // The event names the DLL the wrapper registered under: for the msvcrt
    // sqrt that is the first `dll_names` entry, one of the api-ms-win-crt
    // forwarder names (issue #34).
    let sqrt_events = api_calls(&capture.events, "api-ms-win-crt-convert-l1-1-0.dll", "sqrt");
    assert_eq!(
        sqrt_events.len(),
        1,
        "one event per call to the wrapped sqrt"
    );
    let DevEvent::ApiCall {
        maturity,
        args,
        retval,
        ..
    } = sqrt_events[0]
    else {
        unreachable!("api_calls filters ApiCall events")
    };
    assert_eq!(maturity.as_str(), "implemented");
    assert_eq!(
        args.len(),
        1,
        "the double argument lands as the export's one slot"
    );
    assert_eq!(
        args[0],
        2.0_f64.to_bits(),
        "the guest's f64 register arrives in the event as bits"
    );
    assert_eq!(
        retval,
        &Some(2.0_f64.sqrt().to_bits()),
        "the answer returns through the same register class as bits"
    );
}

#[test]
fn a_diverging_call_lands_its_event_before_the_run_ends() {
    // Issue #43: the exit_process fixture calls ExitProcess itself. That
    // export never answers, so its wrapper records the event before the
    // call-through and the socket sees it while the run is still alive.
    let capture = run_captured("exit_process");
    assert_eq!(
        capture.exit_code,
        Some(7),
        "the wrapper keeps the guest's own exit code\nstdout:\n{}",
        capture.stdout_text
    );
    assert!(
        capture.stdout_text.contains("before exit"),
        "the guest reached its own exit call: {}",
        capture.stdout_text
    );

    let exit_process = api_calls(&capture.events, "kernel32.dll", "ExitProcess");
    assert_eq!(
        exit_process.len(),
        1,
        "one event per call to the diverging export"
    );
    let DevEvent::ApiCall {
        maturity,
        args,
        retval,
        ..
    } = exit_process[0]
    else {
        unreachable!("api_calls filters ApiCall events")
    };
    assert_eq!(maturity.as_str(), "implemented");
    assert_eq!(
        args.len(),
        1,
        "the exit code lands as the export's one slot"
    );
    assert_eq!(
        args[0], 7,
        "the exit code travels the way the guest passed it"
    );
    assert!(
        retval.is_none(),
        "a diverging export answers nothing to its own event"
    );
}

// Issue #47: the Calls tab joins a row to the Threads tab by thread id, so
// a CreateThread child must name one OS thread id on both halves. The
// last_error fixture's thread-isolation leg calls a wrapped export from a
// created thread: the child's ThreadCreated event and the call's ApiCall
// event must carry the same stamp.
#[test]
fn a_created_thread_lands_its_events_under_one_thread_id() {
    let capture = run_captured("last_error");
    assert_eq!(
        capture.exit_code,
        Some(0),
        "the recorded child keeps the guest's exit path\nstdout:\n{}",
        capture.stdout_text
    );

    // The created threads the run names, the synthetic main-thread row
    // (handle -2) excluded: only CreateThread's child is in question.
    let created: Vec<u32> = capture
        .events
        .iter()
        .filter_map(|event| match event {
            DevEvent::ThreadCreated {
                handle, thread_id, ..
            } if *handle != -2 => Some(*thread_id),
            _ => None,
        })
        .collect();
    assert!(
        !created.is_empty(),
        "the fixture's isolation leg calls CreateThread"
    );

    let api_threads: Vec<u32> = capture
        .events
        .iter()
        .filter_map(|event| match event {
            DevEvent::ApiCall { thread_id, .. } => Some(*thread_id),
            _ => None,
        })
        .collect();
    let joined = api_threads
        .iter()
        .any(|thread_id| created.contains(thread_id));
    assert!(
        joined,
        "one ApiCall cites the same stamp its thread's ThreadCreated event carries (created threads: {created:?}, api-call threads: {api_threads:?})"
    );

    // The join keeps its order too: the child emits its `ThreadCreated`
    // before its entry point runs, so the event never trails the child's
    // own `ApiCall` events on the stream.
    let positions = |wanted: &dyn Fn(&DevEvent) -> Option<u32>| -> Vec<(u32, usize)> {
        capture
            .events
            .iter()
            .enumerate()
            .filter_map(|(index, event)| Some((wanted(event)?, index)))
            .collect()
    };
    let created_at = positions(&|event| match event {
        DevEvent::ThreadCreated {
            handle, thread_id, ..
        } if *handle != -2 => Some(*thread_id),
        _ => None,
    });
    let calls_at = positions(&|event| match event {
        DevEvent::ApiCall { thread_id, .. } => Some(*thread_id),
        _ => None,
    });
    for (thread_id, call_index) in &calls_at {
        if let Some((_, created_index)) = created_at.iter().find(|(tid, _)| tid == thread_id) {
            assert!(
                created_index < call_index,
                "thread {thread_id}'s ThreadCreated event leads its ApiCall events"
            );
        }
    }
}

// Issue #46: a partial's by-value struct crosses the typed-slot lane: the
// wrapper declares the Point the plugin spelled by value, forwards the
// guest's struct whole, and the event records the struct's widened slot
// beside the HWND answer the seam widens.
#[test]
fn a_by_value_struct_call_lands_its_typed_slots() {
    // The child_window_from_point fixture creates a window and asks
    // rine's user32 plugin which child holds the point it hands over by
    // value: the parent answers its own handle.
    let capture = run_captured("child_window_from_point");
    assert_eq!(
        capture.exit_code,
        Some(0),
        "the typed wrapper keeps the guest's exit path\nstdout:\n{}",
        capture.stdout_text
    );
    assert!(
        capture.stdout_text.contains("child_window_from_point: ok"),
        "the point and the handle cross the typed wrapper intact: {}",
        capture.stdout_text
    );

    let calls = api_calls(&capture.events, "user32.dll", "ChildWindowFromPoint");
    assert_eq!(calls.len(), 1, "one event per call to the wrapped partial");
    let DevEvent::ApiCall {
        maturity,
        args,
        retval,
        ..
    } = calls[0]
    else {
        unreachable!("api_calls filters ApiCall events")
    };
    assert_eq!(maturity.as_str(), "partial");
    assert_eq!(
        args.len(),
        2,
        "the handle and the by-value point ride separate slots"
    );
    assert_eq!(
        args[1], 0x0000_0009_0000_0007,
        "the point arrives as its own bytes, the low eight of the struct"
    );
    assert_eq!(
        retval,
        &Some(args[0]),
        "the partial answers the parent handle, widened as its HWND seam"
    );
}

#[test]
fn a_run_with_no_dev_socket_records_nothing() {
    // The wrapper registers unconditionally; with no dev hook installed
    // the recording leg is a single branch-not-taken and the run looks
    // exactly like the un-traced run.
    let output = run_rine_with_env(&fixture("last_error"), &[], &[]);
    assert_eq!(output.status.code(), Some(0), "the exit path is unchanged");
    let stdout_text = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout_text.contains("last_error_roundtrip: ok"),
        "the fixture output is unchanged: {stdout_text}"
    );
    assert!(
        stdout_text.contains("last_error_thread_local: ok"),
        "the traced legs still cross the bare wrapper: {stdout_text}"
    );
}
