//! Issue #52: the run's `[determinism]` section names the virtual clock's
//! fixed epoch and the seed knob. The clock fixture prints the five new
//! kernel32 time exports through kernel32 `WriteFile`, so two runs of the
//! same fixture answer byte-identically on stdout, and a second clock read
//! never precedes the first. The process seam spawns the built launcher
//! with the config arriving by flag, and the assertions read the guest's
//! own stdout bytes.

use std::path::Path;
use std::time::Duration;

use rine_channel::DevEvent;

use crate::common::{
    fixture, fixture_arch, run_rine_with_env, unique_temp_dir, wake_the_dev_socket_reader,
    x86_helper,
};

/// 2000-01-01T00:00:00Z in Unix epoch seconds: the `[determinism]` clock
/// epoch the lane spells, spelled the way the section names it.
const LANE_EPOCH: u64 = 946_684_800;

/// Writes the lane's config file: every time export answers from the clock
/// this epoch fixes.
fn write_lane_config(dir: &Path) -> std::path::PathBuf {
    let lane = dir.join("lane.toml");
    std::fs::write(
        &lane,
        format!("[determinism]\nepoch = {LANE_EPOCH}\nseed = 7\n"),
    )
    .expect("the named config file must be writable");
    lane
}

/// The scratch homes a hermetic run needs: a config arriving by flag
/// persists nothing, and the record lands where the run names it.
fn hermetic_envs<'a>(
    home: &'a Path,
    scratch: &'a Path,
    record: &'a Path,
) -> [(&'a str, &'a str); 3] {
    [
        (
            "HOME",
            home.to_str().expect("a temp path that is plain UTF-8"),
        ),
        (
            "RINE_STATE_DIR",
            scratch.to_str().expect("a temp path that is plain UTF-8"),
        ),
        (
            "RINE_RUN_RECORD",
            record.to_str().expect("a temp path that is plain UTF-8"),
        ),
    ]
}

/// Both arches run the lane: the x86 suite adds the `rine32` helper, whose
/// own file layer and clock read the same config the launcher forwards.
fn require_x86_helper() {
    if fixture_arch() == "x86" && x86_helper().is_none() {
        panic!(
            "the x86 clock lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    }
}

#[test]
fn two_runs_of_the_clock_fixture_answer_byte_identically() {
    require_x86_helper();

    let guest = fixture("clock");
    let scratch = unique_temp_dir("clock-identical-scratch");
    let lane_dir = unique_temp_dir("clock-identical-lane");
    let home = unique_temp_dir("clock-identical-home");
    let record = unique_temp_dir("clock-identical-record").join("run.json");
    let lane = write_lane_config(&lane_dir);

    let lane_arg = lane.to_str().expect("a temp path that is plain UTF-8");
    let mut stdout_of_first_run: Option<Vec<u8>> = None;
    for run in 0..2 {
        let output = run_rine_with_env(
            &guest,
            &["--config", lane_arg],
            &hermetic_envs(&home, &scratch, &record),
        );
        assert_eq!(
            output.status.code(),
            Some(0),
            "clock run {run} must reach its guest, stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        if let Some(first) = &stdout_of_first_run {
            assert_eq!(
                &output.stdout, first,
                "run {run} answers byte-identically to the first run"
            );
        }
        stdout_of_first_run = Some(output.stdout);
    }

    let first_stdout = stdout_of_first_run.expect("two runs answered");
    let stdout = String::from_utf8_lossy(first_stdout.as_slice());
    assert!(
        stdout.contains("clock: ok") && stdout.contains("clock_monotonic: ok"),
        "the fixture printed its time values, stdout: {stdout}"
    );
}

#[test]
fn the_clock_starts_at_the_configured_epoch_and_advances_within_a_run() {
    require_x86_helper();

    let guest = fixture("clock");
    let scratch = unique_temp_dir("clock-epoch-scratch");
    let lane_dir = unique_temp_dir("clock-epoch-lane");
    let home = unique_temp_dir("clock-epoch-home");
    let record = unique_temp_dir("clock-epoch-record").join("run.json");
    let lane = write_lane_config(&lane_dir);

    let output = run_rine_with_env(
        &guest,
        &[
            "--config",
            lane.to_str().expect("a temp path that is plain UTF-8"),
        ],
        &hermetic_envs(&home, &scratch, &record),
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "the clock lane keeps the guest's exit path, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);

    // The clock starts at the epoch the config names: every read lands in
    // the epoch's year, far from the host wall clock's year.
    assert!(
        stdout.contains("clock_year=2000"),
        "the clock answers the configured epoch's year, stdout: {stdout}"
    );
    // And it advances: the fixture's second FILETIME read never trails the
    // first, printed as its own marker.
    assert!(
        stdout.contains("clock_monotonic: ok"),
        "a second clock read never precedes the first, stdout: {stdout}"
    );
}

// ── The ApiCall lane for the new time exports ─────────────────────────────
//
// A guest call to each new export crosses the wrapper and lands an
// `ApiCall` event tagged `implemented`.

struct Capture {
    exit_code: Option<i32>,
    stdout_text: String,
    events: Vec<DevEvent>,
}

/// Runs the clock fixture beside a bound dev socket, config by flag,
/// collecting every event the run streams.
fn run_captured() -> Capture {
    let socket_dir = unique_temp_dir("clock-api-socket");
    let socket = socket_dir.join("dev.sock");
    let listener = rine_channel::DevReceiver::listen(&socket)
        .expect("the lane listens on its dev socket first");
    let receiver = std::thread::spawn({
        let socket = socket.clone();
        move || {
            let receiver = rine_channel::DevReceiver::from_listener(listener, &socket)
                .expect("dev socket connection");
            receiver
                .into_stream()
                .filter_map(|event| event.ok())
                .collect::<Vec<_>>()
        }
    });
    while !socket.exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let scratch = unique_temp_dir("clock-api-scratch");
    let lane_dir = unique_temp_dir("clock-api-lane");
    let home = unique_temp_dir("clock-api-home");
    let record = unique_temp_dir("clock-api-record").join("run.json");
    let lane = write_lane_config(&lane_dir);
    let output = run_rine_with_env(
        &fixture("clock"),
        &[
            "--config",
            lane.to_str().expect("a temp path that is plain UTF-8"),
        ],
        &[
            (
                "RINE_DEV_SOCKET",
                socket.to_str().expect("a temp path that is plain UTF-8"),
            ),
            (
                "HOME",
                home.to_str().expect("a temp path that is plain UTF-8"),
            ),
            (
                "RINE_STATE_DIR",
                scratch.to_str().expect("a temp path that is plain UTF-8"),
            ),
            (
                "RINE_RUN_RECORD",
                record.to_str().expect("a temp path that is plain UTF-8"),
            ),
        ],
    );
    wake_the_dev_socket_reader(&socket);
    let events = receiver.join().expect("the dev socket reader");
    Capture {
        exit_code: output.status.code(),
        stdout_text: String::from_utf8_lossy(&output.stdout).into_owned(),
        events,
    }
}

/// Asserts the clock fixture ran, then hands back the `ApiCall` events for
/// one kernel32 time export in the order the run streamed them.
fn clock_api_call<'a>(capture: &'a Capture, name: &str) -> Vec<&'a DevEvent> {
    assert_eq!(
        capture.exit_code,
        Some(0),
        "the recorded call keeps the guest's exit path\nstdout:\n{}",
        capture.stdout_text
    );
    assert!(
        capture.stdout_text.contains("clock: ok"),
        "the fixture ran through the wrapper: {}",
        capture.stdout_text
    );
    let calls: Vec<&DevEvent> = capture
        .events
        .iter()
        .filter(|event| {
            matches!(
                event,
                DevEvent::ApiCall { dll, name: call_name, .. }
                    if dll == "kernel32.dll" && call_name == name
            )
        })
        .collect();
    assert!(
        !calls.is_empty(),
        "one event per call to the wrapped export {name}"
    );
    calls
}

fn maturity(capture: &Capture, name: &str) -> String {
    clock_api_call(capture, name)
        .iter()
        .map(|event| match event {
            DevEvent::ApiCall { maturity, .. } => maturity.as_str().to_owned(),
            _ => unreachable!("clock_api_call filters ApiCall events"),
        })
        .next()
        .expect("the events are not empty")
}

#[test]
fn the_time_exports_land_api_call_events_with_maturity_tags() {
    if fixture_arch() != "x64" {
        return;
    }

    let capture = run_captured();
    // The lane config fixes the clock epoch, so every printed value stays
    // deterministic across runs. Each new export crosses the wrapper
    // tagged `implemented`.
    for name in [
        "GetSystemTimeAsFileTime",
        "GetSystemTime",
        "GetTickCount",
        "GetTickCount64",
        "QueryPerformanceCounter",
    ] {
        assert_eq!(
            maturity(&capture, name),
            "implemented",
            "the wrapper names the implemented lane for {name}"
        );
    }

    // Pointer seams ride their slots: the FILETIME, SYSTEMTIME and
    // LARGE_INTEGER parameters cross through `from_raw`.
    for (name, expected_args) in [
        ("GetSystemTimeAsFileTime", 1),
        ("GetSystemTime", 1),
        ("GetTickCount", 0),
        ("GetTickCount64", 0),
        ("QueryPerformanceCounter", 1),
    ] {
        let events = clock_api_call(&capture, name);
        for event in events {
            let DevEvent::ApiCall { args, .. } = event else {
                unreachable!("clock_api_call filters ApiCall events")
            };
            assert_eq!(args.len(), expected_args, "{name}: arity lands as slots");
            if expected_args == 1 {
                assert_ne!(args[0], 0, "{name}: the guest's buffer rides the slot");
            }
        }
    }

    // Void exports answer nothing to widen; the scalar answers widen out.
    for name in ["GetSystemTimeAsFileTime", "GetSystemTime"] {
        for event in clock_api_call(&capture, name) {
            let DevEvent::ApiCall { retval, .. } = event else {
                unreachable!("clock_api_call filters ApiCall events")
            };
            assert!(retval.is_none(), "{name}: a void export answers nothing");
        }
    }
    for name in ["GetTickCount", "GetTickCount64"] {
        for event in clock_api_call(&capture, name) {
            let DevEvent::ApiCall { retval, .. } = event else {
                unreachable!("clock_api_call filters ApiCall events")
            };
            assert!(retval.is_some(), "{name}: the scalar answer widens out");
        }
    }
    for event in clock_api_call(&capture, "QueryPerformanceCounter") {
        let DevEvent::ApiCall { retval, .. } = event else {
            unreachable!("clock_api_call filters ApiCall events")
        };
        assert_eq!(retval, &Some(1), "the BOOL answer widens TRUE");
    }
}

// The seam arms beside #38's x86 lane: the i686 helper's 32-bit wrapper
// builds the `LPFILETIME`, `LPLARGE_INTEGER` and `LPSYSTEMTIME` seams from
// pointer-sized slots, so the x86 lane pins the clock fixture through the
// `rine32` dispatch path.
#[test]
fn an_x86_guest_lands_the_clock_api_call_events() {
    if fixture_arch() != "x86" {
        return;
    }
    let Some(_helper) = x86_helper() else {
        panic!(
            "the x86 clock lane needs the helper runtime; run \
             scripts/build-integration-prereqs.sh before this suite"
        );
    };

    let capture = run_captured();
    for name in [
        "GetSystemTimeAsFileTime",
        "GetSystemTime",
        "GetTickCount",
        "GetTickCount64",
        "QueryPerformanceCounter",
    ] {
        for event in clock_api_call(&capture, name) {
            let DevEvent::ApiCall {
                maturity,
                args,
                retval,
                ..
            } = event
            else {
                unreachable!("clock_api_call filters ApiCall events")
            };
            assert_eq!(
                maturity.as_str(),
                "implemented",
                "the helper's wrapper carries the implemented lane for {name}"
            );
            match name {
                "GetTickCount" | "GetTickCount64" => {
                    assert!(args.is_empty(), "{name}: arity zero lands as no slots");
                    assert!(retval.is_some(), "{name}: the scalar answer widens out");
                }
                "QueryPerformanceCounter" => {
                    assert_eq!(args.len(), 1, "{name}: the pointer rides one slot");
                    assert_ne!(args[0], 0, "{name}: the guest's buffer rides the slot");
                    assert_eq!(retval, &Some(1), "the BOOL answer widens TRUE");
                }
                _ => {
                    assert_eq!(args.len(), 1, "{name}: the pointer rides one slot");
                    assert_ne!(args[0], 0, "{name}: the guest's buffer rides the slot");
                    assert!(retval.is_none(), "{name}: a void export answers nothing");
                }
            }
        }
    }
}
